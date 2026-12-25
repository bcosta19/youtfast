//! Adds Homebrew's binary directories to `PATH` on macOS so launches from the
//! Dock or Finder can locate `yt-dlp`, `mpv`, and `python3`.

/// Homebrew's bin directories on Apple Silicon and Intel Macs.
#[cfg(any(target_os = "macos", test))]
const MACOS_TOOL_DIRS: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];

/// Returns `current` with any missing entries from `dirs` prepended in order,
/// or `None` when every directory is already present.
///
/// Apps launched from the Dock or Finder receive launchd's minimal `PATH`, and
/// Launch Services applies `Info.plist`'s `LSEnvironment` unreliably, so mpv's
/// ytdl hook may fail to find `yt-dlp`.
#[cfg(any(target_os = "macos", test))]
fn prepend_missing_dirs(current: &std::ffi::OsStr, dirs: &[&str]) -> Option<std::ffi::OsString> {
    let existing: Vec<std::path::PathBuf> = std::env::split_paths(current)
        .filter(|dir| !dir.as_os_str().is_empty())
        .collect();
    let missing: Vec<std::path::PathBuf> = dirs
        .iter()
        .map(std::path::PathBuf::from)
        .filter(|dir| !existing.contains(dir))
        .collect();
    if missing.is_empty() {
        return None;
    }
    std::env::join_paths(missing.into_iter().chain(existing)).ok()
}

/// Ensures Homebrew's tools are discoverable on `PATH` regardless of how the
/// macOS app was launched. Call at the top of `main`, before spawning threads.
pub fn configure_tool_path() {
    #[cfg(target_os = "macos")]
    if let Some(path) = prepend_missing_dirs(
        &std::env::var_os("PATH").unwrap_or_default(),
        &MACOS_TOOL_DIRS,
    ) {
        // SAFETY: called at the top of `main`, before any other thread exists
        // that could read the process environment concurrently.
        unsafe { std::env::set_var("PATH", path) };
    }
}

#[cfg(test)]
mod tests {
    use super::{MACOS_TOOL_DIRS, prepend_missing_dirs};
    use std::path::PathBuf;

    fn join(dirs: &[&str]) -> std::ffi::OsString {
        std::env::join_paths(dirs.iter().map(PathBuf::from)).expect("valid test PATH entries")
    }

    #[test]
    fn bare_launchd_path_gets_homebrew_dirs_first() {
        let bare = join(&["/usr/bin", "/bin", "/usr/sbin", "/sbin"]);
        assert_eq!(
            prepend_missing_dirs(&bare, &MACOS_TOOL_DIRS),
            Some(join(&[
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/usr/bin",
                "/bin",
                "/usr/sbin",
                "/sbin",
            ]))
        );
    }

    #[test]
    fn partial_path_only_prepends_missing_dir() {
        let partial = join(&["/opt/homebrew/bin", "/usr/bin"]);
        assert_eq!(
            prepend_missing_dirs(&partial, &MACOS_TOOL_DIRS),
            Some(join(&["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin"]))
        );
    }

    #[test]
    fn full_path_is_left_unchanged() {
        let full = join(&["/usr/local/bin", "/usr/bin", "/opt/homebrew/bin"]);
        assert_eq!(prepend_missing_dirs(&full, &MACOS_TOOL_DIRS), None);
    }

    #[test]
    fn empty_path_gets_both_homebrew_dirs() {
        assert_eq!(
            prepend_missing_dirs(std::ffi::OsStr::new(""), &MACOS_TOOL_DIRS),
            Some(join(&["/opt/homebrew/bin", "/usr/local/bin"]))
        );
    }
}

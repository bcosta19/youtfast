//! Adds Homebrew's binary directories to `PATH` on macOS so launches from the
//! Dock or Finder can locate `yt-dlp`, `mpv`, and `python3`.

/// Homebrew's bin directories on Apple Silicon and Intel Macs.
#[cfg(any(target_os = "macos", test))]
const MACOS_TOOL_DIRS: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];

/// Returns `current` with any missing entries from `dirs` added, or `None`
/// when every directory is already present.
///
/// Apps launched from the Dock or Finder receive launchd's minimal `PATH`, and
/// Launch Services applies `Info.plist`'s `LSEnvironment` unreliably, so mpv's
/// ytdl hook may fail to find `yt-dlp`. When at least one entry from `dirs` is
/// already present, missing entries are appended so the user's existing
/// Homebrew precedence is preserved; otherwise they are prepended.
#[cfg(any(target_os = "macos", test))]
fn merge_tool_dirs(current: &std::ffi::OsStr, dirs: &[&str]) -> Option<std::ffi::OsString> {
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
    let has_any = dirs
        .iter()
        .any(|dir| existing.contains(&std::path::PathBuf::from(dir)));
    if has_any {
        std::env::join_paths(existing.into_iter().chain(missing)).ok()
    } else {
        std::env::join_paths(missing.into_iter().chain(existing)).ok()
    }
}

/// Checks via Mach `task_threads` whether this process has strictly one thread.
#[cfg(target_os = "macos")]
fn is_single_threaded() -> bool {
    const KERN_SUCCESS: i32 = 0;

    unsafe extern "C" {
        static mach_task_self_: u32;
        fn task_threads(target_task: u32, act_list: *mut *mut u32, act_list_cnt: *mut u32) -> i32;
        fn mach_port_deallocate(task: u32, name: u32) -> i32;
        fn vm_deallocate(target_task: u32, address: usize, size: usize) -> i32;
    }

    let mut list: *mut u32 = std::ptr::null_mut();
    let mut count: u32 = 0;
    // SAFETY: `mach_task_self_` names the current task, and `list`/`count` are
    // valid out-pointers for `task_threads`.
    let status = unsafe { task_threads(mach_task_self_, &mut list, &mut count) };
    if status != KERN_SUCCESS {
        return false;
    }
    if !list.is_null() && count > 0 {
        // SAFETY: `task_threads` allocated an array of `count` thread port
        // names on success; deallocate each port and then release the VM range.
        unsafe {
            for i in 0..count as usize {
                let _ = mach_port_deallocate(mach_task_self_, *list.add(i));
            }
            let bytes = (count as usize).saturating_mul(std::mem::size_of::<u32>());
            let _ = vm_deallocate(mach_task_self_, list as usize, bytes);
        }
    }
    count == 1
}

/// Ensures Homebrew's tools are discoverable on `PATH` regardless of how the
/// macOS app was launched. Call at the top of `main`, before spawning threads.
pub fn configure_tool_path() {
    #[cfg(target_os = "macos")]
    {
        let Some(path) = merge_tool_dirs(
            &std::env::var_os("PATH").unwrap_or_default(),
            &MACOS_TOOL_DIRS,
        ) else {
            return;
        };
        if !is_single_threaded() {
            log::warn!("skipping macOS PATH setup: process is already multithreaded");
            return;
        }
        // SAFETY: `is_single_threaded()` confirmed the Mach task has strictly
        // one OS thread, so no concurrent `getenv`/`setenv` can occur.
        unsafe { std::env::set_var("PATH", path) };
    }
}

#[cfg(test)]
mod tests {
    use super::{MACOS_TOOL_DIRS, merge_tool_dirs};
    use std::path::PathBuf;

    fn join(dirs: &[&str]) -> std::ffi::OsString {
        std::env::join_paths(dirs.iter().map(PathBuf::from)).expect("valid test PATH entries")
    }

    #[test]
    fn bare_launchd_path_gets_homebrew_dirs_first() {
        let bare = join(&["/usr/bin", "/bin", "/usr/sbin", "/sbin"]);
        assert_eq!(
            merge_tool_dirs(&bare, &MACOS_TOOL_DIRS),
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
    fn apple_silicon_path_keeps_homebrew_precedence() {
        let path = join(&["/opt/homebrew/bin", "/usr/bin"]);
        assert_eq!(
            merge_tool_dirs(&path, &MACOS_TOOL_DIRS),
            Some(join(&["/opt/homebrew/bin", "/usr/bin", "/usr/local/bin"]))
        );
    }

    #[test]
    fn intel_path_keeps_homebrew_precedence() {
        let path = join(&["/usr/local/bin", "/usr/bin"]);
        assert_eq!(
            merge_tool_dirs(&path, &MACOS_TOOL_DIRS),
            Some(join(&["/usr/local/bin", "/usr/bin", "/opt/homebrew/bin"]))
        );
    }

    #[test]
    fn full_path_is_left_unchanged() {
        let full = join(&["/usr/local/bin", "/usr/bin", "/opt/homebrew/bin"]);
        assert_eq!(merge_tool_dirs(&full, &MACOS_TOOL_DIRS), None);
    }

    #[test]
    fn empty_path_gets_both_homebrew_dirs() {
        assert_eq!(
            merge_tool_dirs(std::ffi::OsStr::new(""), &MACOS_TOOL_DIRS),
            Some(join(&["/opt/homebrew/bin", "/usr/local/bin"]))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn multithreaded_process_reports_not_single_threaded() {
        let started = std::sync::Arc::new(std::sync::Barrier::new(2));
        let done = std::sync::Arc::new(std::sync::Barrier::new(2));
        let s = std::sync::Arc::clone(&started);
        let d = std::sync::Arc::clone(&done);
        let worker = std::thread::spawn(move || {
            s.wait();
            d.wait();
        });
        started.wait();
        let single = super::is_single_threaded();
        done.wait();
        worker.join().expect("worker exited cleanly");
        assert!(!single);
    }
}

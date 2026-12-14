use std::path::{Path, PathBuf};

/// Extracts the YouTube video ID from a standard `i.ytimg.com` thumbnail URL.
fn thumbnail_video_id(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://i.ytimg.com/vi/")
        .or_else(|| url.strip_prefix("https://i.ytimg.com/vi_webp/"))?;
    let id = rest.split('/').next()?;
    youtfast_core::links::is_video_id(id).then_some(id)
}

/// Reads a saved offline thumbnail for `url` if one exists and passes validation.
pub(crate) fn lookup_saved_thumbnail(
    dir: &Path,
    url: &str,
) -> youtfast_youtube::thumbs::CacheLookup {
    let Some(id) = thumbnail_video_id(url) else {
        return youtfast_youtube::thumbs::CacheLookup::Miss;
    };
    let Some(path) = youtfast_youtube::download::find_thumbnail(dir, id) else {
        return youtfast_youtube::thumbs::CacheLookup::Miss;
    };
    youtfast_youtube::thumbs::lookup_cached(&path)
}

/// Deletes one or more downloaded files (media and any sidecar subtitles) off
/// the runtime thread, ignoring files that are already missing.
pub(super) async fn delete_files(paths: Vec<PathBuf>) -> Result<(), &'static str> {
    use crate::DOWNLOAD_DELETE_ERROR as ERR;
    tokio::task::spawn_blocking(move || {
        let mut failed = false;
        for path in paths {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => failed = true,
            }
        }
        if failed { Err(ERR) } else { Ok(()) }
    })
    .await
    .unwrap_or(Err(ERR))
}

pub(super) async fn delete_partial(path: PathBuf) -> bool {
    tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(path) {
        Ok(()) => true,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    })
    .await
    .unwrap_or(false)
}

/// Reveals a downloaded file or opens its folder in the desktop file manager.
pub(crate) fn open_in_folder(path: &Path) -> Result<(), &'static str> {
    const ERR: &str = "Could not open the download folder.";
    #[cfg(target_os = "linux")]
    {
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        std::process::Command::new("xdg-open")
            .arg(dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| ERR)?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        if path.is_file() {
            cmd.arg("-R").arg(path);
        } else {
            cmd.arg(path);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| ERR)?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = std::process::Command::new("explorer");
        if path.is_file() {
            let mut arg = std::ffi::OsString::from("/select,");
            arg.push(path.as_os_str());
            cmd.arg(arg);
        } else {
            cmd.arg(path);
        }
        cmd.stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|_| ERR)?;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = path;
        Err(ERR)
    }
}

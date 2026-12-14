//! The `catt` helper: running it with bounded, private output, finding it on
//! Windows, building its arguments and reading its JSON answers.

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;
#[cfg(any(windows, test))]
use std::path::PathBuf;
use std::process::Stdio;

use serde::Deserialize;
use tokio::io::AsyncReadExt;

use super::{Control, Device, Error, Protocol, local_address, reachable};

const OUTPUT_LIMIT: u64 = 256 * 1024;

pub(super) async fn run(program: &Path, args: &[String]) -> Result<Vec<u8>, Error> {
    // Windows also looks in the pip and pipx folders; see `resolve`.
    #[cfg(windows)]
    let program = &resolve(program);
    let mut command = tokio::process::Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // Helper errors can contain tokens, URLs and platform data. Never
        // inherit stderr, even with --verbose, and never log stdout.
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            Error::MissingHelper
        } else {
            Error::Unavailable
        }
    })?;
    let stdout = child.stdout.take().ok_or(Error::Failed)?;
    let mut output = Vec::new();
    stdout
        .take(OUTPUT_LIMIT + 1)
        .read_to_end(&mut output)
        .await
        .map_err(|_| Error::Failed)?;
    if output.len() as u64 > OUTPUT_LIMIT {
        let _ = child.kill().await;
        return Err(Error::InvalidResponse);
    }
    if !child.wait().await.map_err(|_| Error::Failed)?.success() {
        return Err(Error::Failed);
    }
    Ok(output)
}

/// Folders where pip (`pip install --user`) and pipx put console scripts on
/// Windows. The `PATH` a desktop application inherits usually lacks them, so
/// a catt the user installed looked missing to a GUI YouTFast. Pure so the
/// layout is testable on every platform.
#[cfg(any(windows, test))]
pub(super) fn helper_candidates(appdata: &Path, home: &Path) -> Vec<PathBuf> {
    // pip user installs keep one Scripts folder per Python version.
    let mut folders: Vec<PathBuf> = std::fs::read_dir(appdata.join("Python"))
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with("Python3"))
                })
                .map(|path| path.join("Scripts"))
                .collect()
        })
        .unwrap_or_default();
    // A newer Python wins: it is the one the user runs now.
    folders.sort_by(|a, b| b.cmp(a));
    // pipx puts its shims where shells find them, not Windows programs.
    folders.push(home.join(".local").join("bin"));
    folders
}

/// `catt` stays a bare name and is resolved at every use, so installing it
/// needs no restart. On Windows the pip and pipx folders above are checked
/// before the `PATH`, which stays CreateProcess's job; a miss stays a miss,
/// the fixed MissingHelper message. An explicit path is always taken as-is.
#[cfg(windows)]
fn resolve(program: &Path) -> PathBuf {
    let bare = program.components().count() == 1
        && matches!(
            program.components().next(),
            Some(std::path::Component::Normal(_))
        );
    if !bare {
        return program.to_path_buf();
    }
    let (appdata, home) = match (
        std::env::var_os("APPDATA").map(PathBuf::from),
        std::env::var_os("USERPROFILE").map(PathBuf::from),
    ) {
        (Some(appdata), Some(home)) => (appdata, home),
        _ => return program.to_path_buf(),
    };
    let exe = format!("{}.exe", program.to_string_lossy());
    helper_candidates(&appdata, &home)
        .into_iter()
        .map(|folder| folder.join(&exe))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| program.to_path_buf())
}

#[derive(Deserialize)]
struct Discovered {
    host: IpAddr,
    friendly_name: String,
    port: u16,
    #[serde(default)]
    model_name: Option<String>,
}

/// `catt scan` does not report the cast type, so speakers are known by model.
fn audio_only(model: Option<&str>) -> bool {
    model.is_some_and(|model| {
        // Exact names: "Google Home Hub" (a Nest Hub) has a screen.
        [
            "google home",
            "google home mini",
            "google home max",
            "google nest mini",
            "nest audio",
            "google nest audio",
            "chromecast audio",
            "google nest wifi point",
        ]
        .contains(&model.trim().to_ascii_lowercase().as_str())
    })
}

pub(super) fn devices(json: &[u8]) -> Result<Vec<Device>, Error> {
    let discovered: BTreeMap<String, Discovered> =
        serde_json::from_slice(json).map_err(|_| Error::InvalidResponse)?;
    let mut devices = Vec::new();
    for device in discovered.into_values() {
        if !local_address(device.host)
            || device.port != 8009
            || audio_only(device.model_name.as_deref())
            || devices
                .iter()
                .any(|known: &Device| known.host == device.host)
        {
            continue;
        }
        let name: String = device
            .friendly_name
            .chars()
            .filter(|c| !c.is_control())
            .take(100)
            .collect();
        let name = name.trim();
        devices.push(Device {
            host: device.host,
            protocol: Protocol::GoogleCast,
            name: if name.is_empty() {
                "Google Cast".into()
            } else {
                name.into()
            },
        });
        if devices.len() == 128 {
            break;
        }
    }
    devices.sort_by(|a, b| a.name.cmp(&b.name).then(a.host.cmp(&b.host)));
    Ok(devices)
}

pub(super) fn target_args(device: &Device, command: &[&str]) -> Vec<String> {
    ["--device".into(), device.host.to_string()]
        .into_iter()
        .chain(command.iter().map(|arg| (*arg).into()))
        .collect()
}

pub(super) fn start_args(device: &Device, video: &str, seconds: u32) -> Result<Vec<String>, Error> {
    if !reachable(device)
        || video.len() != 11
        || !video
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(Error::InvalidRequest);
    }
    let mut args = target_args(device, &["cast", "--no-playlist", "--no-subs", "--seek-to"]);
    args.push(seconds.to_string());
    args.push(format!("https://www.youtube.com/watch?v={video}"));
    Ok(args)
}

pub(super) fn control_args(device: &Device, control: Control) -> Vec<String> {
    let command: &[&str] = match control {
        Control::Play => &["play"],
        Control::Pause => &["pause"],
        Control::Rewind => &["rewind", "10"],
        Control::Forward => &["ffwd", "10"],
        Control::VolumeDown => &["volumedown", "10"],
        Control::VolumeUp => &["volumeup", "10"],
        Control::Stop => &["stop"],
    };
    target_args(device, command)
}

pub(super) fn confirmed(json: &[u8], video: &str) -> Result<bool, Error> {
    #[derive(Deserialize)]
    struct Info {
        content_id: Option<String>,
        player_state: Option<String>,
    }
    let info: Info = serde_json::from_slice(json).map_err(|_| Error::InvalidResponse)?;
    let same = info.content_id.as_deref().is_some_and(|id| {
        id == video || youtfast_core::links::video_id_from_link(id).as_deref() == Some(video)
    });
    Ok(same && info.player_state.as_deref() == Some("PLAYING"))
}

//! Signed-out video downloading through yt-dlp.
//!
//! Arguments never carry cookies or read user yt-dlp configuration, and tool
//! output is classified into fixed [`DownloadError`] variants rather than
//! logged or shown verbatim.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Deserializer};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::watch;

use youtfast_core::download::{DownloadError, DownloadProgress, DownloadQuality, DownloadTools};
use youtfast_core::links::is_video_id;
use youtfast_core::model::Chapter;
use youtfast_storage::downloads::OfflineMeta;

const TOOL_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
const MIN_START_SPACING_MS: u64 = 2_000;
const MAX_START_SPACING_MS: u64 = 6_000;
const PROGRESS_PREFIX: &str = "yf:progress ";
const META_PREFIX: &str = "yf:meta ";
const DONE_PREFIX: &str = "yf:done ";
const SUBS_PREFIX: &str = "yf:subs ";
const THUMBNAIL_EXTENSIONS: [&str; 4] = ["webp", "jpg", "jpeg", "png"];
const SUBTITLE_EXTENSIONS: [&str; 8] = ["vtt", "srt", "ass", "ssa", "ttml", "srv3", "srv2", "srv1"];

/// Completed download output: final media path and any sidecar subtitle paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadOutput {
    pub path: PathBuf,
    pub subtitles: Vec<PathBuf>,
}

/// Parameters for one signed-out yt-dlp download invocation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadArgs {
    pub id: String,
    pub quality: DownloadQuality,
    pub ffmpeg: bool,
    pub home: PathBuf,
    pub temp: PathBuf,
    pub thumbnails: PathBuf,
    /// Whether to save subtitles (embedded with ffmpeg, or sidecar `.vtt` without ffmpeg).
    pub subtitles: bool,
    /// Preferred caption base language codes (e.g. `["pt", "en"]`); original track is always included.
    pub subtitle_languages: Vec<String>,
    /// Per-job bandwidth limit in bytes per second (`yt-dlp -r`), if any.
    pub rate_limit_bytes_per_sec: Option<u64>,
}

/// Builds the yt-dlp `--sub-langs` pattern from preferred base language codes plus the original track.
#[must_use]
pub fn subtitle_langs(captions: &[String]) -> String {
    let mut languages: Vec<String> = captions
        .iter()
        .filter(|lang| !lang.is_empty() && lang.chars().all(|c| c.is_ascii_alphanumeric()))
        .map(|lang| format!("{lang}(-[a-zA-Z0-9]+)?"))
        .collect();
    languages.push(".*-orig".to_owned());
    languages.push("-live_chat".to_owned());
    languages.join(",")
}

impl DownloadArgs {
    /// Builds the command-line argument list for `yt-dlp` without invoking a shell.
    ///
    /// # Errors
    ///
    /// Returns [`DownloadError::Other`] if `id` is not a valid 11-character
    /// YouTube video ID, or [`DownloadError::FfmpegMissing`] when the chosen
    /// quality requires stream merging and `ffmpeg` is unavailable.
    pub fn args(&self) -> Result<Vec<OsString>, DownloadError> {
        if !is_video_id(&self.id) {
            return Err(DownloadError::Other);
        }
        let quality = self.quality.supported();
        if quality.needs_ffmpeg() && !self.ffmpeg {
            return Err(DownloadError::FfmpegMissing);
        }

        let mut args: Vec<OsString> = vec![
            "--ignore-config".into(),
            "--no-playlist".into(),
            "--newline".into(),
            "--no-colors".into(),
            "--progress".into(),
            "--no-simulate".into(),
            "--no-mtime".into(),
            "--progress-template".into(),
            "download:yf:progress %(progress.status)s %(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s %(progress.speed)s %(progress.eta)s".into(),
            "--print".into(),
            "before_dl:yf:meta %(.{id,title,channel,channel_id,duration,view_count,upload_date,description,chapters,filesize_approx})j".into(),
            "--print".into(),
            "after_move:yf:done %(filepath)j".into(),
            "-P".into(),
            prefixed_path("home:", &self.home),
            "-P".into(),
            prefixed_path("temp:", &self.temp),
            "-P".into(),
            prefixed_path("thumbnail:", &self.thumbnails),
            "-o".into(),
            "%(title).150B [%(id)s].%(ext)s".into(),
            "--write-thumbnail".into(),
            "-o".into(),
            "thumbnail:%(id)s.%(ext)s".into(),
        ];

        match quality {
            DownloadQuality::Video(height) => {
                args.push("-f".into());
                args.push(format!("bv*[height<={height}]+ba/b[height<={height}]/b").into());
                args.push("-S".into());
                args.push(format!("res:{height},ext:mp4:m4a").into());
                args.push("--merge-output-format".into());
                args.push("mp4/mkv".into());
            }
            DownloadQuality::Single => {
                args.push("-f".into());
                args.push("b[vcodec!=none][acodec!=none]/b".into());
            }
            DownloadQuality::Audio => {
                args.push("-f".into());
                args.push("ba[ext=m4a]/ba".into());
            }
        }

        // Embedding chapters is free whenever ffmpeg is present.
        if self.ffmpeg {
            args.push("--embed-chapters".into());
        }

        if self.subtitles {
            args.push("--write-subs".into());
            args.push("--write-auto-subs".into());
            args.push("--sub-langs".into());
            args.push(subtitle_langs(&self.subtitle_languages).into());
            args.push("--sub-format".into());
            args.push("vtt/best".into());
            if self.ffmpeg {
                args.push("--embed-subs".into());
            } else {
                args.push("--print".into());
                args.push("after_move:yf:subs %(requested_subtitles)j".into());
            }
        }

        if let Some(rate) = self.rate_limit_bytes_per_sec.filter(|&r| r > 0) {
            args.push("-r".into());
            args.push(rate.to_string().into());
        }

        args.push("--".into());
        args.push(format!("https://www.youtube.com/watch?v={}", self.id).into());
        Ok(args)
    }
}

fn prefixed_path(prefix: &str, path: &Path) -> OsString {
    let mut value = OsString::from(prefix);
    value.push(path.as_os_str());
    value
}

/// Raw chapter entry printed by yt-dlp's `before_dl` metadata JSON.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawChapter {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub start_time: Option<f64>,
}

/// Video metadata printed by yt-dlp before the transfer starts.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawMeta {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub channel: Option<String>,
    #[serde(default)]
    pub channel_id: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default, deserialize_with = "opt_u64")]
    pub view_count: Option<u64>,
    #[serde(default)]
    pub upload_date: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub chapters: Option<Vec<RawChapter>>,
    #[serde(default, deserialize_with = "opt_u64")]
    pub filesize_approx: Option<u64>,
}

impl RawMeta {
    /// Converts yt-dlp's raw metadata snapshot into persisted [`OfflineMeta`].
    pub fn to_offline_meta(&self) -> OfflineMeta {
        let chapters = self
            .chapters
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter_map(|chapter| {
                let start = chapter.start_time?;
                if !start.is_finite() || start < 0.0 {
                    return None;
                }
                let name = chapter.title.as_deref()?.trim();
                if name.is_empty() {
                    return None;
                }
                Some(Chapter {
                    name: name.to_owned(),
                    seconds: start.round().clamp(0.0, u32::MAX as f64) as u32,
                })
            })
            .collect();

        OfflineMeta {
            description: self.description.clone().unwrap_or_default(),
            chapters,
            upload_date: self.upload_date.as_deref().and_then(format_upload_date),
            views: self.view_count,
            channel_id: self.channel_id.clone().filter(|id| id.starts_with("UC")),
        }
    }
}

fn format_upload_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 8 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Some(format!(
            "{}-{}-{}",
            &trimmed[0..4],
            &trimmed[4..6],
            &trimmed[6..8]
        ));
    }
    if trimmed.len() == 10
        && trimmed.as_bytes()[4] == b'-'
        && trimmed.as_bytes()[7] == b'-'
        && trimmed
            .bytes()
            .enumerate()
            .all(|(i, b)| matches!(i, 4 | 7) || b.is_ascii_digit())
    {
        return Some(trimmed.to_owned());
    }
    None
}

fn opt_u64<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
    let Some(value) = value else {
        return Ok(None);
    };
    if let Some(n) = value.as_u64() {
        return Ok(Some(n));
    }
    if let Some(f) = value.as_f64()
        && f.is_finite()
        && f >= 0.0
    {
        return Ok(Some(f.round() as u64));
    }
    Ok(None)
}

/// Structured event parsed from one stdout or stderr line of yt-dlp.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Progress {
        status: String,
        downloaded: Option<u64>,
        total: Option<u64>,
        estimate: Option<u64>,
        speed: Option<f64>,
        eta: Option<u64>,
    },
    Meta(Box<RawMeta>),
    Done(PathBuf),
    Subtitles(Vec<PathBuf>),
    Merging,
    Error(DownloadError),
}

/// Parses one line emitted by yt-dlp on stdout or stderr.
pub fn parse_line(line: &str) -> Option<Line> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix(PROGRESS_PREFIX) {
        let mut parts = rest.split_whitespace();
        let status = parts.next()?.to_owned();
        let downloaded = parts.next().and_then(parse_opt_u64);
        let total = parts.next().and_then(parse_opt_u64);
        let estimate = parts.next().and_then(parse_opt_u64);
        let speed = parts.next().and_then(parse_opt_f64);
        let eta = parts.next().and_then(parse_opt_u64);
        return Some(Line::Progress {
            status,
            downloaded,
            total,
            estimate,
            speed,
            eta,
        });
    }
    if let Some(rest) = trimmed.strip_prefix(META_PREFIX) {
        let meta: RawMeta = serde_json::from_str(rest).ok()?;
        return Some(Line::Meta(Box::new(meta)));
    }
    if let Some(rest) = trimmed.strip_prefix(DONE_PREFIX) {
        let path: String = serde_json::from_str(rest).ok()?;
        if path.is_empty() || path == "NA" {
            return None;
        }
        return Some(Line::Done(PathBuf::from(path)));
    }
    if let Some(rest) = trimmed.strip_prefix(SUBS_PREFIX) {
        return parse_subtitles_json(rest).map(Line::Subtitles);
    }
    if trimmed.starts_with("[Merger]") {
        return Some(Line::Merging);
    }
    if trimmed.contains("ERROR:") {
        return Some(Line::Error(classify_error(trimmed)));
    }
    None
}

fn parse_subtitles_json(raw: &str) -> Option<Vec<PathBuf>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "NA" || trimmed == "null" {
        return None;
    }
    let map: serde_json::Map<String, serde_json::Value> = serde_json::from_str(trimmed).ok()?;
    let mut paths: Vec<PathBuf> = map
        .values()
        .filter_map(|entry| entry.get("filepath")?.as_str())
        .filter(|path| !path.is_empty() && *path != "NA")
        .map(PathBuf::from)
        .collect();
    paths.sort();
    paths.dedup();
    (!paths.is_empty()).then_some(paths)
}

fn parse_opt_u64(token: &str) -> Option<u64> {
    if token.is_empty() || token == "NA" || token == "None" {
        return None;
    }
    if let Ok(value) = token.parse::<u64>() {
        return Some(value);
    }
    let float = token.parse::<f64>().ok()?;
    if float.is_finite() && float >= 0.0 {
        Some(float.round() as u64)
    } else {
        None
    }
}

fn parse_opt_f64(token: &str) -> Option<f64> {
    if token.is_empty() || token == "NA" || token == "None" {
        return None;
    }
    let float = token.parse::<f64>().ok()?;
    float.is_finite().then_some(float)
}

fn classify_error(line: &str) -> DownloadError {
    let lower = line.to_ascii_lowercase();
    if lower.contains("not a bot") {
        DownloadError::BotCheck
    } else if lower.contains("http error 429") || lower.contains("too many requests") {
        DownloadError::RateLimited
    } else if lower.contains("confirm your age")
        || lower.contains("members-only")
        || lower.contains("join this channel")
        || lower.contains("sign in to confirm")
    {
        DownloadError::SignInRequired
    } else if lower.contains("private video")
        || lower.contains("video unavailable")
        || lower.contains("not available in your country")
        || lower.contains("has been removed")
    {
        DownloadError::Unavailable
    } else if lower.contains("http error 403") {
        DownloadError::Forbidden
    } else if lower.contains("nsig") || lower.contains("signature") {
        DownloadError::Extraction
    } else if lower.contains("no space left on device") || lower.contains("not enough space") {
        DownloadError::DiskFull
    } else if lower.contains("permission denied")
        || lower.contains("unable to create directory")
        || lower.contains("unable to open for writing")
        || lower.contains("read-only file system")
    {
        DownloadError::FolderUnwritable
    } else if lower.contains("unable to download")
        || lower.contains("timed out")
        || lower.contains("connection")
        || lower.contains("network is unreachable")
        || lower.contains("temporary failure in name resolution")
    {
        DownloadError::Network
    } else {
        DownloadError::Other
    }
}

/// Keeps a specific error instead of letting a generic follow-up line replace it.
fn merge_error(previous: Option<DownloadError>, next: DownloadError) -> Option<DownloadError> {
    match (previous, next) {
        (Some(prev), DownloadError::Other) if prev != DownloadError::Other => Some(prev),
        _ => Some(next),
    }
}

/// Accumulates progress across single-stream and merged multi-stream downloads.
#[derive(Clone, Debug, Default)]
pub struct ProgressTracker {
    expected_total: Option<u64>,
    completed_parts_bytes: u64,
    part_finished: bool,
    last: DownloadProgress,
}

impl ProgressTracker {
    /// Seeds the approximate overall byte count reported in `before_dl` metadata.
    pub fn set_expected_total(&mut self, bytes: Option<u64>) {
        self.expected_total = bytes.filter(|&n| n > 0);
    }

    /// Applies one `yf:progress` update and returns the combined progress snapshot.
    pub fn update(
        &mut self,
        status: &str,
        downloaded: Option<u64>,
        total: Option<u64>,
        estimate: Option<u64>,
        speed: Option<f64>,
        eta: Option<u64>,
    ) -> DownloadProgress {
        let part_total = total.or(estimate);
        let progress = if status == "finished" {
            if !self.part_finished {
                let finished_bytes = downloaded.or(part_total).unwrap_or(0);
                self.completed_parts_bytes =
                    self.completed_parts_bytes.saturating_add(finished_bytes);
                self.part_finished = true;
            }
            let overall_downloaded = self.completed_parts_bytes;
            let overall_total = match (
                self.expected_total,
                Some(overall_downloaded).filter(|&b| b > 0),
            ) {
                (Some(exp), Some(cur)) => Some(exp.max(cur)),
                (Some(exp), None) => Some(exp),
                (None, cur) => cur,
            };
            DownloadProgress {
                downloaded: overall_downloaded,
                total: overall_total,
                speed: None,
                eta: None,
                fraction: bounded_fraction(overall_downloaded, overall_total),
            }
        } else {
            self.part_finished = false;
            let current = downloaded.unwrap_or(0);
            let overall_downloaded = self.completed_parts_bytes.saturating_add(current);
            let stream_sum =
                part_total.map(|t| self.completed_parts_bytes.saturating_add(t.max(current)));
            let overall_total = match (self.expected_total, stream_sum) {
                (Some(exp), Some(sum)) => Some(exp.max(sum)),
                (Some(exp), None) => Some(exp.max(overall_downloaded)),
                (None, Some(sum)) => Some(sum),
                (None, None) => None,
            };
            DownloadProgress {
                downloaded: overall_downloaded,
                total: overall_total,
                speed: speed.filter(|s| s.is_finite() && *s > 0.0),
                eta,
                fraction: bounded_fraction(overall_downloaded, overall_total),
            }
        };
        self.last = progress;
        progress
    }

    /// Returns the most recent progress snapshot.
    pub fn current(&self) -> DownloadProgress {
        self.last
    }
}

fn bounded_fraction(downloaded: u64, total: Option<u64>) -> Option<f32> {
    let total = total.filter(|&t| t > 0)?;
    let raw = (downloaded as f64 / total as f64) as f32;
    Some(raw.clamp(0.0, 0.99))
}

/// Locates a thumbnail written by `--write-thumbnail` for `id`.
pub fn find_thumbnail(dir: &Path, id: &str) -> Option<PathBuf> {
    if !is_video_id(id) {
        return None;
    }
    for ext in THUMBNAIL_EXTENSIONS {
        let candidate = dir.join(format!("{id}.{ext}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Locates sidecar subtitle files written next to `video_path` by yt-dlp
/// (matching `<video_stem>.<lang>.<sub_ext>`).
#[must_use]
pub fn find_sidecar_subtitles(video_path: &Path) -> Vec<PathBuf> {
    let Some(dir) = video_path.parent() else {
        return Vec::new();
    };
    let Some(stem) = video_path.file_stem().and_then(|s| s.to_str()) else {
        return Vec::new();
    };
    if stem.is_empty() {
        return Vec::new();
    }
    let prefix = format!("{stem}.");
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path != video_path
                && path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| name.starts_with(&prefix))
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        SUBTITLE_EXTENSIONS
                            .iter()
                            .any(|allowed| ext.eq_ignore_ascii_case(allowed))
                    })
        })
        .collect();
    paths.sort();
    paths
}

fn configure_hidden(cmd: &mut Command) {
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Puts yt-dlp at the head of a process group of its own on Unix, so
/// [`stop_tree`] reaches what it starts: the ffmpeg merge, and the real
/// downloader behind a PyInstaller one-file `yt-dlp` launcher.
fn own_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(not(unix))]
    let _ = cmd;
}

/// Stops yt-dlp and every process it started, then reaps it. Killing only
/// yt-dlp would leave them writing into the partial directory that a resume
/// reuses and a cancel deletes.
async fn stop_tree(child: &mut tokio::process::Child) {
    #[cfg(unix)]
    if let Some(group) = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(rustix::process::Pid::from_raw)
    {
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let mut taskkill = Command::new("taskkill");
        taskkill
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_hidden(&mut taskkill);
        let _ = taskkill.status().await;
    }
    let _ = child.kill().await;
    let _ = child.wait().await;
}

/// Runs `yt-dlp` for one video, streaming parsed lines to `on_line`.
///
/// Cancellation via `cancel` sending `true` terminates the child process and
/// returns [`DownloadError::Interrupted`].
pub async fn run(
    args: &DownloadArgs,
    mut on_line: impl FnMut(Line) + Send,
    mut cancel: watch::Receiver<bool>,
) -> Result<DownloadOutput, DownloadError> {
    let argv = args.args()?;
    if *cancel.borrow() {
        return Err(DownloadError::Interrupted);
    }

    let dirs = [
        args.home.clone(),
        args.temp.clone(),
        args.thumbnails.clone(),
    ];
    tokio::task::spawn_blocking(move || {
        for dir in &dirs {
            std::fs::create_dir_all(dir)?;
        }
        Ok::<(), std::io::Error>(())
    })
    .await
    .map_err(|_| DownloadError::Other)?
    .map_err(|_| DownloadError::FolderUnwritable)?;

    let mut command = Command::new("yt-dlp");
    command
        .args(&argv)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    configure_hidden(&mut command);
    own_process_group(&mut command);

    let mut child = command.spawn().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => DownloadError::YtdlpMissing,
        _ => DownloadError::Other,
    })?;

    let stdout = child.stdout.take().ok_or(DownloadError::Other)?;
    let stderr = child.stderr.take().ok_or(DownloadError::Other)?;
    let mut stdout_lines = BufReader::new(stdout).lines();
    let mut stderr_lines = BufReader::new(stderr).lines();
    let mut stdout_open = true;
    let mut stderr_open = true;
    let mut done_path: Option<PathBuf> = None;
    let mut printed_subs: Vec<PathBuf> = Vec::new();
    let mut last_error: Option<DownloadError> = None;

    let mut handle_raw = |raw: &str| {
        if let Some(parsed) = parse_line(raw) {
            match &parsed {
                Line::Done(path) => done_path = Some(path.clone()),
                Line::Subtitles(paths) => printed_subs.extend(paths.iter().cloned()),
                Line::Error(error) => last_error = merge_error(last_error, *error),
                Line::Progress { .. } | Line::Meta(_) | Line::Merging => {}
            }
            on_line(parsed);
        }
    };

    let mut interrupted = false;
    while stdout_open || stderr_open {
        tokio::select! {
            biased;
            changed = cancel.changed() => {
                if changed.is_err() || *cancel.borrow() {
                    stop_tree(&mut child).await;
                    interrupted = true;
                    break;
                }
            }
            line = stdout_lines.next_line(), if stdout_open => {
                match line {
                    Ok(Some(raw)) => handle_raw(&raw),
                    Ok(None) | Err(_) => stdout_open = false,
                }
            }
            line = stderr_lines.next_line(), if stderr_open => {
                match line {
                    Ok(Some(raw)) => handle_raw(&raw),
                    Ok(None) | Err(_) => stderr_open = false,
                }
            }
        }
    }

    if interrupted {
        // A final path can be buffered in stdout when cancellation wins the select.
        // An inherited pipe must not hold up cleanup indefinitely.
        if stdout_open {
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                while let Ok(Some(raw)) = stdout_lines.next_line().await {
                    handle_raw(&raw);
                }
            })
            .await;
        }
        return Err(DownloadError::Interrupted);
    }

    let status = tokio::select! {
        biased;
        changed = cancel.changed() => {
            if changed.is_err() || *cancel.borrow() {
                stop_tree(&mut child).await;
                return Err(DownloadError::Interrupted);
            }
            child.wait().await.map_err(|_| DownloadError::Other)?
        }
        status = child.wait() => status.map_err(|_| DownloadError::Other)?,
    };

    if !status.success() {
        return Err(last_error.unwrap_or(DownloadError::Other));
    }
    let path = done_path.ok_or_else(|| last_error.unwrap_or(DownloadError::Other))?;
    let subtitles = if args.subtitles && !args.ffmpeg {
        let video_path = path.clone();
        tokio::task::spawn_blocking(move || {
            let mut subs: Vec<PathBuf> = printed_subs.into_iter().filter(|p| p.is_file()).collect();
            subs.extend(find_sidecar_subtitles(&video_path));
            subs.sort();
            subs.dedup();
            subs
        })
        .await
        .unwrap_or_default()
    } else {
        Vec::new()
    };
    Ok(DownloadOutput { path, subtitles })
}

/// Returns a random 2–6 second delay to space consecutive download starts.
pub fn random_start_spacing() -> Duration {
    use rand::RngExt;
    let ms = rand::rng().random_range(MIN_START_SPACING_MS..=MAX_START_SPACING_MS);
    Duration::from_millis(ms)
}

/// Checks whether `yt-dlp` and `ffmpeg` are runnable on the host `PATH`.
pub async fn tools() -> DownloadTools {
    let (ytdlp, ffmpeg) = tokio::join!(
        probe_tool("yt-dlp", "--version"),
        probe_tool("ffmpeg", "-version")
    );
    DownloadTools { ytdlp, ffmpeg }
}

async fn probe_tool(program: &str, flag: &str) -> bool {
    let mut cmd = Command::new(program);
    cmd.arg(flag)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    configure_hidden(&mut cmd);
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    match tokio::time::timeout(TOOL_CHECK_TIMEOUT, child.wait()).await {
        Ok(Ok(status)) => status.success(),
        _ => {
            let _ = child.kill().await;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Whether a process is gone or only waiting to be reaped.
    #[cfg(target_os = "linux")]
    fn exited(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| {
            stat.rsplit_once(')')
                .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z'))
        })
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn stopping_a_download_stops_the_processes_yt_dlp_started() {
        // A stand-in for yt-dlp that starts a long-running helper, as yt-dlp
        // starts ffmpeg and a one-file launcher starts the real downloader.
        let mut command = Command::new("sh");
        command
            .args(["-c", "sleep 30 & echo $!; wait"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        own_process_group(&mut command);
        let mut child = command.spawn().expect("sh runs");
        let stdout = child.stdout.take().expect("piped stdout");
        let helper: u32 = BufReader::new(stdout)
            .lines()
            .next_line()
            .await
            .expect("readable stdout")
            .expect("helper pid line")
            .trim()
            .parse()
            .expect("numeric pid");
        assert!(!exited(helper));

        stop_tree(&mut child).await;

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !exited(helper) {
            assert!(
                std::time::Instant::now() < deadline,
                "the helper outlived its stopped parent"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn sample_args(quality: DownloadQuality, ffmpeg: bool) -> DownloadArgs {
        DownloadArgs {
            id: "dQw4w9WgXcQ".into(),
            quality,
            ffmpeg,
            home: PathBuf::from("/downloads/home"),
            temp: PathBuf::from("/downloads/temp"),
            thumbnails: PathBuf::from("/downloads/thumbs"),
            subtitles: false,
            subtitle_languages: Vec::new(),
            rate_limit_bytes_per_sec: None,
        }
    }

    fn as_strings(args: &[OsString]) -> Vec<String> {
        args.iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn args_are_always_signed_out_and_place_url_after_double_dash() {
        for (quality, ffmpeg) in [
            (DownloadQuality::Video(1080), true),
            (DownloadQuality::Video(720), true),
            (DownloadQuality::Single, false),
            (DownloadQuality::Audio, false),
        ] {
            let argv = as_strings(&sample_args(quality, ffmpeg).args().unwrap());
            assert!(argv.contains(&"--ignore-config".to_owned()));
            assert!(argv.contains(&"--no-playlist".to_owned()));
            assert!(
                !argv
                    .iter()
                    .any(|a| a.contains("cookie") || a.contains("Cookie")),
                "unexpected cookie flag in {argv:?}"
            );
            let len = argv.len();
            assert_eq!(argv[len - 2], "--");
            assert_eq!(argv[len - 1], "https://www.youtube.com/watch?v=dQw4w9WgXcQ");
        }
    }

    #[test]
    fn args_match_format_and_reject_missing_ffmpeg_or_invalid_id() {
        let v1080 = as_strings(
            &sample_args(DownloadQuality::Video(1080), true)
                .args()
                .unwrap(),
        );
        assert!(v1080.contains(&"bv*[height<=1080]+ba/b[height<=1080]/b".to_owned()));
        assert!(v1080.contains(&"res:1080,ext:mp4:m4a".to_owned()));
        assert!(v1080.contains(&"mp4/mkv".to_owned()));

        let single = as_strings(&sample_args(DownloadQuality::Single, false).args().unwrap());
        assert!(single.contains(&"b[vcodec!=none][acodec!=none]/b".to_owned()));
        assert!(!single.contains(&"--merge-output-format".to_owned()));

        let audio = as_strings(&sample_args(DownloadQuality::Audio, false).args().unwrap());
        assert!(audio.contains(&"ba[ext=m4a]/ba".to_owned()));

        assert_eq!(
            sample_args(DownloadQuality::Video(720), false).args(),
            Err(DownloadError::FfmpegMissing)
        );

        let mut bad = sample_args(DownloadQuality::Audio, false);
        bad.id = "--exec=evil".into();
        assert_eq!(bad.args(), Err(DownloadError::Other));
    }

    #[test]
    fn parse_line_handles_progress_meta_done_merger_and_errors() {
        let progress = parse_line("yf:progress downloading 1048576 NA 5242880 524288.5 8").unwrap();
        assert_eq!(
            progress,
            Line::Progress {
                status: "downloading".into(),
                downloaded: Some(1_048_576),
                total: None,
                estimate: Some(5_242_880),
                speed: Some(524_288.5),
                eta: Some(8),
            }
        );

        let meta = parse_line(
            r#"yf:meta {"id":"dQw4w9WgXcQ","title":"Sample","channel":"Creator","channel_id":"UC12345","duration":213.0,"view_count":999,"upload_date":"20240515","description":"Hello","chapters":[{"title":"Intro","start_time":0.0},{"title":"Main","start_time":42.5}],"filesize_approx":12345678}"#,
        )
        .unwrap();
        let Line::Meta(meta) = meta else {
            panic!("expected meta");
        };
        assert_eq!(meta.filesize_approx, Some(12_345_678));
        let offline = meta.to_offline_meta();
        assert_eq!(offline.upload_date.as_deref(), Some("2024-05-15"));
        assert_eq!(offline.views, Some(999));
        assert_eq!(offline.channel_id.as_deref(), Some("UC12345"));
        assert_eq!(offline.chapters.len(), 2);
        assert_eq!(offline.chapters[1].name, "Main");

        let done = parse_line(r#"yf:done "/home/user/Videos/YouTFast/My Video [dQw4w9WgXcQ].mp4""#)
            .unwrap();
        assert_eq!(
            done,
            Line::Done(PathBuf::from(
                "/home/user/Videos/YouTFast/My Video [dQw4w9WgXcQ].mp4"
            ))
        );

        assert_eq!(
            parse_line("[Merger] Merging formats into \"out.mp4\""),
            Some(Line::Merging)
        );

        let cases = [
            (
                "ERROR: [youtube] dQw4w9WgXcQ: Sign in to confirm you're not a bot",
                DownloadError::BotCheck,
            ),
            (
                "ERROR: unable to download video data: HTTP Error 429: Too Many Requests",
                DownloadError::RateLimited,
            ),
            (
                "ERROR: [youtube] id: Sign in to confirm your age",
                DownloadError::SignInRequired,
            ),
            (
                "ERROR: [youtube] id: Join this channel to get access to members-only content",
                DownloadError::SignInRequired,
            ),
            (
                "ERROR: [youtube] id: Private video. Sign in if you've been granted access",
                DownloadError::Unavailable,
            ),
            (
                "ERROR: [youtube] id: Video unavailable. The uploader has not made this video available in your country",
                DownloadError::Unavailable,
            ),
            (
                "ERROR: unable to download video data: HTTP Error 403: Forbidden",
                DownloadError::Forbidden,
            ),
            (
                "ERROR: [youtube] id: nsig extraction failed",
                DownloadError::Extraction,
            ),
            (
                "ERROR: unable to write data: [Errno 28] No space left on device",
                DownloadError::DiskFull,
            ),
            (
                "ERROR: unable to open for writing: [Errno 13] Permission denied",
                DownloadError::FolderUnwritable,
            ),
            (
                "ERROR: Unable to download webpage: Connection timed out",
                DownloadError::Network,
            ),
            (
                "ERROR: something completely unexpected",
                DownloadError::Other,
            ),
        ];
        for (line, expected) in cases {
            assert_eq!(
                parse_line(line),
                Some(Line::Error(expected)),
                "line: {line}"
            );
        }
    }

    #[test]
    fn progress_tracker_combines_single_and_merged_streams_below_one() {
        let mut single = ProgressTracker::default();
        let half = single.update(
            "downloading",
            Some(500),
            Some(1000),
            None,
            Some(250.0),
            Some(2),
        );
        assert_eq!(half.downloaded, 500);
        assert_eq!(half.total, Some(1000));
        assert_eq!(half.fraction, Some(0.5));

        let done = single.update("finished", Some(1000), Some(1000), None, None, None);
        assert_eq!(done.downloaded, 1000);
        assert!(done.fraction.unwrap() < 1.0);

        let mut merged = ProgressTracker::default();
        merged.set_expected_total(Some(1500));
        let v_mid = merged.update(
            "downloading",
            Some(500),
            Some(1000),
            None,
            Some(500.0),
            Some(1),
        );
        assert_eq!(v_mid.downloaded, 500);
        assert_eq!(v_mid.total, Some(1500));
        let v_done = merged.update("finished", Some(1000), Some(1000), None, None, None);
        assert_eq!(v_done.downloaded, 1000);
        // Repeated finished line for the same stream does not double-count.
        let v_done_again = merged.update("finished", Some(1000), Some(1000), None, None, None);
        assert_eq!(v_done_again.downloaded, 1000);

        let a_mid = merged.update(
            "downloading",
            Some(250),
            Some(500),
            None,
            Some(250.0),
            Some(1),
        );
        assert_eq!(a_mid.downloaded, 1250);
        assert_eq!(a_mid.total, Some(1500));
        assert!((a_mid.fraction.unwrap() - (1250.0 / 1500.0)).abs() < 0.01);

        let a_done = merged.update("finished", Some(500), Some(500), None, None, None);
        assert_eq!(a_done.downloaded, 1500);
        assert!(a_done.fraction.unwrap() < 1.0);
    }

    #[tokio::test]
    #[ignore = "live network download; run explicitly when checking yt-dlp end to end"]
    async fn live_audio_download_of_creative_commons_short() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!(
                "live-download-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        let args = DownloadArgs {
            // Caminandes 2: Gran Dillama, Blender Foundation, CC BY-SA 3.0.
            id: "Z4C82eyhwgU".into(),
            quality: DownloadQuality::Audio,
            ffmpeg: false,
            home: root.join("home"),
            temp: root.join("temp"),
            thumbnails: root.join("thumbs"),
            subtitles: false,
            subtitle_languages: Vec::new(),
            rate_limit_bytes_per_sec: None,
        };
        let (_tx, rx) = watch::channel(false);
        let mut saw_meta = false;
        let output = run(
            &args,
            |line| {
                if matches!(line, Line::Meta(_)) {
                    saw_meta = true;
                }
            },
            rx,
        )
        .await
        .expect("live audio download succeeded");
        assert!(output.path.is_file());
        assert!(saw_meta);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn args_matrix_covers_subtitles_chapters_and_rate_limits() {
        use youtfast_core::download::DownloadSpeedLimit;

        // 1. Subtitles OFF, ffmpeg OFF: no subtitle flags, no --embed-chapters.
        let off_no_ff = as_strings(&sample_args(DownloadQuality::Single, false).args().unwrap());
        assert!(!off_no_ff.contains(&"--embed-chapters".to_owned()));
        assert!(!off_no_ff.contains(&"--write-subs".to_owned()));
        assert!(!off_no_ff.contains(&"--embed-subs".to_owned()));

        // 2. Subtitles OFF, ffmpeg ON: --embed-chapters present, no subtitle flags.
        let off_ff = as_strings(
            &sample_args(DownloadQuality::Video(1080), true)
                .args()
                .unwrap(),
        );
        assert!(off_ff.contains(&"--embed-chapters".to_owned()));
        assert!(!off_ff.contains(&"--write-subs".to_owned()));
        assert!(!off_ff.contains(&"--embed-subs".to_owned()));

        // 3. Subtitles ON, ffmpeg ON: --write-subs, --write-auto-subs, --sub-langs, --sub-format vtt/best, --embed-subs, --embed-chapters, no sidecar print.
        let mut on_ff_args = sample_args(DownloadQuality::Video(720), true);
        on_ff_args.subtitles = true;
        on_ff_args.subtitle_languages = vec!["pt".into(), "en".into()];
        let on_ff = as_strings(&on_ff_args.args().unwrap());
        assert!(on_ff.contains(&"--embed-chapters".to_owned()));
        assert!(on_ff.contains(&"--write-subs".to_owned()));
        assert!(on_ff.contains(&"--write-auto-subs".to_owned()));
        assert!(on_ff.contains(&"--sub-langs".to_owned()));
        assert!(
            on_ff.contains(&"pt(-[a-zA-Z0-9]+)?,en(-[a-zA-Z0-9]+)?,.*-orig,-live_chat".to_owned())
        );
        assert!(on_ff.contains(&"--sub-format".to_owned()));
        assert!(on_ff.contains(&"vtt/best".to_owned()));
        assert!(on_ff.contains(&"--embed-subs".to_owned()));
        assert!(!on_ff.iter().any(|a| a.contains("yf:subs")));

        // 4. Subtitles ON, ffmpeg OFF: sidecar .vtt flags + yf:subs print, no --embed-subs, no --embed-chapters.
        let mut on_no_ff_args = sample_args(DownloadQuality::Single, false);
        on_no_ff_args.subtitles = true;
        on_no_ff_args.subtitle_languages = vec!["en".into()];
        let on_no_ff = as_strings(&on_no_ff_args.args().unwrap());
        assert!(!on_no_ff.contains(&"--embed-chapters".to_owned()));
        assert!(on_no_ff.contains(&"--write-subs".to_owned()));
        assert!(on_no_ff.contains(&"--write-auto-subs".to_owned()));
        assert!(on_no_ff.contains(&"en(-[a-zA-Z0-9]+)?,.*-orig,-live_chat".to_owned()));
        assert!(on_no_ff.contains(&"vtt/best".to_owned()));
        assert!(!on_no_ff.contains(&"--embed-subs".to_owned()));
        assert!(on_no_ff.iter().any(|a| a.contains("yf:subs")));

        // 5. Rate limit -r across 1, 2, 3 parallel jobs.
        for (parallel, expected) in [(1u8, "5000000"), (2u8, "2500000"), (3u8, "1666666")] {
            let mut limited = sample_args(DownloadQuality::Audio, false);
            limited.rate_limit_bytes_per_sec =
                DownloadSpeedLimit::Mb5.per_job_bytes_per_sec(parallel);
            let argv = as_strings(&limited.args().unwrap());
            let pos = argv.iter().position(|a| a == "-r").expect("missing -r");
            assert_eq!(argv[pos + 1], expected, "parallel={parallel}");
        }
        let unlimited = as_strings(&sample_args(DownloadQuality::Audio, false).args().unwrap());
        assert!(!unlimited.contains(&"-r".to_owned()));
    }

    #[test]
    fn parse_subtitles_and_find_sidecar_subtitles_extract_only_matching_tracks() {
        let parsed = parse_line(
            r#"yf:subs {"en":{"ext":"vtt","filepath":"/dl/Clip [dQw4w9WgXcQ].en.vtt"},"pt-orig":{"ext":"vtt","filepath":"/dl/Clip [dQw4w9WgXcQ].pt-orig.vtt"}}"#,
        )
        .unwrap();
        assert_eq!(
            parsed,
            Line::Subtitles(vec![
                PathBuf::from("/dl/Clip [dQw4w9WgXcQ].en.vtt"),
                PathBuf::from("/dl/Clip [dQw4w9WgXcQ].pt-orig.vtt"),
            ])
        );
        assert_eq!(parse_line("yf:subs null"), None);
        assert_eq!(parse_line("yf:subs NA"), None);

        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(format!(
                "sidecar-subs-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
        std::fs::create_dir_all(&dir).unwrap();
        let video = dir.join("Clip [dQw4w9WgXcQ].mp4");
        let en = dir.join("Clip [dQw4w9WgXcQ].en.vtt");
        let pt = dir.join("Clip [dQw4w9WgXcQ].pt-BR.vtt");
        let other = dir.join("Other [aaaaaaaaaaa].en.vtt");
        let thumb = dir.join("Clip [dQw4w9WgXcQ].webp");
        for file in [&video, &en, &pt, &other, &thumb] {
            std::fs::write(file, b"test").unwrap();
        }
        assert_eq!(find_sidecar_subtitles(&video), vec![en, pt]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

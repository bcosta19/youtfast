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
mod tests;

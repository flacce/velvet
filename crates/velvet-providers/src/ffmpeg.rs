//! On-demand FFmpeg lossless remux, FFprobe inspection, and subtitle conversion pipeline.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::OnceLock;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures_util::Stream;
use serde::Deserialize;
use velvet_common::{AppError, AppResult};
use tokio::process::{Child, ChildStdout, Command};
use tokio_util::io::ReaderStream;

/// Discovered local FFmpeg / FFprobe binary paths.
#[derive(Debug, Clone)]
pub struct FfmpegCapabilities {
    pub ffmpeg_path: PathBuf,
    pub ffprobe_path: Option<PathBuf>,
}

static FFMPEG_CAPS: OnceLock<FfmpegCapabilities> = OnceLock::new();

/// Detects local `ffmpeg` and `ffprobe` binaries once using Nightly `OnceLock::get_or_try_init`.
pub fn detect_ffmpeg() -> AppResult<&'static FfmpegCapabilities> {
    FFMPEG_CAPS.get_or_try_init(|| {
        let ffmpeg_path = find_binary("ffmpeg")
            .ok_or_else(|| AppError::Internal("ffmpeg binary not found on system".to_string()))?;
        let ffprobe_path = find_binary("ffprobe");
        tracing::info!(
            ffmpeg = %ffmpeg_path.display(),
            ffprobe = ?ffprobe_path,
            "detected ffmpeg capabilities"
        );
        Ok(FfmpegCapabilities {
            ffmpeg_path,
            ffprobe_path,
        })
    })
}

fn find_binary(name: &str) -> Option<PathBuf> {
    let candidates = [
        PathBuf::from(format!("/usr/bin/{name}")),
        PathBuf::from(format!("/usr/local/bin/{name}")),
    ];
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Summary of probed media streams and format metadata.
#[derive(Debug, Clone, Default)]
pub struct ProbeInfo {
    pub format_name: Option<String>,
    pub duration_secs: Option<f64>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub subtitle_count: usize,
}

#[derive(Debug, Deserialize)]
struct FfprobeOutput {
    #[serde(default)]
    format: Option<FfprobeFormat>,
    #[serde(default)]
    streams: Vec<FfprobeStream>,
}

#[derive(Debug, Deserialize)]
struct FfprobeFormat {
    format_name: Option<String>,
    duration: Option<String>,
}

#[derive(Debug, Deserialize)]
struct FfprobeStream {
    codec_type: Option<String>,
    codec_name: Option<String>,
}

/// Runs `ffprobe` on a local path or HTTP URL and extracts container, duration, and codecs.
pub async fn probe_media(input: &str, headers: &BTreeMap<String, String>) -> AppResult<ProbeInfo> {
    let caps = detect_ffmpeg()?;
    let ffprobe_path = caps
        .ffprobe_path
        .as_ref()
        .ok_or_else(|| AppError::Internal("ffprobe binary not found on system".to_string()))?;

    let mut cmd = Command::new(ffprobe_path);
    cmd.args([
        "-v",
        "quiet",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
    ]);
    if is_http_url(input) {
        if !headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("user-agent"))
        {
            cmd.arg("-user_agent")
                .arg(velvet_common::DEFAULT_BROWSER_USER_AGENT);
        }
        if !headers.is_empty() {
            cmd.arg("-headers").arg(format_ffmpeg_headers(headers));
        }
    }
    cmd.arg(input);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let output = cmd
        .output()
        .await
        .map_err(|e| AppError::Internal(format!("failed to execute ffprobe: {e}")))?;

    if !output.status.success() {
        return Err(AppError::Provider(format!(
            "ffprobe exited with status {}",
            output.status
        )));
    }

    let parsed: FfprobeOutput = serde_json::from_slice(&output.stdout)?;
    let mut info = ProbeInfo::default();
    if let Some(fmt) = parsed.format {
        info.format_name = fmt.format_name;
        info.duration_secs = fmt.duration.and_then(|d| d.parse::<f64>().ok());
    }
    for stream in parsed.streams {
        match stream.codec_type.as_deref() {
            Some("video") if info.video_codec.is_none() => {
                info.video_codec = stream.codec_name;
            }
            Some("audio") if info.audio_codec.is_none() => {
                info.audio_codec = stream.codec_name;
            }
            Some("subtitle") => {
                info.subtitle_count += 1;
            }
            _ => {}
        }
    }
    Ok(info)
}

/// Options for spawning an on-demand FFmpeg fragmented-MP4 remux process.
#[derive(Debug, Clone)]
pub struct RemuxOptions {
    pub input: String,
    pub headers: BTreeMap<String, String>,
    pub seek_secs: Option<f64>,
    pub audio_bitrate: Option<String>,
}

impl RemuxOptions {
    pub fn new(input: impl Into<String>) -> Self {
        Self {
            input: input.into(),
            headers: BTreeMap::new(),
            seek_secs: None,
            audio_bitrate: None,
        }
    }
}

/// Async byte stream backed by a live `ffmpeg` child process.
///
/// Dropping this stream immediately kills the child process to avoid zombies.
pub struct RemuxStream {
    child: Option<Child>,
    reader: ReaderStream<ChildStdout>,
}

impl RemuxStream {
    /// Terminates the underlying `ffmpeg` child process cleanly and reaps it.
    pub async fn terminate(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill().await;
        }
    }
}

impl Drop for RemuxStream {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
        }
    }
}

impl Stream for RemuxStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.reader).poll_next(cx)
    }
}

/// Spawns `ffmpeg` to losslessly remux video (`-c:v copy`) and transcode audio to AAC
/// into a fragmented MP4 stream suitable for browser MSE / native playback.
pub fn spawn_remux(opts: RemuxOptions) -> AppResult<RemuxStream> {
    let caps = detect_ffmpeg()?;
    let mut cmd = Command::new(&caps.ffmpeg_path);
    cmd.args(["-hide_banner", "-loglevel", "error"]);

    if is_http_url(&opts.input) {
        cmd.args([
            "-reconnect",
            "1",
            "-reconnect_streamed",
            "1",
            "-reconnect_on_network_error",
            "1",
            "-reconnect_delay_max",
            "5",
        ]);
        if !opts
            .headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("user-agent"))
        {
            cmd.arg("-user_agent")
                .arg(velvet_common::DEFAULT_BROWSER_USER_AGENT);
        }
        if !opts.headers.is_empty() {
            cmd.arg("-headers").arg(format_ffmpeg_headers(&opts.headers));
        }
    }

    if let Some(seek) = opts.seek_secs
        && seek > 0.0
    {
        cmd.args(["-ss", &format!("{seek:.3}")]);
    }

    let bitrate = opts.audio_bitrate.as_deref().unwrap_or("192k");
    cmd.args([
        "-fflags",
        "+genpts+discardcorrupt",
        "-i",
        &opts.input,
        "-map",
        "0:v:0",
        "-map",
        "0:a:0?",
        "-c:v",
        "copy",
        "-c:a",
        "aac",
        "-b:a",
        bitrate,
        "-max_muxing_queue_size",
        "1024",
        "-movflags",
        "frag_keyframe+empty_moov+default_base_moof",
        "-f",
        "mp4",
        "pipe:1",
    ]);

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| AppError::Internal(format!("failed to spawn ffmpeg remux: {e}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AppError::Internal("ffmpeg stdout pipe unavailable".to_string()))?;

    Ok(RemuxStream {
        child: Some(child),
        reader: ReaderStream::with_capacity(stdout, 64 * 1024),
    })
}

/// Extracts an embedded subtitle stream as WebVTT text using `ffmpeg`.
pub async fn extract_subtitle_vtt(
    input: &str,
    stream_index: usize,
    headers: &BTreeMap<String, String>,
) -> AppResult<String> {
    let caps = detect_ffmpeg()?;
    let mut cmd = Command::new(&caps.ffmpeg_path);
    cmd.args(["-hide_banner", "-loglevel", "error"]);
    if is_http_url(input) {
        if !headers
            .keys()
            .any(|k| k.eq_ignore_ascii_case("user-agent"))
        {
            cmd.arg("-user_agent")
                .arg(velvet_common::DEFAULT_BROWSER_USER_AGENT);
        }
        if !headers.is_empty() {
            cmd.arg("-headers").arg(format_ffmpeg_headers(headers));
        }
    }
    cmd.args([
        "-i",
        input,
        "-map",
        &format!("0:s:{stream_index}"),
        "-f",
        "webvtt",
        "pipe:1",
    ]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = cmd
        .output()
        .await
        .map_err(|e| AppError::Internal(format!("failed to run ffmpeg subtitle extract: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::Provider(format!(
            "ffmpeg subtitle extraction failed: {}",
            stderr.trim()
        )));
    }

    String::from_utf8(output.stdout)
        .map_err(|e| AppError::Internal(format!("invalid UTF-8 in extracted WebVTT: {e}")))
}

/// Converts SRT subtitle content into standard WebVTT format.
pub fn convert_srt_to_vtt(srt: &str) -> String {
    let normalized = srt
        .strip_prefix('\u{FEFF}')
        .unwrap_or(srt)
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let mut out = String::with_capacity(normalized.len() + 16);
    out.push_str("WEBVTT\n\n");

    for line in normalized.lines() {
        if line.contains("-->") {
            let converted = line
                .split("-->")
                .map(|part| part.trim().replacen(',', ".", 1))
                .collect::<Vec<_>>()
                .join(" --> ");
            out.push_str(&converted);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }

    out
}

fn is_http_url(input: &str) -> bool {
    input.starts_with("http://") || input.starts_with("https://")
}

fn format_ffmpeg_headers(headers: &BTreeMap<String, String>) -> String {
    let mut s = String::new();
    for (k, v) in headers {
        s.push_str(k);
        s.push_str(": ");
        s.push_str(v);
        s.push_str("\r\n");
    }
    s
}

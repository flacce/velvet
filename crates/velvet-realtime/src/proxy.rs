//! HTTP `206 Partial Content` streaming reverse proxy and local file range server.
//!
//! Designed to stay quiet on normal browser range-probing disconnects
//! (`BrokenPipe`, `ConnectionReset`, `UnexpectedEof`, or dropped body streams),
//! logging those events at `debug`/`trace` rather than `error`.

use std::io::SeekFrom;
use std::path::Path;

use axum::body::Body;
use axum::response::Response;
use bytes::{Bytes, BytesMut};
use futures_util::StreamExt;
use http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, IF_RANGE,
    LAST_MODIFIED, RANGE,
};
use http::{HeaderMap, HeaderValue, StatusCode};
use tokio::fs::File;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeekExt};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::io::ReaderStream;
use tracing::{debug, trace, warn};

/// Default chunk size used when streaming files or remuxed pipes.
pub const STREAM_CHUNK_SIZE: usize = 256 * 1024;

/// Inclusive byte range `[start, end]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    /// Total number of bytes covered by this inclusive range.
    #[inline]
    pub const fn len(self) -> u64 {
        self.end - self.start + 1
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.len() == 0
    }
}

/// Error returned when an HTTP `Range` header cannot be satisfied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeNotSatisfiable {
    pub reason: String,
}

impl RangeNotSatisfiable {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }

    /// Converts this error into an HTTP `416 Range Not Satisfiable` response.
    pub fn into_response(self, total_len: u64) -> Response {
        let mut resp = Response::new(Body::empty());
        *resp.status_mut() = StatusCode::RANGE_NOT_SATISFIABLE;
        let headers = resp.headers_mut();
        headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        if let Ok(val) = HeaderValue::from_str(&format!("bytes */{total_len}")) {
            headers.insert(CONTENT_RANGE, val);
        }
        resp
    }
}

impl std::fmt::Display for RangeNotSatisfiable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for RangeNotSatisfiable {}

/// Parses an HTTP `Range` header against `total_len`.
///
/// Supports:
/// - `bytes=start-end` (bounded inclusive range; `end` clamped to `total_len - 1`)
/// - `bytes=start-` (open-ended range to EOF)
/// - `bytes=-suffix` (last `suffix` bytes)
///
/// Returns `Ok(None)` when `range` is absent or empty.
/// Returns `Err(RangeNotSatisfiable)` for malformed, multi-part, reversed, or
/// out-of-bounds ranges (caller should respond with `416 Range Not Satisfiable`).
pub fn parse_range_header(
    range: Option<&str>,
    total_len: u64,
) -> Result<Option<ByteRange>, RangeNotSatisfiable> {
    let Some(raw) = range.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };

    if total_len == 0 {
        return Err(RangeNotSatisfiable::new("cannot satisfy range on empty resource"));
    }

    let spec = raw
        .strip_prefix("bytes=")
        .ok_or_else(|| RangeNotSatisfiable::new("unsupported range unit"))?
        .trim();

    if spec.contains(',') {
        return Err(RangeNotSatisfiable::new("multi-range requests are not supported"));
    }

    let (start_str, end_str) = spec
        .split_once('-')
        .ok_or_else(|| RangeNotSatisfiable::new("missing range separator '-'"))?;
    let start_str = start_str.trim();
    let end_str = end_str.trim();

    if start_str.is_empty() && end_str.is_empty() {
        return Err(RangeNotSatisfiable::new("empty byte range"));
    }

    if start_str.is_empty() {
        // Suffix range: bytes=-N
        let suffix: u64 = end_str
            .parse()
            .map_err(|_| RangeNotSatisfiable::new("invalid suffix length"))?;
        if suffix == 0 {
            return Err(RangeNotSatisfiable::new("suffix length must be greater than zero"));
        }
        let len = suffix.min(total_len);
        let start = total_len - len;
        let end = total_len - 1;
        return Ok(Some(ByteRange { start, end }));
    }

    let start: u64 = start_str
        .parse()
        .map_err(|_| RangeNotSatisfiable::new("invalid range start"))?;
    if start >= total_len {
        return Err(RangeNotSatisfiable::new("range start past end of resource"));
    }

    let end = if end_str.is_empty() {
        total_len - 1
    } else {
        let parsed: u64 = end_str
            .parse()
            .map_err(|_| RangeNotSatisfiable::new("invalid range end"))?;
        if parsed < start {
            return Err(RangeNotSatisfiable::new("range end precedes range start"));
        }
        parsed.min(total_len - 1)
    };

    Ok(Some(ByteRange { start, end }))
}

/// Returns `true` when an I/O error represents an expected client disconnect.
#[inline]
pub fn is_client_disconnect_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::NotConnected
    )
}

/// Infers an appropriate media MIME type from a local file path extension.
pub fn guess_content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("mp4" | "m4v" | "mov") => "video/mp4",
        Some("mkv") => "video/x-matroska",
        Some("webm") => "video/webm",
        Some("flv") => "video/x-flv",
        Some("ts" | "m2ts") => "video/mp2t",
        Some("m3u8") => "application/vnd.apple.mpegurl",
        Some("mpd") => "application/dash+xml",
        Some("avi") => "video/x-msvideo",
        Some("mp3") => "audio/mpeg",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("flac") => "audio/flac",
        Some("ogg" | "opus") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("vtt") => "text/vtt; charset=utf-8",
        Some("srt") => "application/x-subrip; charset=utf-8",
        Some("ass" | "ssa") => "text/plain; charset=utf-8",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("json") => "application/json",
        Some("xml") => "application/xml",
        _ => "application/octet-stream",
    }
}

/// Serves a local media file with full HTTP `206 Partial Content` byte-range support.
///
/// Uses `content_type_override` when provided (e.g. from sniffed container metadata),
/// otherwise infers MIME type from the file extension.
pub async fn serve_local_file_range(path: impl AsRef<Path>, headers: &HeaderMap) -> Response {
    serve_local_file_range_with_type(path, headers, None).await
}

/// Variant of [`serve_local_file_range`] accepting an explicit sniffed `Content-Type`.
pub async fn serve_local_file_range_with_type(
    path: impl AsRef<Path>,
    headers: &HeaderMap,
    content_type_override: Option<&str>,
) -> Response {
    let path = path.as_ref();
    let mut file = match File::open(path).await {
        Ok(f) => f,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return simple_response(StatusCode::NOT_FOUND, "file not found");
        }
        Err(err) => {
            debug!(path = %path.display(), error = %err, "failed to open local media file");
            return simple_response(StatusCode::INTERNAL_SERVER_ERROR, "failed to open file");
        }
    };

    let total_len = match file.metadata().await {
        Ok(meta) => meta.len(),
        Err(err) => {
            debug!(path = %path.display(), error = %err, "failed to stat local media file");
            return simple_response(StatusCode::INTERNAL_SERVER_ERROR, "failed to stat file");
        }
    };

    let content_type = content_type_override.unwrap_or_else(|| guess_content_type(path));
    let range_hdr = headers.get(RANGE).and_then(|v| v.to_str().ok());

    let parsed_range = match parse_range_header(range_hdr, total_len) {
        Ok(r) => r,
        Err(err) => {
            trace!(path = %path.display(), range = ?range_hdr, error = %err, "unsatisfiable range request");
            return err.into_response(total_len);
        }
    };

    let (status, range_start, bytes_to_send, content_range_val) = match parsed_range {
        Some(r) => (
            StatusCode::PARTIAL_CONTENT,
            r.start,
            r.len(),
            Some(format!("bytes {}-{}/{}", r.start, r.end, total_len)),
        ),
        None => (StatusCode::OK, 0, total_len, None),
    };

    if range_start > 0 && let Err(err) = file.seek(SeekFrom::Start(range_start)).await {
        debug!(path = %path.display(), range_start, error = %err, "failed to seek local media file");
        return simple_response(StatusCode::INTERNAL_SERVER_ERROR, "failed to seek file");
    }

    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(4);
    let path_log = path.display().to_string();

    tokio::spawn(async move {
        let mut remaining = bytes_to_send;
        let mut buf = BytesMut::with_capacity(STREAM_CHUNK_SIZE.min(remaining as usize).max(1));
        while remaining > 0 {
            let to_read = (remaining as usize).min(STREAM_CHUNK_SIZE);
            buf.reserve(to_read);
            let mut limited = (&mut file).take(to_read as u64);
            match limited.read_buf(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    remaining -= n as u64;
                    if tx.send(Ok(buf.split().freeze())).await.is_err() {
                        trace!(path = %path_log, "client disconnected during local range stream");
                        break;
                    }
                }
                Err(err) => {
                    if is_client_disconnect_error(&err) {
                        debug!(path = %path_log, error = %err, "local stream closed by client disconnect");
                    } else {
                        debug!(path = %path_log, error = %err, "error reading local file during stream");
                    }
                    let _ = tx.send(Err(err)).await;
                    break;
                }
            }
        }
    });

    let body = Body::from_stream(ReceiverStream::new(rx));
    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    let resp_headers = resp.headers_mut();
    resp_headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(val) = HeaderValue::from_str(content_type) {
        resp_headers.insert(CONTENT_TYPE, val);
    }
    if let Ok(val) = HeaderValue::from_str(&bytes_to_send.to_string()) {
        resp_headers.insert(CONTENT_LENGTH, val);
    }
    if let Some(cr) = content_range_val && let Ok(val) = HeaderValue::from_str(&cr) {
        resp_headers.insert(CONTENT_RANGE, val);
    }
    resp
}

/// Parses inclusive byte bounds `(start, end)` from an HTTP `Content-Range: bytes start-end/total` header.
fn parse_content_range_bounds(headers: &HeaderMap) -> Option<(u64, u64)> {
    let raw = headers.get(CONTENT_RANGE)?.to_str().ok()?.trim();
    let rest = raw.strip_prefix("bytes ")?;
    let range_part = rest.split('/').next()?.trim();
    let (start_s, end_s) = range_part.split_once('-')?;
    let start = start_s.trim().parse::<u64>().ok()?;
    let end = end_s.trim().parse::<u64>().ok()?;
    if end >= start {
        Some((start, end))
    } else {
        None
    }
}

/// Parses `Content-Length` header into a byte count.
fn parse_content_length(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(CONTENT_LENGTH)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
}

/// Streams an upstream HTTP(S) media resource through the server, forwarding
/// `Range` and provider-specific headers (e.g. `User-Agent`, `Referer`, `Cookie`).
///
/// Preserves upstream `200`/`206` status codes and `Content-Range`,
/// `Content-Length`, `Accept-Ranges`, `Content-Type`, `ETag`, `Last-Modified`,
/// and `Cache-Control` headers. Automatically resumes mid-stream disconnects.
pub async fn proxy_http_stream(
    client: &reqwest::Client,
    url: &str,
    forward_headers: &HeaderMap,
    req_headers: &HeaderMap,
) -> Response {
    proxy_http_stream_with_fallback_and_type(
        client,
        &[url.to_string()],
        forward_headers,
        req_headers,
        None,
    )
    .await
}

/// Variant of [`proxy_http_stream`] accepting a sniffed `Content-Type` override
/// used when the upstream omits `Content-Type` or responds with `application/octet-stream`.
pub async fn proxy_http_stream_with_type(
    client: &reqwest::Client,
    url: &str,
    forward_headers: &HeaderMap,
    req_headers: &HeaderMap,
    content_type_override: Option<&str>,
) -> Response {
    proxy_http_stream_with_fallback_and_type(
        client,
        &[url.to_string()],
        forward_headers,
        req_headers,
        content_type_override,
    )
    .await
}

/// Variant of [`proxy_http_stream`] that cycles across fallback candidate URLs
/// both for initial connection failures (`403`/`404`/`5xx`) and for mid-stream
/// upstream disconnects (transparently resuming with `Range: bytes=next-end`
/// so HTTP/1.1 clients do not hit `ERR_CONNECTION_RESET` and HTTP/2 clients do
/// not hit `ERR_HTTP2_PROTOCOL_ERROR`).
pub async fn proxy_http_stream_with_fallback(
    client: &reqwest::Client,
    urls: &[String],
    forward_headers: &HeaderMap,
    req_headers: &HeaderMap,
) -> Response {
    proxy_http_stream_with_fallback_and_type(client, urls, forward_headers, req_headers, None).await
}

/// Variant of [`proxy_http_stream_with_fallback`] accepting a sniffed `Content-Type` override.
pub async fn proxy_http_stream_with_fallback_and_type(
    client: &reqwest::Client,
    urls: &[String],
    forward_headers: &HeaderMap,
    req_headers: &HeaderMap,
    content_type_override: Option<&str>,
) -> Response {
    if urls.is_empty() {
        return simple_response(StatusCode::BAD_GATEWAY, "no upstream segment candidates");
    }

    let mut chosen: Option<(reqwest::Response, usize, StatusCode, HeaderMap)> = None;
    let mut last_error_resp: Option<Response> = None;

    for (idx, url) in urls.iter().enumerate() {
        let mut req = client.get(url);
        for (name, value) in forward_headers {
            req = req.header(name, value);
        }
        for hdr in [RANGE, IF_RANGE] {
            if let Some(val) = req_headers.get(&hdr) {
                req = req.header(hdr, val);
            }
        }

        let upstream = match req.send().await {
            Ok(r) => r,
            Err(err) => {
                warn!(url = %url, error = %err, "upstream media proxy request failed");
                last_error_resp = Some(simple_response(
                    StatusCode::BAD_GATEWAY,
                    "upstream request failed",
                ));
                continue;
            }
        };

        let status =
            StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
        if status.is_success() || status == StatusCode::PARTIAL_CONTENT {
            let hdrs = upstream.headers().clone();
            chosen = Some((upstream, idx, status, hdrs));
            break;
        }

        let retryable = matches!(
            status,
            StatusCode::FORBIDDEN
                | StatusCode::NOT_FOUND
                | StatusCode::BAD_GATEWAY
                | StatusCode::SERVICE_UNAVAILABLE
                | StatusCode::GATEWAY_TIMEOUT
        );
        let hdrs = upstream.headers().clone();
        let mut r = Response::new(Body::empty());
        *r.status_mut() = status;
        if let Some(ct) = hdrs.get(CONTENT_TYPE) {
            r.headers_mut().insert(CONTENT_TYPE, ct.clone());
        }
        last_error_resp = Some(r);
        if !retryable {
            break;
        }
    }

    let Some((upstream, initial_idx, status, upstream_headers)) = chosen else {
        return last_error_resp
            .unwrap_or_else(|| simple_response(StatusCode::BAD_GATEWAY, "upstream request failed"));
    };

    let range_bounds = parse_content_range_bounds(&upstream_headers).or_else(|| {
        if status == StatusCode::OK {
            parse_content_length(&upstream_headers).and_then(|len| {
                if len > 0 {
                    Some((0, len - 1))
                } else {
                    None
                }
            })
        } else {
            None
        }
    });
    let expected_len = parse_content_length(&upstream_headers)
        .or_else(|| range_bounds.map(|(s, e)| e.saturating_sub(s).saturating_add(1)));

    let client_clone = client.clone();
    let urls_owned: Vec<String> = urls.to_vec();
    let fwd_owned = forward_headers.clone();

    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(8);
    tokio::spawn(async move {
        let mut current_stream = upstream.bytes_stream();
        let mut current_idx = initial_idx;
        let mut bytes_sent: u64 = 0;
        let mut resume_attempts: usize = 0;
        const MAX_RESUMES: usize = 3;

        'outer: loop {
            let mut stream_err: Option<String> = None;
            while let Some(chunk) = current_stream.next().await {
                match chunk {
                    Ok(bytes) => {
                        let n = bytes.len() as u64;
                        if tx.send(Ok(bytes)).await.is_err() {
                            trace!(
                                url = %urls_owned[current_idx],
                                bytes_sent,
                                "client disconnected during upstream range proxy"
                            );
                            break 'outer;
                        }
                        bytes_sent = bytes_sent.saturating_add(n);
                    }
                    Err(err) => {
                        stream_err = Some(err.to_string());
                        break;
                    }
                }
            }

            let incomplete = expected_len.is_some_and(|exp| bytes_sent < exp);
            if stream_err.is_none() && !incomplete {
                break 'outer;
            }

            if let Some((start, end)) = range_bounds
                && resume_attempts < MAX_RESUMES
                && incomplete
            {
                let next_start = start.saturating_add(bytes_sent);
                if next_start <= end {
                    resume_attempts += 1;
                    let next_idx = (current_idx + 1) % urls_owned.len();
                    let next_url = &urls_owned[next_idx];
                    let resume_range = format!("bytes={next_start}-{end}");
                    warn!(
                        url = %urls_owned[current_idx],
                        next_url = %next_url,
                        bytes_sent,
                        expected_len = expected_len.unwrap_or(0),
                        attempt = resume_attempts,
                        error = %stream_err.as_deref().unwrap_or("premature EOF"),
                        "upstream stream interrupted; resuming range on fallback CDN"
                    );
                    let mut req = client_clone
                        .get(next_url)
                        .header(RANGE, resume_range);
                    for (name, value) in &fwd_owned {
                        req = req.header(name, value);
                    }
                    match req.send().await {
                        Ok(resp) if resp.status() == StatusCode::PARTIAL_CONTENT => {
                            current_idx = next_idx;
                            current_stream = resp.bytes_stream();
                            continue 'outer;
                        }
                        Ok(resp) => {
                            warn!(
                                next_url = %next_url,
                                status = %resp.status(),
                                "range resume rejected by fallback CDN"
                            );
                        }
                        Err(err) => {
                            warn!(
                                next_url = %next_url,
                                error = %err,
                                "range resume request failed"
                            );
                        }
                    }
                }
            }

            let msg = stream_err.unwrap_or_else(|| {
                format!(
                    "upstream stream ended early ({bytes_sent}/{} bytes)",
                    expected_len.unwrap_or(0)
                )
            });
            warn!(
                url = %urls_owned[current_idx],
                bytes_sent,
                expected_len = expected_len.unwrap_or(0),
                error = %msg,
                "upstream stream aborted"
            );
            let io_err = std::io::Error::new(std::io::ErrorKind::BrokenPipe, msg);
            let _ = tx.send(Err(io_err)).await;
            break 'outer;
        }
    });

    let body = Body::from_stream(ReceiverStream::new(rx));
    let mut resp = Response::new(body);
    *resp.status_mut() = status;
    let resp_headers = resp.headers_mut();

    for hdr in [
        CONTENT_TYPE,
        CONTENT_LENGTH,
        CONTENT_RANGE,
        ACCEPT_RANGES,
        ETAG,
        LAST_MODIFIED,
        CACHE_CONTROL,
    ] {
        if let Some(val) = upstream_headers.get(&hdr) {
            resp_headers.insert(hdr, val.clone());
        }
    }
    if let Some(override_ct) = content_type_override
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("application/octet-stream"))
    {
        let should_override = resp_headers
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|ct| {
                let lower = ct.trim().to_ascii_lowercase();
                lower.is_empty()
                    || lower.starts_with("application/octet-stream")
                    || lower.starts_with("binary/octet-stream")
            })
            .unwrap_or(true);
        if should_override && let Ok(val) = HeaderValue::from_str(override_ct) {
            resp_headers.insert(CONTENT_TYPE, val);
        }
    }
    if !resp_headers.contains_key(ACCEPT_RANGES) {
        resp_headers.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    }

    resp
}

/// Streams an arbitrary [`AsyncRead`] source (such as an FFmpeg fMP4 remux stdout pipe)
/// as a chunked HTTP `200 OK` response with `Cache-Control: no-store`.
pub fn stream_async_reader<R>(reader: R, content_type: &str) -> Response
where
    R: AsyncRead + Send + Unpin + 'static,
{
    let stream = ReaderStream::with_capacity(reader, STREAM_CHUNK_SIZE);
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(4);

    tokio::spawn(async move {
        tokio::pin!(stream);
        while let Some(item) = stream.next().await {
            match item {
                Ok(bytes) => {
                    if tx.send(Ok(bytes)).await.is_err() {
                        trace!("client disconnected during async reader stream");
                        break;
                    }
                }
                Err(err) => {
                    if is_client_disconnect_error(&err) {
                        debug!(error = %err, "async reader stream stopped on disconnect/eof");
                    } else {
                        debug!(error = %err, "async reader stream read error");
                    }
                    let _ = tx.send(Err(err)).await;
                    break;
                }
            }
        }
    });

    let mut resp = Response::new(Body::from_stream(ReceiverStream::new(rx)));
    *resp.status_mut() = StatusCode::OK;
    let headers = resp.headers_mut();
    if let Ok(val) = HeaderValue::from_str(content_type) {
        headers.insert(CONTENT_TYPE, val);
    } else {
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
    }
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn simple_response(status: StatusCode, msg: &'static str) -> Response {
    let mut resp = Response::new(Body::from(msg));
    *resp.status_mut() = status;
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"));
    resp
}

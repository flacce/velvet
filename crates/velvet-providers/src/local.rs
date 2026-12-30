//! Local filesystem media provider with strict canonical path-traversal protection
//! and sidecar subtitle discovery.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use velvet_common::{
    AppError, AppResult, MediaKind, MediaProvider, ProviderConfig, ProviderEntry, ProviderKind,
    ResolvedMedia, SubtitleTrack,
};

use crate::sniff::{engine_hint_for, sniff_file};

/// Local directory provider scoped strictly to `config.endpoint`.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalProvider;

impl LocalProvider {
    pub const fn new() -> Self {
        Self
    }

    /// Resolves `rel_path` strictly inside `root_dir`, rejecting any `..` traversal
    /// or symlink that escapes the canonical root.
    pub fn resolve_safe_path(root_dir: &str, rel_path: &str) -> AppResult<PathBuf> {
        let root_raw = Path::new(root_dir);
        let root = std::fs::canonicalize(root_raw).map_err(|e| {
            AppError::NotFound(format!("local provider root '{root_dir}' invalid: {e}"))
        })?;

        let trimmed = rel_path.trim().trim_start_matches(['/', '\\']);
        let candidate_rel = Path::new(trimmed);
        for comp in candidate_rel.components() {
            match comp {
                Component::ParentDir | Component::Prefix(_) | Component::RootDir => {
                    return Err(AppError::Forbidden(format!(
                        "path traversal rejected: '{rel_path}'"
                    )));
                }
                Component::CurDir | Component::Normal(_) => {}
            }
        }

        let joined = if trimmed.is_empty() {
            root.clone()
        } else {
            root.join(candidate_rel)
        };

        let canonical = std::fs::canonicalize(&joined).map_err(|e| {
            AppError::NotFound(format!("local path '{rel_path}' not found: {e}"))
        })?;

        if !canonical.starts_with(&root) {
            return Err(AppError::Forbidden(format!(
                "path escapes provider root: '{rel_path}'"
            )));
        }

        Ok(canonical)
    }

    async fn list_dir_inner(
        &self,
        config: &ProviderConfig,
        path: &str,
    ) -> AppResult<Vec<ProviderEntry>> {
        let root = std::fs::canonicalize(&config.endpoint).map_err(|e| {
            AppError::NotFound(format!(
                "local provider root '{}' invalid: {e}",
                config.endpoint
            ))
        })?;
        let target_dir = Self::resolve_safe_path(&config.endpoint, path)?;
        if !target_dir.is_dir() {
            return Err(AppError::BadRequest(format!(
                "path '{path}' is not a directory"
            )));
        }

        let mut reader = tokio::fs::read_dir(&target_dir).await?;
        let mut entries = Vec::new();
        while let Some(entry) = reader.next_entry().await? {
            let file_name = entry.file_name().to_string_lossy().into_owned();
            let full_path = entry.path();
            let meta = match entry.metadata().await {
                Ok(m) => m,
                Err(_) => continue,
            };
            let is_dir = meta.is_dir();
            let rel = full_path
                .strip_prefix(&root)
                .unwrap_or(&full_path)
                .to_string_lossy()
                .replace('\\', "/");
            let modified_at = meta.modified().ok().map(DateTime::<Utc>::from);
            let media_kind = if is_dir {
                None
            } else {
                Some(guess_media_kind(&file_name))
            };
            entries.push(ProviderEntry {
                name: file_name,
                path: rel,
                is_dir,
                size: if is_dir { None } else { Some(meta.len()) },
                modified_at,
                thumbnail: None,
                media_kind,
            });
        }

        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(entries)
    }

    async fn resolve_inner(
        &self,
        config: &ProviderConfig,
        target: &str,
    ) -> AppResult<ResolvedMedia> {
        let canonical = Self::resolve_safe_path(&config.endpoint, target)?;
        if !canonical.is_file() {
            return Err(AppError::BadRequest(format!(
                "local target '{target}' is not a regular file"
            )));
        }

        let sniff = sniff_file(&canonical).await?;
        let engine_hint = engine_hint_for(&sniff);
        let use_proxy = sniff.needs_remux;
        let subtitles = discover_sidecar_subtitles(&canonical).await;
        let title = canonical
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_string());

        Ok(ResolvedMedia {
            url: None,
            local_path: Some(canonical.to_string_lossy().into_owned()),
            headers: BTreeMap::new(),
            sniff,
            subtitles,
            engine_hint,
            use_proxy,
            title,
            duration_secs: None,
            qualities: Vec::new(),
            active_quality: None,
            cdns: Vec::new(),
            active_cdn: None,
            dash_tracks: None,
        })
    }
}

impl MediaProvider for LocalProvider {
    type ListDirFuture<'a> = impl Future<Output = AppResult<Vec<ProviderEntry>>> + Send + 'a;
    type ResolveFuture<'a> = impl Future<Output = AppResult<ResolvedMedia>> + Send + 'a;

    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }

    fn list_dir<'a>(
        &'a self,
        config: &'a ProviderConfig,
        path: &'a str,
    ) -> Self::ListDirFuture<'a> {
        self.list_dir_inner(config, path)
    }

    fn resolve<'a>(
        &'a self,
        config: &'a ProviderConfig,
        target: &'a str,
    ) -> Self::ResolveFuture<'a> {
        self.resolve_inner(config, target)
    }
}

async fn discover_sidecar_subtitles(video_path: &Path) -> Vec<SubtitleTrack> {
    let (Some(parent), Some(stem)) = (video_path.parent(), video_path.file_stem()) else {
        return Vec::new();
    };
    let stem_lower = stem.to_string_lossy().to_ascii_lowercase();
    let mut reader = match tokio::fs::read_dir(parent).await {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };

    let mut tracks = Vec::new();
    while let Ok(Some(entry)) = reader.next_entry().await {
        let p = entry.path();
        if p == video_path || !p.is_file() {
            continue;
        }
        let Some(ext) = p.extension().and_then(|s| s.to_str()) else {
            continue;
        };
        let ext_lower = ext.to_ascii_lowercase();
        if !matches!(ext_lower.as_str(), "vtt" | "srt" | "ass") {
            continue;
        }
        let name = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let file_stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if file_stem == stem_lower || file_stem.starts_with(&format!("{stem_lower}.")) {
            tracks.push(SubtitleTrack {
                label: name,
                language: None,
                url: p.to_string_lossy().into_owned(),
                format: ext_lower,
                is_default: tracks.is_empty(),
            });
        }
    }
    tracks
}

fn guess_media_kind(name: &str) -> MediaKind {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp3" | "flac" | "wav" | "aac" | "m4a" | "ogg" | "opus" => MediaKind::Audio,
        "m3u8" | "mpd" => MediaKind::Stream,
        _ => MediaKind::Video,
    }
}

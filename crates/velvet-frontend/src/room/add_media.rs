use std::collections::BTreeMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;
use velvet_common::dto::{AddPlaylistItemRequest, ResolveMediaRequest};
use velvet_common::models::{MediaKind, ProviderConfig, ProviderEntry, ProviderKind};

use crate::api;
use crate::i18n::use_lang;
use crate::icons::icon;
use crate::media_browser::ProviderDirBrowser;

use super::bili_feed::BiliFeedPanel;
use super::sidebar::append_playlist_item;
use super::state::RoomCtx;

#[component]
pub fn AddMediaModal(ctx: RoomCtx) -> impl IntoView {
    let lang = use_lang();
    let mode = RwSignal::new("rcmd");
    let user_picked_mode = RwSignal::new(false);
    let title = RwSignal::new(String::new());
    let target = RwSignal::new(String::new());
    let kind = RwSignal::new("direct".to_string());
    let err = RwSignal::new(String::new());
    let adding_folder = RwSignal::new(false);

    let providers = RwSignal::new(Vec::<ProviderConfig>::new());
    let providers_loaded = RwSignal::new(false);

    spawn_local(async move {
        if let Ok(list) = api::list_providers().await {
            let has_bili = list.iter().any(|p| p.kind == ProviderKind::Bilibili);
            let has_browsable = list
                .iter()
                .any(|p| matches!(p.kind, ProviderKind::Alist | ProviderKind::Local));
            providers.set(list);
            if !user_picked_mode.get_untracked() {
                if has_bili {
                    mode.set("rcmd");
                } else if has_browsable {
                    mode.set("browse");
                } else {
                    mode.set("url");
                }
            }
        }
        providers_loaded.set(true);
    });

    let add_and_close = move |req: AddPlaylistItemRequest| {
        let rid = ctx.room_id.get_untracked();
        spawn_local(async move {
            let is_first = ctx.current_media.get_untracked().is_none();
            match append_playlist_item(ctx, &rid, &req, is_first).await {
                Ok(()) => ctx.show_add_media.set(false),
                Err(e) => err.set(e),
            }
        });
    };

    let add_entries_batch = move |pid: Uuid, pk: ProviderKind, items: Vec<ProviderEntry>| {
        let mut files: Vec<ProviderEntry> = items.into_iter().filter(|e| !e.is_dir).collect();
        if files.is_empty() {
            err.set(
                lang.get_untracked()
                    .pick("该文件夹下没有可添加的媒体文件", "No playable files in this folder")
                    .to_string(),
            );
            return;
        }
        files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        let rid = ctx.room_id.get_untracked();
        adding_folder.set(true);
        err.set(String::new());
        spawn_local(async move {
            let mut added = 0usize;
            for entry in files {
                let req = AddPlaylistItemRequest {
                    title: entry.name,
                    kind: entry.media_kind.unwrap_or(MediaKind::Video),
                    provider_id: Some(pid),
                    provider_kind: pk,
                    source: entry.path,
                    duration_secs: None,
                    thumbnail: entry.thumbnail,
                    headers: BTreeMap::new(),
                    subtitles: Vec::new(),
                };
                let is_first = ctx.current_media.get_untracked().is_none() && added == 0;
                match append_playlist_item(ctx, &rid, &req, is_first).await {
                    Ok(()) => added += 1,
                    Err(e) => err.set(e),
                }
            }
            adding_folder.set(false);
            if added > 0 {
                ctx.toast.run((
                    format!(
                        "{} {added} {}",
                        lang.get_untracked().pick("已添加", "Added"),
                        lang.get_untracked().pick("个文件", "files")
                    ),
                    false,
                ));
                ctx.show_add_media.set(false);
            }
        });
    };

    let submit_url = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let t = target.get().trim().to_string();
        if t.is_empty() {
            return;
        }
        let pk = if kind.get() == "bilibili" || t.contains("bilibili.com") || t.starts_with("BV") {
            ProviderKind::Bilibili
        } else {
            ProviderKind::Direct
        };
        let user_title = title.get().trim().to_string();
        let has_explicit_page = t.split('?').nth(1).is_some_and(|q| {
            q.split('&').any(|pair| {
                let mut parts = pair.splitn(2, '=');
                matches!(parts.next(), Some("p"))
                    && parts.next().is_some_and(|v| v.parse::<u32>().is_ok())
            })
        });
        let cached_bili_pid = providers
            .get_untracked()
            .into_iter()
            .find(|p| p.enabled && p.kind == ProviderKind::Bilibili)
            .map(|p| p.id);
        let rid = ctx.room_id.get_untracked();
        err.set(String::new());
        spawn_local(async move {
            // Auto-expand multi-page Bilibili videos (e.g. BV1... without ?p=) into playlist items.
            if pk == ProviderKind::Bilibili && !has_explicit_page {
                let bili_pid = match cached_bili_pid {
                    Some(id) => Some(id),
                    None => api::list_providers().await.ok().and_then(|list| {
                        list.into_iter()
                            .find(|p| p.enabled && p.kind == ProviderKind::Bilibili)
                            .map(|p| p.id)
                    }),
                };
                if let Some(pid) = bili_pid
                    && let Ok(browse) = api::browse_media(pid, &t).await
                    && browse.entries.len() > 1
                {
                    adding_folder.set(true);
                    let mut added = 0usize;
                    for entry in browse.entries {
                        let req = AddPlaylistItemRequest {
                            title: entry.name,
                            kind: entry.media_kind.unwrap_or(MediaKind::Video),
                            provider_id: Some(pid),
                            provider_kind: ProviderKind::Bilibili,
                            source: entry.path,
                            duration_secs: entry.size.map(|s| s as f64),
                            thumbnail: entry.thumbnail,
                            headers: BTreeMap::new(),
                            subtitles: Vec::new(),
                        };
                        let is_first = ctx.current_media.get_untracked().is_none() && added == 0;
                        match append_playlist_item(ctx, &rid, &req, is_first).await {
                            Ok(()) => added += 1,
                            Err(e) => err.set(e),
                        }
                    }
                    adding_folder.set(false);
                    if added > 0 {
                        ctx.toast.run((
                            format!(
                                "{} {added} {}",
                                lang.get_untracked().pick("已添加", "Added"),
                                lang.get_untracked().pick("个分 P", "parts")
                            ),
                            false,
                        ));
                        ctx.show_add_media.set(false);
                    }
                    return;
                }
            }

            let mut final_title = user_title;
            let mut dur = None;
            if let Ok(resp) = api::resolve_media(&ResolveMediaRequest {
                provider_id: None,
                provider_kind: Some(pk),
                target: t.clone(),
                quality: None,
                cdn: None,
            })
            .await
            {
                if final_title.is_empty() {
                    final_title = resp.resolved.title.unwrap_or_else(|| t.clone());
                }
                dur = resp.resolved.duration_secs;
            }
            if final_title.is_empty() {
                final_title = t.clone();
            }
            add_and_close(AddPlaylistItemRequest {
                title: final_title,
                kind: MediaKind::Video,
                provider_id: None,
                provider_kind: pk,
                source: t,
                duration_secs: dur,
                thumbnail: None,
                headers: BTreeMap::new(),
                subtitles: Vec::new(),
            });
        });
    };

    view! {
        <div class="overlay" on:click=move |ev| {
            if ev.target().is_some_and(|t| t == ev.current_target().unwrap()) {
                ctx.show_add_media.set(false);
            }
        }>
            <div class="card modal" style="max-width:640px;width:94vw">
                <div class="modal-head">
                    <h3>{move || lang.get().pick("添加影片到播放列表", "Add Media to Playlist")}</h3>
                    <button class="btn icon-btn ghost" type="button" on:click=move |_| ctx.show_add_media.set(false)>{icon("close", true)}</button>
                </div>
                <div class="tabs tabs-4" style="margin-bottom:12px">
                    <button type="button" class:active=move || mode.get() == "rcmd" on:click=move |_| {
                        user_picked_mode.set(true);
                        mode.set("rcmd");
                    }>
                        {move || lang.get().pick("B站推荐", "Recommended")}
                    </button>
                    <button type="button" class:active=move || mode.get() == "history" on:click=move |_| {
                        user_picked_mode.set(true);
                        mode.set("history");
                    }>
                        {move || lang.get().pick("观看历史", "History")}
                    </button>
                    <button type="button" class:active=move || mode.get() == "browse" on:click=move |_| {
                        user_picked_mode.set(true);
                        mode.set("browse");
                    }>
                        {move || lang.get().pick("浏览片源", "Browse Provider")}
                    </button>
                    <button type="button" class:active=move || mode.get() == "url" on:click=move |_| {
                        user_picked_mode.set(true);
                        mode.set("url");
                    }>
                        {move || lang.get().pick("直链 / B站", "URL / Bilibili")}
                    </button>
                </div>

                <Show when=move || mode.get() == "rcmd">
                    <BiliFeedPanel is_history=false providers=providers on_add=Callback::new(add_and_close) />
                </Show>

                <Show when=move || mode.get() == "history">
                    <BiliFeedPanel
                        is_history=true
                        providers=providers
                        on_add=Callback::new(add_and_close)
                        on_history_progress=Callback::new(move |(bvid, pos)| {
                            ctx.pending_resume.set(Some((bvid, pos)));
                        })
                    />
                </Show>

                <Show when=move || mode.get() == "browse">
                    <p class="error">{move || err.get()}</p>
                    <ProviderDirBrowser
                        providers=providers
                        providers_loaded=providers_loaded
                        on_add_file=Callback::new(add_and_close)
                        on_add_batch=Callback::new(move |(pid, pk, items)| add_entries_batch(pid, pk, items))
                    />
                </Show>

                <Show when=move || mode.get() == "url">
                    <form on:submit=submit_url>
                        <label>
                            <span>{move || lang.get().pick("类型", "Provider")}</span>
                            <select prop:value=move || kind.get() on:change=move |ev| kind.set(event_target_value(&ev))>
                                <option value="direct">{move || lang.get().pick("直链 (MP4/HLS/FLV/DASH)", "Direct URL")}</option>
                                <option value="bilibili">"Bilibili (BV / URL)"</option>
                            </select>
                        </label>
                        <label>
                            <span>{move || lang.get().pick("链接或 BV 号", "URL or BV ID")}</span>
                            <input required placeholder="https://... 或 BV1..."
                                   prop:value=move || target.get()
                                   on:input=move |ev| target.set(event_target_value(&ev)) />
                        </label>
                        <label>
                            <span>{move || lang.get().pick("标题（留空自动获取）", "Title (optional)")}</span>
                            <input prop:value=move || title.get() on:input=move |ev| title.set(event_target_value(&ev)) />
                        </label>
                        <p class="error">{move || err.get()}</p>
                        <div class="row between" style="margin-top:12px">
                            <button class="btn ghost" type="button" on:click=move |_| ctx.show_add_media.set(false)>{move || lang.get().pick("取消", "Cancel")}</button>
                            <button class="btn primary" type="submit" disabled=move || adding_folder.get()>
                                {move || lang.get().pick("加入播放列表", "Add")}
                            </button>
                        </div>
                    </form>
                </Show>
            </div>
        </div>
    }
}

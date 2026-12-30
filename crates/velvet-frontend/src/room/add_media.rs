use std::collections::BTreeMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;
use velvet_common::dto::{AddPlaylistItemRequest, ResolveMediaRequest};
use velvet_common::models::{MediaKind, ProviderConfig, ProviderEntry, ProviderKind};

use crate::api;
use crate::i18n::use_lang;
use crate::icons::icon;

use super::bili_feed::BiliFeedPanel;
use super::sidebar::append_playlist_item;
use super::state::RoomCtx;

#[component]
pub fn AddMediaModal(ctx: RoomCtx) -> impl IntoView {
    let lang = use_lang();
    let mode = RwSignal::new("url");
    let user_picked_mode = RwSignal::new(false);
    let title = RwSignal::new(String::new());
    let target = RwSignal::new(String::new());
    let kind = RwSignal::new("direct".to_string());
    let err = RwSignal::new(String::new());

    let providers = RwSignal::new(Vec::<ProviderConfig>::new());
    let providers_loaded = RwSignal::new(false);
    let browsable_providers = move || {
        providers
            .get()
            .into_iter()
            .filter(|p| matches!(p.kind, ProviderKind::Local | ProviderKind::Alist))
            .collect::<Vec<_>>()
    };
    let sel_provider = RwSignal::new(None::<Uuid>);
    let cur_path = RwSignal::new("/".to_string());
    let entries = RwSignal::new(Vec::<ProviderEntry>::new());
    let loading_dir = RwSignal::new(false);
    let browse_gen = RwSignal::new(0u64);

    let load_dir = move |pid: Uuid, path: String| {
        let req_gen = browse_gen.get_untracked().wrapping_add(1);
        browse_gen.set(req_gen);
        cur_path.set(path.clone());
        err.set(String::new());
        entries.set(Vec::new());
        loading_dir.set(true);
        spawn_local(async move {
            let res = api::browse_media(pid, &path).await;
            if browse_gen.get_untracked() != req_gen {
                return;
            }
            match res {
                Ok(resp) => entries.set(resp.entries),
                Err(e) => err.set(e),
            }
            loading_dir.set(false);
        });
    };

    spawn_local(async move {
        if let Ok(list) = api::list_providers().await {
            if let Some(first) = list
                .iter()
                .find(|p| matches!(p.kind, ProviderKind::Local | ProviderKind::Alist))
            {
                sel_provider.set(Some(first.id));
            }
            let has_bili = list.iter().any(|p| p.kind == ProviderKind::Bilibili);
            providers.set(list);
            if has_bili && !user_picked_mode.get_untracked() {
                mode.set("rcmd");
            }
        }
        providers_loaded.set(true);
    });

    // Auto-load directory when switching to browse mode or once browsable providers finish loading.
    Effect::new(move |_| {
        let cur_mode = mode.get();
        let pid = sel_provider.get();
        if cur_mode == "browse"
            && let Some(pid) = pid
            && entries.get_untracked().is_empty()
            && !loading_dir.get_untracked()
            && err.get_untracked().is_empty()
        {
            load_dir(pid, cur_path.get_untracked());
        }
    });

    let adding_folder = RwSignal::new(false);

    let add_entries_batch = move |pid: Uuid, items: Vec<ProviderEntry>| {
        let mut files: Vec<ProviderEntry> = items.into_iter().filter(|e| !e.is_dir).collect();
        if files.is_empty() {
            err.set(lang.get_untracked().pick("该文件夹下没有可添加的媒体文件", "No playable files in this folder").to_string());
            return;
        }
        files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        let pk = providers
            .get_untracked()
            .into_iter()
            .find(|p| p.id == pid)
            .map(|p| p.kind)
            .unwrap_or(ProviderKind::Local);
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
                    format!("{} {added} {}", lang.get_untracked().pick("已添加", "Added"), lang.get_untracked().pick("个文件", "files")),
                    false,
                ));
                ctx.show_add_media.set(false);
            }
        });
    };

    let add_folder_by_path = move |pid: Uuid, folder_path: String| {
        adding_folder.set(true);
        err.set(String::new());
        spawn_local(async move {
            match api::browse_media(pid, &folder_path).await {
                Ok(resp) => add_entries_batch(pid, resp.entries),
                Err(e) => {
                    adding_folder.set(false);
                    err.set(e);
                }
            }
        });
    };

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
            }).await {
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
            <div class="card modal" style="max-width:620px;width:92vw">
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
                    <button type="button" class:active=move || mode.get() == "url" on:click=move |_| {
                        user_picked_mode.set(true);
                        mode.set("url");
                    }>
                        {move || lang.get().pick("直链 / B站", "URL / Bilibili")}
                    </button>
                    <button type="button" class:active=move || mode.get() == "browse" on:click=move |_| {
                        user_picked_mode.set(true);
                        mode.set("browse");
                    }>
                        {move || lang.get().pick("浏览片源", "Browse Provider")}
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
                            <button class="btn primary" type="submit">{move || lang.get().pick("加入播放列表", "Add")}</button>
                        </div>
                    </form>
                </Show>

                <Show when=move || mode.get() == "browse">
                    <Show
                        when=move || !browsable_providers().is_empty()
                        fallback=move || view! {
                            <p class="hint">
                                {move || if providers_loaded.get() {
                                    lang.get().pick("暂无可浏览的片源，请先在「片源管理」中添加 AList / OpenList 或本地目录。", "No browsable providers configured. Add an AList / OpenList or Local provider first.")
                                } else {
                                    lang.get().pick("加载片源中…", "Loading providers…")
                                }}
                            </p>
                        }
                    >
                        <div class="row" style="margin-bottom:8px;gap:8px">
                            <select class="grow"
                                    prop:value=move || sel_provider.get().map(|id| id.to_string()).unwrap_or_default()
                                    on:change=move |ev| {
                                        if let Ok(id) = Uuid::parse_str(&event_target_value(&ev)) {
                                            sel_provider.set(Some(id));
                                            load_dir(id, "/".to_string());
                                        }
                                    }>
                                <For
                                    each=browsable_providers
                                    key=|p| p.id
                                    children=|p| view! { <option value=p.id.to_string()>{format!("{} ({})", p.name, p.kind.as_str())}</option> }
                                />
                            </select>
                            <button class="btn sm ghost" type="button"
                                    title=move || lang.get().pick("返回上级", "Parent folder")
                                    on:click=move |_| {
                                        if let Some(pid) = sel_provider.get() {
                                            let p = cur_path.get_untracked();
                                            let parent = p.rsplit_once('/').map(|(a, _)| if a.is_empty() { "/" } else { a }).unwrap_or("/").to_string();
                                            load_dir(pid, parent);
                                        }
                                    }>{icon("back", true)}</button>
                            <button class="btn sm ghost" type="button"
                                    title=move || lang.get().pick("刷新", "Refresh")
                                    on:click=move |_| {
                                        if let Some(pid) = sel_provider.get_untracked() {
                                            load_dir(pid, cur_path.get_untracked());
                                        }
                                    }>{icon("refresh", true)}</button>
                            <button class="btn sm primary" type="button"
                                    disabled=move || adding_folder.get() || entries.get().iter().all(|e| e.is_dir)
                                    on:click=move |_| {
                                        if let Some(pid) = sel_provider.get_untracked() {
                                            add_entries_batch(pid, entries.get_untracked());
                                        }
                                    }>
                                {icon("plus", true)}
                                <span>{move || {
                                    let cnt = entries.get().iter().filter(|e| !e.is_dir).count();
                                    if adding_folder.get() {
                                        lang.get().pick("添加中…", "Adding…").to_string()
                                    } else {
                                        format!("{} ({cnt})", lang.get().pick("加入全部", "Add All"))
                                    }
                                }}</span>
                            </button>
                        </div>
                        <div class="hint" style="margin-bottom:6px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                            {move || cur_path.get()}
                        </div>
                        <p class="error">{move || err.get()}</p>
                        <ul class="list" style="max-height:280px;overflow:auto">
                            <Show when=move || loading_dir.get()>
                                <li class="hint">{move || lang.get().pick("加载目录中…", "Loading directory…")}</li>
                            </Show>
                            <Show when=move || !loading_dir.get() && err.get().is_empty() && entries.get().is_empty()>
                                <li class="hint">{move || lang.get().pick("该目录下没有文件", "No files in this directory")}</li>
                            </Show>
                            <For
                                each=move || entries.get()
                                key=|e| e.path.clone()
                                children=move |e| {
                                    let entry = e.clone();
                                    let folder_path = entry.path.clone();
                                    let is_dir = entry.is_dir;
                                    view! {
                                        <li class="click" on:click=move |_| {
                                            let Some(pid) = sel_provider.get() else { return; };
                                            if entry.is_dir {
                                                load_dir(pid, entry.path.clone());
                                            } else {
                                                let pk = providers.get().into_iter().find(|p| p.id == pid).map(|p| p.kind).unwrap_or(ProviderKind::Local);
                                                add_and_close(AddPlaylistItemRequest {
                                                    title: entry.name.clone(),
                                                    kind: entry.media_kind.unwrap_or(MediaKind::Video),
                                                    provider_id: Some(pid),
                                                    provider_kind: pk,
                                                    source: entry.path.clone(),
                                                    duration_secs: None,
                                                    thumbnail: entry.thumbnail.clone(),
                                                    headers: BTreeMap::new(),
                                                    subtitles: Vec::new(),
                                                });
                                            }
                                        }>
                                            {if is_dir { icon("folder", true).into_any() } else { icon("video", true).into_any() }}
                                            <span class="grow" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">{e.name}</span>
                                            {is_dir.then(|| {
                                                let fp = folder_path.clone();
                                                view! {
                                                    <button class="btn sm outline" type="button"
                                                            disabled=move || adding_folder.get()
                                                            on:click=move |ev| {
                                                                ev.stop_propagation();
                                                                if let Some(pid) = sel_provider.get_untracked() {
                                                                    add_folder_by_path(pid, fp.clone());
                                                                }
                                                            }>
                                                        {icon("plus", true)}
                                                        <span>{move || lang.get().pick("加入", "Add")}</span>
                                                    </button>
                                                }
                                            })}
                                        </li>
                                    }
                                }
                            />
                        </ul>
                    </Show>
                </Show>
            </div>
        </div>
    }
}

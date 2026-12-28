use std::collections::{BTreeMap, BTreeSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;
use velvet_common::dto::{AddPlaylistItemRequest, ResolveMediaRequest};
use velvet_common::models::{MediaKind, PlaylistItem, ProviderConfig, ProviderEntry, ProviderKind};
use velvet_common::ws::WsClientMsg;

use crate::api;
use crate::i18n::use_lang;
use crate::icons::icon;
use crate::storage::format_time;

use super::bili_feed::BiliFeedPanel;
use super::state::RoomCtx;

fn extract_bvid_key(source: &str) -> Option<String> {
    let idx = source.find("BV")?;
    let tail = &source[idx..];
    let len = tail.chars().take_while(|c| c.is_ascii_alphanumeric()).count();
    if len >= 10 {
        Some(tail[..len].to_string())
    } else {
        None
    }
}

fn playlist_group_info(item: &PlaylistItem) -> Option<(String, String)> {
    match item.media.provider_kind {
        ProviderKind::Bilibili => {
            let bvid = extract_bvid_key(&item.media.source)?;
            Some((format!("bili:{bvid}"), bvid))
        }
        ProviderKind::Alist | ProviderKind::Local | ProviderKind::Webdav | ProviderKind::Emby | ProviderKind::Jellyfin => {
            let src = item.media.source.trim().trim_end_matches('/');
            let slash = src.rfind('/')?;
            if slash == 0 {
                return None;
            }
            let dir = &src[..slash];
            let folder = dir.rsplit('/').next().unwrap_or(dir).trim();
            if folder.is_empty() {
                return None;
            }
            Some((
                format!("{}:{dir}", item.media.provider_kind.as_str()),
                folder.to_string(),
            ))
        }
        ProviderKind::Direct => None,
    }
}

enum PlaylistEntry {
    Single(PlaylistItem),
    Group {
        key: String,
        label: String,
        items: Vec<PlaylistItem>,
    },
}

fn group_playlist_items(items: Vec<PlaylistItem>) -> Vec<PlaylistEntry> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for it in &items {
        if let Some((key, _)) = playlist_group_info(it) {
            *counts.entry(key).or_insert(0) += 1;
        }
    }

    let mut result: Vec<PlaylistEntry> = Vec::new();
    let mut group_pos: BTreeMap<String, usize> = BTreeMap::new();

    for it in items {
        if let Some((key, label)) = playlist_group_info(&it)
            && counts.get(&key).copied().unwrap_or(0) >= 2
        {
            if let Some(&idx) = group_pos.get(&key) {
                if let PlaylistEntry::Group { items: g_items, .. } = &mut result[idx] {
                    g_items.push(it);
                }
            } else {
                let idx = result.len();
                group_pos.insert(key.clone(), idx);
                result.push(PlaylistEntry::Group {
                    key,
                    label,
                    items: vec![it],
                });
            }
        } else {
            result.push(PlaylistEntry::Single(it));
        }
    }

    result
}

#[component]
pub fn Sidebar(ctx: RoomCtx) -> impl IntoView {
    let lang = use_lang();
    let chat_input = RwSignal::new(String::new());
    let expanded_groups = RwSignal::new(BTreeSet::<String>::new());

    let submit_chat = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let txt = chat_input.get().trim().to_string();
        if txt.is_empty() {
            return;
        }
        ctx.send_ws(&WsClientMsg::Chat { text: txt });
        chat_input.set(String::new());
    };

    view! {
        <aside class="card side">
            <div class="tabs">
                <button type="button" class:active=move || ctx.active_tab.get() == "chat"
                        on:click=move |_| ctx.active_tab.set("chat")>
                    {move || lang.get().pick("聊天", "Chat")}
                </button>
                <button type="button" class:active=move || ctx.active_tab.get() == "playlist"
                        on:click=move |_| ctx.active_tab.set("playlist")>
                    {move || lang.get().pick("播放列表", "Playlist")}
                </button>
                <button type="button" class:active=move || ctx.active_tab.get() == "members"
                        on:click=move |_| ctx.active_tab.set("members")>
                    {move || {
                        let count = ctx.members.get().len();
                        let has_members = count > 0;
                        let label = lang.get().pick("成员", "Members");
                        view! {
                            <span class="dot sm" class:on=has_members class:off=!has_members style="margin-right:4px"></span>
                            {format!("{label} ({count})")}
                        }
                    }}
                </button>
            </div>

            <div class="pane" hidden=move || ctx.active_tab.get() != "chat">
                <Show when=move || ctx.chat.get().is_empty()>
                    <div class="empty-state">{icon("chat", false)}<span>{move || lang.get().pick("还没有聊天消息", "No messages yet")}</span></div>
                </Show>
                <For
                    each=move || ctx.chat.get()
                    key=|c| c.id
                    children=|c| view! {
                        <div class="chat-msg">
                            <div class="chat-meta"><b>{c.sender_name}</b><time>{c.time_label}</time></div>
                            <div>{c.text}</div>
                        </div>
                    }
                />
            </div>

            <div class="pane" hidden=move || ctx.active_tab.get() != "playlist">
                <div class="row" style="margin-bottom:8px">
                    <button type="button" class="btn sm primary grow" on:click=move |_| ctx.show_add_media.set(true)>
                        {icon("plus", true)}
                        <span>{move || lang.get().pick("添加影片", "Add Media")}</span>
                    </button>
                </div>
                <ul class="list">
                    <Show when=move || ctx.playlist.get().is_empty()>
                        <li class="hint">{move || lang.get().pick("播放列表为空", "Playlist is empty")}</li>
                    </Show>
                    {move || {
                        let groups = group_playlist_items(ctx.playlist.get());
                        groups.into_iter().map(|entry| match entry {
                            PlaylistEntry::Single(it) => {
                                let item_id = it.id;
                                let media_id = it.media.id;
                                let title = it.media.title.clone();
                                let dur = it.media.duration_secs;
                                let is_cur = move || ctx.current_media.get().is_some_and(|m| m.id == media_id);
                                view! {
                                    <li class="click" class:active=is_cur on:click=move |_| {
                                        ctx.send_ws(&WsClientMsg::SetMedia {
                                            playlist_item_id: Some(item_id),
                                            media: None,
                                        });
                                    }>
                                        {move || if is_cur() { icon("play", true).into_any() } else { icon("video", true).into_any() }}
                                        <span class="grow" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                                            {title.clone()}
                                            {dur.map(|d| view! { <small class="hint">{format!(" {}", format_time(d))}</small> })}
                                        </span>
                                        <button type="button" class="btn icon-btn ghost danger"
                                                title=move || lang.get().pick("删除", "Delete")
                                                on:click=move |ev| {
                                                    ev.stop_propagation();
                                                    let rid = ctx.room_id.get_untracked();
                                                    let iid = item_id.to_string();
                                                    spawn_local(async move {
                                                        match api::remove_playlist_item(&rid, &iid).await {
                                                            Ok(()) => ctx.playlist.update(|p| p.retain(|x| x.id != item_id)),
                                                            Err(e) => ctx.toast.run((e, true)),
                                                        }
                                                    });
                                                }>
                                            {icon("close", true)}
                                        </button>
                                    </li>
                                }.into_any()
                            }
                            PlaylistEntry::Group { key, label, items } => {
                                let count = items.len();
                                let group_key_click = key.clone();
                                let group_key_open = key.clone();
                                let media_ids: Vec<Uuid> = items.iter().map(|i| i.media.id).collect();
                                let has_active = move || {
                                    ctx.current_media
                                        .get()
                                        .is_some_and(|m| media_ids.contains(&m.id))
                                };
                                let has_active_badge = has_active.clone();
                                let is_open = move || expanded_groups.get().contains(&group_key_open);
                                let is_open_list = is_open.clone();
                                let children = items.into_iter().map(|it| {
                                    let item_id = it.id;
                                    let media_id = it.media.id;
                                    let title = it.media.title.clone();
                                    let dur = it.media.duration_secs;
                                    let is_cur = move || ctx.current_media.get().is_some_and(|m| m.id == media_id);
                                    view! {
                                        <li class="click playlist-subitem" class:active=is_cur on:click=move |_| {
                                            ctx.send_ws(&WsClientMsg::SetMedia {
                                                playlist_item_id: Some(item_id),
                                                media: None,
                                            });
                                        }>
                                            {move || if is_cur() { icon("play", true).into_any() } else { icon("video", true).into_any() }}
                                            <span class="grow" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                                                {title.clone()}
                                                {dur.map(|d| view! { <small class="hint">{format!(" {}", format_time(d))}</small> })}
                                            </span>
                                            <button type="button" class="btn icon-btn ghost danger"
                                                    title=move || lang.get().pick("删除", "Delete")
                                                    on:click=move |ev| {
                                                        ev.stop_propagation();
                                                        let rid = ctx.room_id.get_untracked();
                                                        let iid = item_id.to_string();
                                                        spawn_local(async move {
                                                            match api::remove_playlist_item(&rid, &iid).await {
                                                                Ok(()) => ctx.playlist.update(|p| p.retain(|x| x.id != item_id)),
                                                                Err(e) => ctx.toast.run((e, true)),
                                                            }
                                                        });
                                                    }>
                                                {icon("close", true)}
                                            </button>
                                        </li>
                                    }
                                }).collect_view();
                                view! {
                                    <li class="playlist-group">
                                        <div class="playlist-group-head click"
                                             class:active=has_active
                                             on:click=move |_| {
                                                 expanded_groups.update(|set| {
                                                     if !set.remove(&group_key_click) {
                                                         set.insert(group_key_click.clone());
                                                     }
                                                 });
                                             }>
                                            <span class="playlist-chevron">{move || if is_open() { "▾" } else { "▸" }}</span>
                                            {icon("folder", true)}
                                            <span class="grow" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">{label}</span>
                                            <span class="badge" class:ok=has_active_badge>{count}</span>
                                        </div>
                                        <ul class="list playlist-group-items" hidden=move || !is_open_list()>
                                            {children}
                                        </ul>
                                    </li>
                                }.into_any()
                            }
                        }).collect_view()
                    }}
                </ul>
            </div>

            <div class="pane" hidden=move || ctx.active_tab.get() != "members">
                <ul class="list">
                    <For
                        each=move || ctx.members.get()
                        key=|m| m.session_id
                        children=move |m| {
                            let sid = m.session_id;
                            let uname = m.username.clone();
                            let initial = uname.chars().next().map(|c| c.to_ascii_uppercase().to_string()).unwrap_or_else(|| "?".to_string());
                            let is_me = move || ctx.my_session_id.get() == Some(sid);
                            view! {
                                <li>
                                    <span class="avatar-wrap">
                                        <span class="avatar">{initial}</span>
                                        <span class="avatar-status" title=move || lang.get().pick("在线", "Online")></span>
                                    </span>
                                    <span class="grow">
                                        {m.is_host.then(|| view! { <span class="crown">{icon("crown", true)}</span> })}
                                        {format!(" {uname}")}
                                        {move || is_me().then(|| view! { <small class="hint">{lang.get().pick("（我）", " (You)")}</small> })}
                                    </span>
                                    <span class="badge ok">
                                        <span class="dot sm on"></span>
                                        <span>{move || lang.get().pick("在线", "Online")}</span>
                                    </span>
                                    <Show when=move || ctx.is_host() && !is_me()>
                                        <button type="button" class="btn sm ghost" on:click=move |_| {
                                            ctx.send_ws(&WsClientMsg::TransferHost { target_session_id: sid });
                                        }>
                                            {move || lang.get().pick("设为房主", "Make Host")}
                                        </button>
                                    </Show>
                                </li>
                            }
                        }
                    />
                </ul>
            </div>

            <form class="row" style="margin-top:10px" on:submit=submit_chat>
                <input class="grow" autocomplete="off"
                       placeholder=move || lang.get().pick("发一条聊天消息…", "Send a chat message…")
                       prop:value=move || chat_input.get()
                       on:input=move |ev| chat_input.set(event_target_value(&ev)) />
                <button class="btn sm primary" type="submit">{icon("send", true)}</button>
            </form>
        </aside>
    }
}

#[component]
pub fn AddMediaModal(ctx: RoomCtx) -> impl IntoView {
    let lang = use_lang();
    let mode = RwSignal::new("url");
    let title = RwSignal::new(String::new());
    let target = RwSignal::new(String::new());
    let kind = RwSignal::new("direct".to_string());
    let err = RwSignal::new(String::new());

    let providers = RwSignal::new(Vec::<ProviderConfig>::new());
    let sel_provider = RwSignal::new(None::<Uuid>);
    let cur_path = RwSignal::new("/".to_string());
    let entries = RwSignal::new(Vec::<ProviderEntry>::new());

    spawn_local(async move {
        if let Ok(list) = api::list_providers().await {
            if let Some(first) = list.iter().find(|p| matches!(p.kind, ProviderKind::Local | ProviderKind::Alist)) {
                sel_provider.set(Some(first.id));
            }
            providers.set(list);
        }
    });

    let load_dir = move |pid: Uuid, path: String| {
        cur_path.set(path.clone());
        spawn_local(async move {
            match api::browse_media(pid, &path).await {
                Ok(resp) => entries.set(resp.entries),
                Err(e) => err.set(e),
            }
        });
    };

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
                match api::add_playlist_item(&rid, &req).await {
                    Ok(item) => {
                        let is_first = ctx.current_media.get_untracked().is_none() && added == 0;
                        ctx.playlist.update(|p| p.push(item.clone()));
                        if is_first {
                            ctx.send_ws(&WsClientMsg::SetMedia {
                                playlist_item_id: Some(item.id),
                                media: None,
                            });
                        }
                        added += 1;
                    }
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
            match api::add_playlist_item(&rid, &req).await {
                Ok(item) => {
                    let is_first = ctx.current_media.get_untracked().is_none();
                    ctx.playlist.update(|p| p.push(item.clone()));
                    if is_first {
                        ctx.send_ws(&WsClientMsg::SetMedia {
                            playlist_item_id: Some(item.id),
                            media: None,
                        });
                    }
                    ctx.show_add_media.set(false);
                }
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
                        match api::add_playlist_item(&rid, &req).await {
                            Ok(item) => {
                                let is_first = ctx.current_media.get_untracked().is_none() && added == 0;
                                ctx.playlist.update(|p| p.push(item.clone()));
                                if is_first {
                                    ctx.send_ws(&WsClientMsg::SetMedia {
                                        playlist_item_id: Some(item.id),
                                        media: None,
                                    });
                                }
                                added += 1;
                            }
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
        <div class="overlay">
            <div class="card modal" style="max-width:620px;width:92vw">
                <div class="modal-head">
                    <h3>{move || lang.get().pick("添加影片到播放列表", "Add Media to Playlist")}</h3>
                    <button class="btn icon-btn ghost" type="button" on:click=move |_| ctx.show_add_media.set(false)>{icon("close", true)}</button>
                </div>
                <div class="tabs" style="margin-bottom:12px">
                    <button type="button" class:active=move || mode.get() == "rcmd" on:click=move |_| mode.set("rcmd")>
                        {move || lang.get().pick("B站推荐", "Recommended")}
                    </button>
                    <button type="button" class:active=move || mode.get() == "history" on:click=move |_| mode.set("history")>
                        {move || lang.get().pick("观看历史", "History")}
                    </button>
                    <button type="button" class:active=move || mode.get() == "url" on:click=move |_| mode.set("url")>
                        {move || lang.get().pick("直链 / B站", "URL / Bilibili")}
                    </button>
                    <button type="button" class:active=move || mode.get() == "browse" on:click=move |_| {
                        mode.set("browse");
                        if let Some(pid) = sel_provider.get() {
                            load_dir(pid, cur_path.get_untracked());
                        }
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
                    <div class="row" style="margin-bottom:8px;gap:8px">
                        <select class="grow" on:change=move |ev| {
                            if let Ok(id) = Uuid::parse_str(&event_target_value(&ev)) {
                                sel_provider.set(Some(id));
                                load_dir(id, "/".to_string());
                            }
                        }>
                            <For
                                each=move || providers.get()
                                key=|p| p.id
                                children=|p| view! { <option value=p.id.to_string()>{format!("{} ({})", p.name, p.kind.as_str())}</option> }
                            />
                        </select>
                        <button class="btn sm ghost" type="button" on:click=move |_| {
                            if let Some(pid) = sel_provider.get() {
                                let p = cur_path.get_untracked();
                                let parent = p.rsplit_once('/').map(|(a, _)| if a.is_empty() { "/" } else { a }).unwrap_or("/").to_string();
                                load_dir(pid, parent);
                            }
                        }>{icon("back", true)}</button>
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
            </div>
        </div>
    }
}

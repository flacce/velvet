use std::collections::{BTreeMap, BTreeSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;
use velvet_common::dto::AddPlaylistItemRequest;
use velvet_common::models::{PlaylistItem, ProviderKind};
use velvet_common::ws::WsClientMsg;

use crate::api;
use crate::i18n::use_lang;
use crate::icons::icon;
use crate::storage::format_time;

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
        ProviderKind::Alist | ProviderKind::Local => {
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

fn render_playlist_row(
    ctx: RoomCtx,
    lang: RwSignal<crate::i18n::Lang>,
    it: PlaylistItem,
    is_subitem: bool,
) -> impl IntoView {
    let item_id = it.id;
    let media_id = it.media.id;
    let title = it.media.title.clone();
    let dur = it.media.duration_secs;
    let is_cur = move || ctx.current_media.get().is_some_and(|m| m.id == media_id);
    let cls = if is_subitem { "click playlist-subitem" } else { "click" };
    view! {
        <li class=cls class:active=is_cur on:click=move |_| {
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
}

pub(super) async fn append_playlist_item(
    ctx: RoomCtx,
    rid: &str,
    req: &AddPlaylistItemRequest,
    auto_play_if_idle: bool,
) -> Result<(), String> {
    let item = api::add_playlist_item(rid, req).await?;
    ctx.playlist.update(|p| p.push(item.clone()));
    if auto_play_if_idle {
        ctx.send_ws(&WsClientMsg::SetMedia {
            playlist_item_id: Some(item.id),
            media: None,
        });
    }
    Ok(())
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
                                render_playlist_row(ctx, lang, it, false).into_any()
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
                                let children = items
                                    .into_iter()
                                    .map(|it| render_playlist_row(ctx, lang, it, true))
                                    .collect_view();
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


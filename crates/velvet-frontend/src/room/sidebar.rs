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
    select_mode: RwSignal<bool>,
    selected_ids: RwSignal<BTreeSet<Uuid>>,
) -> impl IntoView {
    let item_id = it.id;
    let media_id = it.media.id;
    let title = it.media.title.clone();
    let dur = it.media.duration_secs;
    let is_cur = move || ctx.current_media.with(|m| m.as_ref().is_some_and(|x| x.id == media_id));
    let is_selected = move || selected_ids.with(|s| s.contains(&item_id));
    let toggle_select = move || {
        selected_ids.update(|set| {
            if !set.remove(&item_id) {
                set.insert(item_id);
            }
        });
    };
    let cls = if is_subitem { "click playlist-subitem" } else { "click" };
    view! {
        <li class=cls
            class:active=move || !select_mode.get() && is_cur()
            class:selected=move || select_mode.get() && is_selected()
            on:click=move |_| {
                if select_mode.get_untracked() {
                    toggle_select();
                    return;
                }
                ctx.send_ws(&WsClientMsg::SetMedia {
                    playlist_item_id: Some(item_id),
                    media: None,
                });
            }>
            <Show
                when=move || select_mode.get()
                fallback=move || {
                    if is_cur() { icon("play", true).into_any() } else { icon("video", true).into_any() }
                }
            >
                <input type="checkbox" class="pl-check"
                       prop:checked=is_selected
                       aria-label=move || lang.get().pick("选择此条目", "Select item")
                       on:click=move |ev| ev.stop_propagation()
                       on:change=move |_| toggle_select() />
            </Show>
            <span class="grow" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                {title.clone()}
                {dur.map(|d| view! { <small class="hint">{format!(" {}", format_time(d))}</small> })}
            </span>
            <Show when=move || !select_mode.get()>
                <button type="button" class="btn icon-btn ghost danger"
                        title=move || lang.get().pick("删除", "Delete")
                        on:click=move |ev| {
                            ev.stop_propagation();
                            let rid = ctx.room_id.get_untracked();
                            let iid = item_id.to_string();
                            spawn_local(async move {
                                match api::remove_playlist_item(&rid, &iid).await {
                                    Ok(()) => {
                                        ctx.playlist.update(|p| p.retain(|x| x.id != item_id));
                                        selected_ids.update(|s| { s.remove(&item_id); });
                                    }
                                    Err(e) => ctx.toast.run((e, true)),
                                }
                            });
                        }>
                    {icon("close", true)}
                </button>
            </Show>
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
    let select_mode = RwSignal::new(false);
    let selected_ids = RwSignal::new(BTreeSet::<Uuid>::new());
    let deleting_batch = RwSignal::new(false);

    // Auto-expand the playlist group containing the currently playing media.
    Effect::new(move |_| {
        let group_key = ctx.current_media.with(|cur_opt| {
            let cur = cur_opt.as_ref()?;
            ctx.playlist.with(|list| {
                list.iter()
                    .find(|it| it.media.id == cur.id)
                    .and_then(playlist_group_info)
                    .map(|(k, _)| k)
            })
        });
        if let Some(key) = group_key {
            expanded_groups.update(|set| {
                if !set.contains(&key) {
                    set.insert(key);
                }
            });
        }
    });

    let toggle_select_mode = move |_| {
        let next = !select_mode.get_untracked();
        select_mode.set(next);
        if !next {
            selected_ids.set(BTreeSet::new());
        }
    };

    let all_selected = move || {
        ctx.playlist.with(|list| {
            if list.is_empty() {
                return false;
            }
            selected_ids.with(|sel| list.iter().all(|it| sel.contains(&it.id)))
        })
    };

    let toggle_select_all = move |_| {
        if all_selected() {
            selected_ids.set(BTreeSet::new());
        } else {
            let ids: BTreeSet<Uuid> =
                ctx.playlist.with_untracked(|list| list.iter().map(|it| it.id).collect());
            selected_ids.set(ids);
        }
    };

    let delete_selected = move |_| {
        if deleting_batch.get_untracked() {
            return;
        }
        let targets: Vec<Uuid> = ctx.playlist.with_untracked(|list| {
            let current_ids: BTreeSet<Uuid> = list.iter().map(|it| it.id).collect();
            selected_ids
                .get_untracked()
                .into_iter()
                .filter(|id| current_ids.contains(id))
                .collect()
        });
        if targets.is_empty() {
            return;
        }
        let rid = ctx.room_id.get_untracked();
        deleting_batch.set(true);
        spawn_local(async move {
            match api::batch_remove_playlist_items(&rid, &targets).await {
                Ok(deleted_count) => {
                    let removed_set: BTreeSet<Uuid> = targets.into_iter().collect();
                    ctx.playlist.update(|p| p.retain(|x| !removed_set.contains(&x.id)));
                    selected_ids.set(BTreeSet::new());
                    select_mode.set(false);
                    let msg = format!(
                        "{} {deleted_count} {}",
                        lang.get_untracked().pick("已删除", "Deleted"),
                        lang.get_untracked().pick("项", "items")
                    );
                    ctx.toast.run((msg, false));
                }
                Err(err) => {
                    ctx.toast.run((err, true));
                }
            }
            deleting_batch.set(false);
        });
    };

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
                        let count = ctx.members.with(Vec::len);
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
                <div class="row" style="margin-bottom:8px;gap:6px">
                    <button type="button" class="btn sm primary grow" on:click=move |_| ctx.show_add_media.set(true)>
                        {icon("plus", true)}
                        <span>{move || lang.get().pick("添加影片", "Add Media")}</span>
                    </button>
                    <Show when=move || ctx.current_media.with(Option::is_some) && !select_mode.get()>
                        <button type="button" class="btn sm icon-btn ghost"
                                title=move || lang.get().pick("取消当前播放", "Stop playback")
                                aria-label=move || lang.get().pick("取消当前播放", "Stop playback")
                                on:click=move |_| {
                                    ctx.send_ws(&WsClientMsg::SetMedia {
                                        playlist_item_id: None,
                                        media: None,
                                    });
                                }>
                            {icon("stop", true)}
                        </button>
                    </Show>
                    <button type="button"
                            class=move || if select_mode.get() { "btn sm outline" } else { "btn sm ghost" }
                            prop:disabled=move || ctx.playlist.with(Vec::is_empty) && !select_mode.get()
                            on:click=toggle_select_mode>
                        <span>{move || if select_mode.get() { lang.get().pick("取消", "Cancel") } else { lang.get().pick("管理", "Select") }}</span>
                    </button>
                </div>
                <Show when=move || select_mode.get()>
                    <div class="playlist-batch-bar">
                        <label class="pl-select-all">
                            <input type="checkbox" class="pl-check"
                                   prop:checked=all_selected
                                   on:change=toggle_select_all />
                            <span>{move || if all_selected() { lang.get().pick("取消全选", "Unselect") } else { lang.get().pick("全选", "All") }}</span>
                        </label>
                        <span class="hint grow" style="text-align:center">
                            {move || format!("{} {}", lang.get().pick("已选", "Selected"), selected_ids.get().len())}
                        </span>
                        <button type="button" class="btn sm outline danger"
                                prop:disabled=move || selected_ids.get().is_empty() || deleting_batch.get()
                                on:click=delete_selected>
                            {icon("trash", true)}
                            <span>{move || if deleting_batch.get() {
                                lang.get().pick("删除中…", "Deleting…")
                            } else {
                                lang.get().pick("删除", "Delete")
                            }}</span>
                        </button>
                    </div>
                </Show>
                <ul class="list">
                    <Show when=move || ctx.playlist.with(Vec::is_empty)>
                        <li class="hint">{move || lang.get().pick("播放列表为空", "Playlist is empty")}</li>
                    </Show>
                    {move || {
                        let groups = group_playlist_items(ctx.playlist.get());
                        groups.into_iter().map(|entry| match entry {
                            PlaylistEntry::Single(it) => {
                                render_playlist_row(ctx, lang, it, false, select_mode, selected_ids).into_any()
                            }
                            PlaylistEntry::Group { key, label, items } => {
                                let count = items.len();
                                let group_key_click = key.clone();
                                let group_key_open = key.clone();
                                let media_ids: Vec<Uuid> = items.iter().map(|i| i.media.id).collect();
                                let group_item_ids = StoredValue::new(
                                    items.iter().map(|i| i.id).collect::<Vec<Uuid>>(),
                                );
                                let all_group_selected = move || {
                                    let sel = selected_ids.get();
                                    group_item_ids.with_value(|ids| {
                                        !ids.is_empty() && ids.iter().all(|id| sel.contains(id))
                                    })
                                };
                                let toggle_group_select = move || {
                                    group_item_ids.with_value(|ids| {
                                        selected_ids.update(|sel| {
                                            let all_in = ids.iter().all(|id| sel.contains(id));
                                            if all_in {
                                                for id in ids {
                                                    sel.remove(id);
                                                }
                                            } else {
                                                for id in ids {
                                                    sel.insert(*id);
                                                }
                                            }
                                        });
                                    });
                                };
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
                                    .map(|it| render_playlist_row(ctx, lang, it, true, select_mode, selected_ids))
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
                                            <Show when=move || select_mode.get()>
                                                <input type="checkbox" class="pl-check"
                                                       prop:checked=all_group_selected
                                                       aria-label=move || lang.get().pick("选择此分组", "Select group")
                                                       on:click=move |ev| ev.stop_propagation()
                                                       on:change=move |_| toggle_group_select() />
                                            </Show>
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

            <form class="row" style="margin-top:10px" hidden=move || ctx.active_tab.get() != "chat" on:submit=submit_chat>
                <input class="grow" autocomplete="off"
                       placeholder=move || lang.get().pick("发一条聊天消息…", "Send a chat message…")
                       prop:value=move || chat_input.get()
                       on:input=move |ev| chat_input.set(event_target_value(&ev)) />
                <button class="btn sm primary" type="submit" aria-label=move || lang.get().pick("发送聊天", "Send chat")>{icon("send", true)}</button>
            </form>
        </aside>
    }
}


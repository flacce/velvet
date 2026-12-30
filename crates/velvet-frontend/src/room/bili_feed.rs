use std::collections::BTreeMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;
use velvet_common::dto::AddPlaylistItemRequest;
use velvet_common::models::{MediaKind, ProviderConfig, ProviderKind};

use crate::api::{self, BiliFeedItem};
use crate::i18n::use_lang;
use crate::storage::{format_time, get_str, set_str, BILI_BROWSE_PID_KEY};

#[component]
pub fn BiliFeedPanel(
    is_history: bool,
    providers: RwSignal<Vec<ProviderConfig>>,
    on_add: Callback<AddPlaylistItemRequest>,
    #[prop(optional)] on_history_progress: Option<Callback<(String, f64)>>,
) -> impl IntoView {
    let lang = use_lang();
    let bili_providers = move || {
        providers
            .get()
            .into_iter()
            .filter(|p| p.kind == ProviderKind::Bilibili)
            .collect::<Vec<_>>()
    };

    let browse_pid = RwSignal::new(
        get_str(BILI_BROWSE_PID_KEY).and_then(|s| Uuid::parse_str(&s).ok()),
    );
    let global_play_pid = RwSignal::new(Option::<Uuid>::None);
    spawn_local(async move {
        if let Ok(info) = api::server_info().await {
            global_play_pid.set(info.default_bili_provider_id);
        }
    });

    let items = RwSignal::new(Vec::<BiliFeedItem>::new());
    let loading = RwSignal::new(false);
    let loaded_once = RwSignal::new(false);
    let err = RwSignal::new(String::new());
    let fresh_idx = RwSignal::new(1u32);
    let cursor_max = RwSignal::new(0i64);
    let cursor_view_at = RwSignal::new(0i64);

    let load_feed = move |append: bool| {
        let Some(pid) = browse_pid.get_untracked() else {
            return;
        };
        if loading.get_untracked() {
            return;
        }
        loading.set(true);
        loaded_once.set(true);
        err.set(String::new());
        let idx = fresh_idx.get_untracked();
        let max = if append { cursor_max.get_untracked() } else { 0 };
        let view_at = if append { cursor_view_at.get_untracked() } else { 0 };
        spawn_local(async move {
            if is_history {
                match api::fetch_bili_history(pid, max, view_at, 20).await {
                    Ok(page) => {
                        cursor_max.set(page.cursor_max);
                        cursor_view_at.set(page.cursor_view_at);
                        if append {
                            items.update(|v| v.extend(page.items));
                        } else {
                            items.set(page.items);
                        }
                    }
                    Err(e) => err.set(e),
                }
            } else {
                match api::fetch_bili_rcmd(pid, idx, 20).await {
                    Ok(list) => items.set(list),
                    Err(e) => err.set(e),
                }
            }
            loading.set(false);
        });
    };

    // Ensure valid defaults once provider list arrives
    Effect::new(move |_| {
        let list = bili_providers();
        if list.is_empty() {
            return;
        }
        let mut changed_browse = false;
        if browse_pid
            .get_untracked()
            .is_none_or(|id| !list.iter().any(|p| p.id == id))
        {
            // Prefer the first Bilibili account that has a non-empty cookie.
            let preferred = list
                .iter()
                .find(|p| p.options.get("cookie").is_some_and(|c| !c.trim().is_empty()))
                .unwrap_or(&list[0]);
            let first = preferred.id;
            browse_pid.set(Some(first));
            set_str(BILI_BROWSE_PID_KEY, &first.to_string());
            changed_browse = true;
        }
        if changed_browse || (!loaded_once.get_untracked() && items.get_untracked().is_empty()) {
            load_feed(false);
        }
    });

    view! {
        <div>
            <Show when=move || bili_providers().is_empty()>
                <p class="hint">{move || lang.get().pick("请先在「片源账号」中添加至少一个 Bilibili 账号。", "Please add a Bilibili account first in Provider Accounts.")}</p>
            </Show>
            <Show when=move || !bili_providers().is_empty()>
                <div class="row" style="gap:8px;margin-bottom:10px;flex-wrap:wrap">
                    <label class="grow" style="margin:0">
                        <span style="font-size:11px">{move || lang.get().pick("推荐/历史账号", "Feed Account")}</span>
                        <select prop:value=move || browse_pid.get().map(|id| id.to_string()).unwrap_or_default()
                                on:change=move |ev| {
                                    if let Ok(id) = Uuid::parse_str(&event_target_value(&ev)) {
                                        browse_pid.set(Some(id));
                                        set_str(BILI_BROWSE_PID_KEY, &id.to_string());
                                        cursor_max.set(0);
                                        cursor_view_at.set(0);
                                        load_feed(false);
                                    }
                                }>
                            <For each=bili_providers key=|p| p.id children=|p| view! {
                                <option value=p.id.to_string()>{p.name}</option>
                            } />
                        </select>
                    </label>
                    <span class="badge ok" style="align-self:flex-end;margin-bottom:6px">
                        {move || {
                            let label = global_play_pid
                                .get()
                                .and_then(|id| bili_providers().into_iter().find(|p| p.id == id))
                                .map(|p| p.name)
                                .unwrap_or_else(|| lang.get().pick("自动选择", "Auto").to_string());
                            format!("{}: {label}", lang.get().pick("全局播放", "Playback"))
                        }}
                    </span>
                    <button class="btn sm outline" type="button" style="align-self:flex-end" on:click=move |_| {
                        if !is_history {
                            fresh_idx.update(|i| *i = i.saturating_add(1));
                        }
                        load_feed(false);
                    }>
                        {move || if is_history { lang.get().pick("刷新", "Refresh") } else { lang.get().pick("换一批", "Next Batch") }}
                    </button>
                </div>
                <Show when=move || !err.get().is_empty()>
                    <p class="error">{move || err.get()}</p>
                </Show>
                <ul class="list" style="max-height:300px;overflow:auto">
                    <Show when=move || loading.get() && items.get().is_empty()>
                        <li class="hint">{move || lang.get().pick("加载中…", "Loading…")}</li>
                    </Show>
                    <Show when=move || !loading.get() && loaded_once.get() && err.get().is_empty() && items.get().is_empty()>
                        <li class="hint">{move || if is_history { lang.get().pick("暂无观看历史", "No watch history") } else { lang.get().pick("暂无推荐内容，请检查 Cookie 是否有效", "No recommendations found") }}</li>
                    </Show>
                    <For
                        each=move || items.get()
                        key=|it| it.bvid.clone()
                        children=move |it| {
                            let req_item = it.clone();
                            let cover_url = it.cover.clone().filter(|s| !s.is_empty());
                            let cover_failed = RwSignal::new(false);
                            let title_text = it.title.clone();
                            let dur_txt = it.duration_secs.map(format_time).unwrap_or_default();
                            let prog_txt = it.progress_secs.map(|p| format!(" · 已看 {}", format_time(p))).unwrap_or_default();
                            let owner = it.owner_name.clone().unwrap_or_default();
                            view! {
                                <li class="click feed-item" on:click=move |_| {
                                    if is_history
                                        && let Some(cb) = on_history_progress
                                        && let Some(pos) = req_item.progress_secs
                                        && pos > 10.0
                                    {
                                        cb.run((req_item.bvid.clone(), pos));
                                    }
                                    on_add.run(AddPlaylistItemRequest {
                                        title: req_item.title.clone(),
                                        kind: MediaKind::Video,
                                        provider_id: global_play_pid.get_untracked().or_else(|| browse_pid.get_untracked()),
                                        provider_kind: ProviderKind::Bilibili,
                                        source: req_item.bvid.clone(),
                                        duration_secs: req_item.duration_secs,
                                        thumbnail: req_item.cover.clone(),
                                        headers: BTreeMap::new(),
                                        subtitles: Vec::new(),
                                    });
                                }>
                                    {match cover_url {
                                        Some(src) => view! {
                                            <Show
                                                when=move || !cover_failed.get()
                                                fallback=move || view! { <span class="feed-thumb feed-thumb-ph">"B"</span> }
                                            >
                                                <img class="feed-thumb" src=src.clone() alt="" loading="lazy"
                                                     referrerpolicy="no-referrer"
                                                     on:error=move |_| cover_failed.set(true) />
                                            </Show>
                                        }.into_any(),
                                        None => view! {
                                            <span class="feed-thumb feed-thumb-ph">"B"</span>
                                        }.into_any(),
                                    }}
                                    <span class="grow" style="overflow:hidden">
                                        <div style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap">{title_text}</div>
                                        <small class="hint">{format!("{owner} · {dur_txt}{prog_txt}")}</small>
                                    </span>
                                </li>
                            }
                        }
                    />
                </ul>
                <Show when=move || is_history && (cursor_max.get() > 0)>
                    <div style="text-align:center;margin-top:8px">
                        <button class="btn sm ghost" type="button" on:click=move |_| load_feed(true)>
                            {move || lang.get().pick("加载更多", "Load More")}
                        </button>
                    </div>
                </Show>
            </Show>
        </div>
    }
}

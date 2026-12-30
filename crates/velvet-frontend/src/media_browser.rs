use std::collections::BTreeMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use uuid::Uuid;
use velvet_common::dto::AddPlaylistItemRequest;
use velvet_common::models::{MediaKind, ProviderConfig, ProviderEntry, ProviderKind};

use crate::api;
use crate::i18n::use_lang;
use crate::icons::icon;
use crate::room::BiliFeedPanel;

/// Reusable directory browser for AList / OpenList and Local providers.
#[component]
pub fn ProviderDirBrowser(
    providers: RwSignal<Vec<ProviderConfig>>,
    providers_loaded: RwSignal<bool>,
    #[prop(optional)] kind_filter: Option<ProviderKind>,
    on_add_file: Callback<AddPlaylistItemRequest>,
    #[prop(optional)] on_add_batch: Option<Callback<(Uuid, ProviderKind, Vec<ProviderEntry>)>>,
    #[prop(default = true)] show_add_actions: bool,
) -> impl IntoView {
    let lang = use_lang();
    let sel_provider = RwSignal::new(None::<Uuid>);
    let cur_path = RwSignal::new("/".to_string());
    let entries = RwSignal::new(Vec::<ProviderEntry>::new());
    let loading_dir = RwSignal::new(false);
    let err = RwSignal::new(String::new());
    let browse_gen = RwSignal::new(0u64);
    let loaded_pid = RwSignal::new(None::<Uuid>);
    let loaded_path = RwSignal::new(String::new());

    let filtered_providers = move || {
        providers
            .get()
            .into_iter()
            .filter(|p| match kind_filter {
                Some(k) => p.kind == k,
                None => matches!(p.kind, ProviderKind::Alist | ProviderKind::Local),
            })
            .collect::<Vec<_>>()
    };

    let selected_cfg = move || {
        let pid = sel_provider.get()?;
        filtered_providers().into_iter().find(|p| p.id == pid)
    };

    let load_dir = move |pid: Uuid, path: String| {
        let req_gen = browse_gen.get_untracked().wrapping_add(1);
        browse_gen.set(req_gen);
        cur_path.set(path.clone());
        loaded_pid.set(Some(pid));
        loaded_path.set(path.clone());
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

    // Keep selected provider valid and auto-load its root path once available.
    Effect::new(move |_| {
        let list = filtered_providers();
        if list.is_empty() {
            sel_provider.set(None);
            return;
        }
        let cur_sel = sel_provider.get_untracked();
        let valid_pid = match cur_sel {
            Some(id) if list.iter().any(|p| p.id == id) => id,
            _ => {
                let first = list[0].id;
                sel_provider.set(Some(first));
                first
            }
        };
        if loaded_pid.get_untracked() != Some(valid_pid) {
            load_dir(valid_pid, "/".to_string());
        }
    });

    let add_folder_by_path = move |pid: Uuid, pk: ProviderKind, folder_path: String| {
        let Some(cb) = on_add_batch else {
            return;
        };
        loading_dir.set(true);
        err.set(String::new());
        spawn_local(async move {
            match api::browse_media(pid, &folder_path).await {
                Ok(resp) => cb.run((pid, pk, resp.entries)),
                Err(e) => err.set(e),
            }
            loading_dir.set(false);
        });
    };

    view! {
        <Show
            when=move || !filtered_providers().is_empty()
            fallback=move || view! {
                <p class="hint">
                    {move || if !providers_loaded.get() {
                        lang.get().pick("加载片源中…", "Loading providers…")
                    } else {
                        match kind_filter {
                            Some(ProviderKind::Alist) => lang.get().pick(
                                "暂无 AList / OpenList 片源，请先在「片源账号」中添加并登录。",
                                "No AList / OpenList providers configured. Add one in Provider Accounts.",
                            ),
                            Some(ProviderKind::Local) => lang.get().pick(
                                "暂无本地目录片源，请先在「片源账号」中添加。",
                                "No Local directory providers configured. Add one in Provider Accounts.",
                            ),
                            _ => lang.get().pick(
                                "暂无可浏览的片源，请先在「片源账号」中添加 AList / OpenList 或本地目录。",
                                "No browsable providers configured. Add one in Provider Accounts.",
                            ),
                        }
                    }}
                </p>
            }
        >
            <div class="row" style="margin-bottom:8px;gap:8px;flex-wrap:nowrap">
                <select class="grow"
                        prop:value=move || sel_provider.get().map(|id| id.to_string()).unwrap_or_default()
                        on:change=move |ev| {
                            if let Ok(id) = Uuid::parse_str(&event_target_value(&ev)) {
                                sel_provider.set(Some(id));
                                load_dir(id, "/".to_string());
                            }
                        }>
                    <For
                        each=filtered_providers
                        key=|p| p.id
                        children=|p| view! {
                            <option value=p.id.to_string()>{format!("{} ({})", p.name, p.kind.as_str())}</option>
                        }
                    />
                </select>
                <button class="btn sm ghost" type="button"
                        title=move || lang.get().pick("返回上级", "Parent folder")
                        on:click=move |_| {
                            if let Some(pid) = sel_provider.get_untracked() {
                                let p = cur_path.get_untracked();
                                let parent = p
                                    .rsplit_once('/')
                                    .map(|(a, _)| if a.is_empty() { "/" } else { a })
                                    .unwrap_or("/")
                                    .to_string();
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
                <Show when=move || show_add_actions && on_add_batch.is_some()>
                    <button class="btn sm primary" type="button"
                            disabled=move || loading_dir.get() || entries.get().iter().all(|e| e.is_dir)
                            on:click=move |_| {
                                if let (Some(cb), Some(cfg)) = (on_add_batch, selected_cfg()) {
                                    cb.run((cfg.id, cfg.kind, entries.get_untracked()));
                                }
                            }>
                        {icon("plus", true)}
                        <span>{move || {
                            let cnt = entries.get().iter().filter(|e| !e.is_dir).count();
                            format!("{} ({cnt})", lang.get().pick("加入全部", "Add All"))
                        }}</span>
                    </button>
                </Show>
            </div>

            <div class="row" style="gap:6px;margin-bottom:8px;align-items:center;flex-wrap:wrap">
                {move || selected_cfg().map(|cfg| {
                    let is_alist = cfg.kind == ProviderKind::Alist;
                    let has_auth = cfg.options.get("token").is_some_and(|s| !s.trim().is_empty())
                        || (cfg.options.get("username").is_some_and(|s| !s.trim().is_empty())
                            && cfg.options.get("password").is_some_and(|s| !s.is_empty()));
                    let root = cfg
                        .options
                        .get("root_path")
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "/".to_string());
                    view! {
                        <>
                            {is_alist.then(|| view! {
                                <span class=if has_auth { "badge ok" } else { "badge" }>
                                    {if has_auth {
                                        lang.get().pick("已登录", "Authed")
                                    } else {
                                        lang.get().pick("游客", "Guest")
                                    }}
                                </span>
                            })}
                            <span class="badge eng" style="font-family:var(--font-mono)">
                                {format!("{} {root}", lang.get().pick("根路径:", "Root:"))}
                            </span>
                        </>
                    }
                })}
                <span class="hint grow" style="margin:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;font-family:var(--font-mono)">
                    {move || format!("{} {}", lang.get().pick("当前路径:", "Path:"), cur_path.get())}
                </span>
            </div>

            <Show when=move || !err.get().is_empty()>
                <p class="error">{move || err.get()}</p>
            </Show>

            <ul class="list" style="max-height:320px;overflow:auto">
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
                        let fp_for_btn = folder_path.clone();
                        let can_add_folder = is_dir && show_add_actions && on_add_batch.is_some();
                        view! {
                            <li class="click" on:click=move |_| {
                                let Some(cfg) = selected_cfg() else { return; };
                                if entry.is_dir {
                                    load_dir(cfg.id, entry.path.clone());
                                } else {
                                    on_add_file.run(AddPlaylistItemRequest {
                                        title: entry.name.clone(),
                                        kind: entry.media_kind.unwrap_or(MediaKind::Video),
                                        provider_id: Some(cfg.id),
                                        provider_kind: cfg.kind,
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
                                <span class="hint" style="font-size:11px;font-family:var(--font-mono);max-width:160px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                                    {if is_dir { folder_path } else { String::new() }}
                                </span>
                                {can_add_folder.then(|| view! {
                                    <button class="btn sm outline" type="button"
                                            disabled=move || loading_dir.get()
                                            on:click=move |ev| {
                                                ev.stop_propagation();
                                                if let Some(cfg) = selected_cfg() {
                                                    add_folder_by_path(cfg.id, cfg.kind, fp_for_btn.clone());
                                                }
                                            }>
                                        {icon("plus", true)}
                                        <span>{move || lang.get().pick("加入", "Add")}</span>
                                    </button>
                                })}
                            </li>
                        }
                    }
                />
            </ul>
        </Show>
    }
}

/// Top-level media source browser modal («片源管理»):
/// select AList / OpenList to see its logged-in paths & files,
/// select Bilibili to pick an account and browse recommendations / watch history,
/// or select Local directory to browse local files.
#[component]
pub fn MediaBrowserModal(
    on_close: Callback<()>,
    toast: Callback<(String, bool)>,
    #[prop(optional)] on_open_accounts: Option<Callback<()>>,
    #[prop(optional)] on_add_media: Option<Callback<AddPlaylistItemRequest>>,
) -> impl IntoView {
    let lang = use_lang();
    let tab = RwSignal::new("alist");
    let bili_mode = RwSignal::new("rcmd");
    let providers = RwSignal::new(Vec::<ProviderConfig>::new());
    let providers_loaded = RwSignal::new(false);

    spawn_local(async move {
        match api::list_providers().await {
            Ok(list) => {
                let has_alist = list.iter().any(|p| p.kind == ProviderKind::Alist);
                let has_bili = list.iter().any(|p| p.kind == ProviderKind::Bilibili);
                if !has_alist && has_bili {
                    tab.set("bilibili");
                }
                providers.set(list);
            }
            Err(e) => toast.run((e, true)),
        }
        providers_loaded.set(true);
    });

    let handle_add = Callback::new(move |req: AddPlaylistItemRequest| {
        if let Some(cb) = on_add_media {
            cb.run(req);
        } else {
            toast.run((
                lang.get()
                    .pick("请先进入放映厅后再添加到播放列表", "Enter a room first to add to its playlist")
                    .to_string(),
                false,
            ));
        }
    });

    view! {
        <div class="overlay" on:click=move |ev| {
            if ev.target().is_some_and(|t| t == ev.current_target().unwrap()) {
                on_close.run(());
            }
        }>
            <div class="card modal wide" style="max-width:680px;width:94vw">
                <div class="modal-head">
                    <h3>{move || lang.get().pick("片源管理与浏览", "Media Sources & Browser")}</h3>
                    <div class="row" style="gap:6px">
                        {on_open_accounts.map(|cb| view! {
                            <button class="btn sm outline" type="button" on:click=move |_| cb.run(())>
                                {icon("user", true)}
                                <span>{move || lang.get().pick("片源账号", "Accounts")}</span>
                            </button>
                        })}
                        <button class="btn icon-btn ghost" type="button" on:click=move |_| on_close.run(())>{icon("close", true)}</button>
                    </div>
                </div>

                <div class="tabs tabs-3" style="margin-bottom:12px">
                    <button type="button" class:active=move || tab.get() == "alist" on:click=move |_| tab.set("alist")>
                        "AList / OpenList"
                    </button>
                    <button type="button" class:active=move || tab.get() == "bilibili" on:click=move |_| tab.set("bilibili")>
                        {move || lang.get().pick("B站推荐 / 历史", "Bilibili Feed")}
                    </button>
                    <button type="button" class:active=move || tab.get() == "local" on:click=move |_| tab.set("local")>
                        {move || lang.get().pick("本地目录", "Local Files")}
                    </button>
                </div>

                <Show when=move || tab.get() == "alist">
                    <ProviderDirBrowser
                        providers=providers
                        providers_loaded=providers_loaded
                        kind_filter=ProviderKind::Alist
                        on_add_file=handle_add
                        show_add_actions=false
                    />
                </Show>

                <Show when=move || tab.get() == "bilibili">
                    <div class="auth-tabs" style="margin-top:0;margin-bottom:10px">
                        <button type="button" class="auth-tab" class:active=move || bili_mode.get() == "rcmd"
                                on:click=move |_| bili_mode.set("rcmd")>
                            {move || lang.get().pick("推荐视频", "Recommended")}
                        </button>
                        <button type="button" class="auth-tab" class:active=move || bili_mode.get() == "history"
                                on:click=move |_| bili_mode.set("history")>
                            {move || lang.get().pick("观看历史", "History")}
                        </button>
                    </div>
                    <Show when=move || bili_mode.get() == "rcmd">
                        <BiliFeedPanel is_history=false providers=providers on_add=handle_add />
                    </Show>
                    <Show when=move || bili_mode.get() == "history">
                        <BiliFeedPanel is_history=true providers=providers on_add=handle_add />
                    </Show>
                </Show>

                <Show when=move || tab.get() == "local">
                    <ProviderDirBrowser
                        providers=providers
                        providers_loaded=providers_loaded
                        kind_filter=ProviderKind::Local
                        on_add_file=handle_add
                        show_add_actions=false
                    />
                </Show>
            </div>
        </div>
    }
}

use std::collections::BTreeMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use velvet_common::dto::{AdminCreateUserRequest, AdminUpdateUserRequest, CreateProviderRequest, OnlineSessionInfo};
use velvet_common::models::{ProviderConfig, ProviderKind, PublicUser, UserRole};

use crate::api;
use crate::i18n::use_lang;
use crate::icons::icon;

#[component]
pub fn ChangePasswordModal(
    on_close: Callback<()>,
    toast: Callback<(String, bool)>,
) -> impl IntoView {
    let lang = use_lang();
    let old_pwd = RwSignal::new(String::new());
    let new_pwd = RwSignal::new(String::new());
    let err = RwSignal::new(String::new());

    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let o = old_pwd.get();
        let n = new_pwd.get();
        err.set(String::new());
        spawn_local(async move {
            match api::change_password(o, n).await {
                Ok(()) => {
                    toast.run((lang.get().pick("密码修改成功", "Password updated").to_string(), false));
                    on_close.run(());
                }
                Err(e) => err.set(e),
            }
        });
    };

    view! {
        <div class="overlay" on:click=move |ev| {
            if ev.target().is_some_and(|t| t == ev.current_target().unwrap()) {
                on_close.run(());
            }
        }>
            <form class="card modal" on:submit=submit>
                <div class="modal-head">
                    <h3>{move || lang.get().pick("修改密码", "Change Password")}</h3>
                    <button class="btn icon-btn ghost" type="button" on:click=move |_| on_close.run(())>{icon("close", true)}</button>
                </div>
                <label>
                    <span>{move || lang.get().pick("原密码", "Current Password")}</span>
                    <input type="password" required prop:value=move || old_pwd.get() on:input=move |ev| old_pwd.set(event_target_value(&ev)) />
                </label>
                <label>
                    <span>{move || lang.get().pick("新密码（至少 4 位）", "New Password (min 4 chars)")}</span>
                    <input type="password" required prop:value=move || new_pwd.get() on:input=move |ev| new_pwd.set(event_target_value(&ev)) />
                </label>
                <p class="error">{move || err.get()}</p>
                <div class="row between" style="margin-top:14px">
                    <button class="btn ghost" type="button" on:click=move |_| on_close.run(())>{move || lang.get().pick("取消", "Cancel")}</button>
                    <button class="btn primary" type="submit">{move || lang.get().pick("保存", "Save")}</button>
                </div>
            </form>
        </div>
    }
}

/// Parses either a single `SESSDATA=...` cookie string or a PiliPlus multi-account JSON map
/// into `(suggested_name, cookie_string)` pairs.
fn parse_bili_cookie_or_piliplus(raw: &str) -> Vec<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if trimmed.starts_with('{')
        && let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(trimmed)
    {
        let mut out = Vec::new();
        for (uid, entry) in map {
            if let Some(cookies_obj) = entry.get("cookies").and_then(|v| v.as_object()) {
                let pairs: Vec<String> = cookies_obj
                    .iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| format!("{k}={s}")))
                    .collect();
                if !pairs.is_empty() {
                    out.push((format!("B站 - {uid}"), pairs.join("; ")));
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    vec![(String::new(), trimmed.to_string())]
}

#[component]
pub fn BiliAccountsModal(
    is_admin: bool,
    on_close: Callback<()>,
    toast: Callback<(String, bool)>,
) -> impl IntoView {
    let lang = use_lang();
    let list = RwSignal::new(Vec::<ProviderConfig>::new());
    let default_bili_pid = RwSignal::new(Option::<uuid::Uuid>::None);
    let allow_reg = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let cookie = RwSignal::new(String::new());
    let err = RwSignal::new(String::new());

    let refresh = move || {
        spawn_local(async move {
            match api::list_providers().await {
                Ok(v) => list.set(
                    v.into_iter()
                        .filter(|p| p.kind == ProviderKind::Bilibili)
                        .collect(),
                ),
                Err(e) => toast.run((e, true)),
            }
            if is_admin {
                if let Ok(s) = api::admin_get_settings().await {
                    allow_reg.set(s.allow_registration);
                    default_bili_pid.set(s.default_bili_provider_id);
                }
            } else if let Ok(info) = api::server_info().await {
                default_bili_pid.set(info.default_bili_provider_id);
            }
        });
    };
    refresh();

    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        err.set(String::new());
        let entries = parse_bili_cookie_or_piliplus(&cookie.get());
        if entries.is_empty() {
            err.set(
                lang.get()
                    .pick("请输入 Cookie 或 PiliPlus JSON", "Enter a Cookie or PiliPlus JSON")
                    .to_string(),
            );
            return;
        }
        let custom_name = name.get().trim().to_string();
        spawn_local(async move {
            let mut ok_count = 0usize;
            for (suggested, c_val) in entries {
                let mut options = BTreeMap::new();
                options.insert("cookie".to_string(), c_val);
                let final_name = if !custom_name.is_empty() && ok_count == 0 && suggested.is_empty() {
                    custom_name.clone()
                } else if !suggested.is_empty() {
                    suggested
                } else {
                    "Bilibili".to_string()
                };
                let req = CreateProviderRequest {
                    name: final_name,
                    kind: ProviderKind::Bilibili,
                    endpoint: "https://api.bilibili.com".to_string(),
                    options,
                    enabled: true,
                };
                if api::create_provider(&req).await.is_ok() {
                    ok_count += 1;
                }
            }
            if ok_count > 0 {
                name.set(String::new());
                cookie.set(String::new());
                toast.run((
                    format!(
                        "{} ({ok_count})",
                        lang.get().pick("已添加 B 站账号", "Bilibili account added")
                    ),
                    false,
                ));
                refresh();
            } else {
                err.set(
                    lang.get()
                        .pick("添加失败，请检查 Cookie 格式", "Failed to add account")
                        .to_string(),
                );
            }
        });
    };

    view! {
        <div class="overlay" on:click=move |ev| {
            if ev.target().is_some_and(|t| t == ev.current_target().unwrap()) {
                on_close.run(());
            }
        }>
            <div class="card modal wide">
                <div class="modal-head">
                    <h3>{move || lang.get().pick("B站账号管理", "Bilibili Accounts")}</h3>
                    <button class="btn icon-btn ghost" type="button" on:click=move |_| on_close.run(())>{icon("close", true)}</button>
                </div>
                <p class="hint" style="margin:0 0 10px">
                    {move || lang.get().pick(
                        "这里仅管理 Bilibili 账号（用于拉取推荐/历史记录与设置全局默认播放账号），与 AList / 本地播放片源分开。",
                        "Manage Bilibili accounts here (feeds/history and global default playback account), separate from AList / Local providers.",
                    )}
                </p>
                <ul class="list" style="margin-bottom:14px">
                    <Show when=move || list.get().is_empty()>
                        <li class="hint">{move || lang.get().pick("暂无 B 站账号，请在下方添加。", "No Bilibili accounts yet.")}</li>
                    </Show>
                    <For
                        each=move || list.get()
                        key=|p| p.id
                        children=move |p| {
                            let p_uuid = p.id;
                            let pid = p.id.to_string();
                            let p_name = p.name.clone();
                            let is_enabled = p.enabled;
                            view! {
                                <li class="prov-item">
                                    <span class="badge eng">"bilibili"</span>
                                    <b class="grow" style="min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">{p_name}</b>
                                    <Show when=move || !is_enabled>
                                        <span class="badge off">{move || lang.get().pick("已禁用", "Disabled")}</span>
                                    </Show>
                                    <Show
                                        when=move || default_bili_pid.get() == Some(p_uuid)
                                        fallback=move || view! {
                                            <Show when=move || is_admin>
                                                <button class="btn sm outline" type="button" on:click=move |_| {
                                                    let cur_reg = allow_reg.get_untracked();
                                                    spawn_local(async move {
                                                        match api::admin_update_settings(cur_reg, Some(p_uuid), false).await {
                                                            Ok(res) => {
                                                                default_bili_pid.set(res.default_bili_provider_id);
                                                                toast.run((
                                                                    lang.get().pick("已设为全局默认播放账号（所有设备生效）", "Set as global playback account").to_string(),
                                                                    false,
                                                                ));
                                                            }
                                                            Err(e) => toast.run((e, true)),
                                                        }
                                                    });
                                                }>
                                                    {move || lang.get().pick("设为默认播放", "Set Default")}
                                                </button>
                                            </Show>
                                        }
                                    >
                                        <span class="badge ok">{move || lang.get().pick("全局默认播放", "Global Default")}</span>
                                    </Show>
                                    <button class="btn icon-btn ghost danger" type="button"
                                            title=move || lang.get().pick("删除", "Delete")
                                            on:click=move |_| {
                                        let id = pid.clone();
                                        spawn_local(async move {
                                            match api::delete_provider(&id).await {
                                                Ok(()) => {
                                                    toast.run((lang.get().pick("账号已删除", "Account deleted").to_string(), false));
                                                    refresh();
                                                }
                                                Err(e) => toast.run((e, true)),
                                            }
                                        });
                                    }>{icon("trash", true)}</button>
                                </li>
                            }
                        }
                    />
                </ul>
                <form on:submit=submit style="border-top:1px solid var(--line);padding-top:12px">
                    <label>
                        <span>{move || lang.get().pick("账号名称（导入 JSON 时自动命名）", "Name (auto-named for JSON import)")}</span>
                        <input prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))
                               placeholder=move || lang.get().pick("例如：B站 - 主号", "e.g. Bilibili VIP") />
                    </label>
                    <label>
                        <span>{move || lang.get().pick("Cookie 或 PiliPlus 多账号 JSON", "Cookie or PiliPlus Multi-Account JSON")}</span>
                        <textarea rows="3" prop:value=move || cookie.get()
                                  on:input=move |ev| cookie.set(event_target_value(&ev))
                                  placeholder="SESSDATA=...; bili_jct=...  OR  {\"uid\": {\"cookies\": {...}}}"></textarea>
                    </label>
                    <p class="error">{move || err.get()}</p>
                    <div class="row between">
                        <button class="btn ghost" type="button" on:click=move |_| on_close.run(())>{move || lang.get().pick("关闭", "Close")}</button>
                        <button class="btn primary" type="submit">{move || lang.get().pick("添加账号", "Add Account")}</button>
                    </div>
                </form>
            </div>
        </div>
    }
}

#[component]
pub fn ProvidersModal(
    on_close: Callback<()>,
    toast: Callback<(String, bool)>,
) -> impl IntoView {
    let lang = use_lang();
    let tab = RwSignal::new("alist");
    let list = RwSignal::new(Vec::<ProviderConfig>::new());
    let name = RwSignal::new(String::new());
    let kind = RwSignal::new("local".to_string());
    let endpoint = RwSignal::new(String::new());
    let root_path = RwSignal::new(String::new());
    let alist_user = RwSignal::new(String::new());
    let alist_pass = RwSignal::new(String::new());
    let alist_otp = RwSignal::new(String::new());
    let alist_token = RwSignal::new(String::new());
    let relogin_target = RwSignal::new(Option::<(uuid::Uuid, String, String)>::None);
    let busy = RwSignal::new(false);
    let err = RwSignal::new(String::new());

    let refresh = move || {
        spawn_local(async move {
            match api::list_providers().await {
                Ok(v) => list.set(v),
                Err(e) => toast.run((e, true)),
            }
        });
    };
    refresh();

    let filtered_list = move || {
        let cur = tab.get();
        list.get()
            .into_iter()
            .filter(|p| match cur {
                "alist" => p.kind == ProviderKind::Alist,
                _ => p.kind == ProviderKind::Local || p.kind == ProviderKind::Direct,
            })
            .collect::<Vec<_>>()
    };

    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        err.set(String::new());
        let cur_tab = tab.get();

        if cur_tab == "alist" {
            let ep = endpoint.get().trim().trim_end_matches('/').to_string();
            if ep.is_empty() {
                err.set(lang.get().pick("请输入接口地址", "Endpoint URL is required").to_string());
                return;
            }
            let nm = name.get().trim().to_string();
            let rp = root_path.get().trim().to_string();
            let u = alist_user.get().trim().to_string();
            let pw = alist_pass.get();
            let otp = alist_otp.get().trim().to_string();
            let tok = alist_token.get().trim().to_string();
            let existing_target = relogin_target.get_untracked().map(|(id, _, _)| id);

            busy.set(true);
            spawn_local(async move {
                let has_creds = (!u.is_empty() && !pw.is_empty()) || !tok.is_empty();

                // Re-login existing OpenList / AList provider without deleting it.
                if let Some(pid) = existing_target {
                    if !has_creds {
                        busy.set(false);
                        err.set(
                            lang.get()
                                .pick("请输入用户名和密码，或粘贴 Token", "Enter username & password, or a Token")
                                .to_string(),
                        );
                        return;
                    }
                    let login_req = api::AlistLoginRequest {
                        provider_id: Some(pid),
                        endpoint: ep,
                        username: (!u.is_empty()).then_some(u),
                        password: (!pw.is_empty()).then_some(pw),
                        otp_code: (!otp.is_empty()).then_some(otp),
                        token: (!tok.is_empty()).then_some(tok),
                    };
                    match api::alist_login(&login_req).await {
                        Ok(_) => {
                            alist_pass.set(String::new());
                            alist_otp.set(String::new());
                            alist_token.set(String::new());
                            relogin_target.set(None);
                            name.set(String::new());
                            endpoint.set(String::new());
                            root_path.set(String::new());
                            toast.run((
                                lang.get().pick("OpenList / AList 登录成功，Token 已更新", "OpenList / AList login refreshed").to_string(),
                                false,
                            ));
                            refresh();
                        }
                        Err(e) => err.set(e),
                    }
                    busy.set(false);
                    return;
                }

                let mut options = BTreeMap::new();
                if !rp.is_empty() {
                    options.insert("root_path".to_string(), rp);
                }
                if has_creds {
                    let login_req = api::AlistLoginRequest {
                        provider_id: None,
                        endpoint: ep.clone(),
                        username: (!u.is_empty()).then_some(u.clone()),
                        password: (!pw.is_empty()).then_some(pw.clone()),
                        otp_code: (!otp.is_empty()).then_some(otp),
                        token: (!tok.is_empty()).then_some(tok),
                    };
                    match api::alist_login(&login_req).await {
                        Ok(res) => {
                            options.insert("token".to_string(), res.token);
                            if !res.username.is_empty() {
                                options.insert("username".to_string(), res.username);
                            } else if !u.is_empty() {
                                options.insert("username".to_string(), u);
                            }
                            if !pw.is_empty() {
                                options.insert("password".to_string(), pw);
                            }
                        }
                        Err(e) => {
                            busy.set(false);
                            err.set(e);
                            return;
                        }
                    }
                }

                let req = CreateProviderRequest {
                    name: if nm.is_empty() {
                        "OpenList".to_string()
                    } else {
                        nm
                    },
                    kind: ProviderKind::Alist,
                    endpoint: ep,
                    options,
                    enabled: true,
                };
                match api::create_provider(&req).await {
                    Ok(_) => {
                        name.set(String::new());
                        endpoint.set(String::new());
                        root_path.set(String::new());
                        alist_user.set(String::new());
                        alist_pass.set(String::new());
                        alist_otp.set(String::new());
                        alist_token.set(String::new());
                        toast.run((lang.get().pick("片源已添加", "Provider added").to_string(), false));
                        refresh();
                    }
                    Err(e) => err.set(e),
                }
                busy.set(false);
            });
            return;
        }

        let k = if kind.get() == "direct" {
            ProviderKind::Direct
        } else {
            ProviderKind::Local
        };
        let ep = endpoint.get().trim().to_string();
        let nm = name.get().trim().to_string();
        let req = CreateProviderRequest {
            name: if nm.is_empty() {
                k.as_str().to_string()
            } else {
                nm
            },
            kind: k,
            endpoint: if ep.is_empty() && k == ProviderKind::Local {
                ".".to_string()
            } else {
                ep
            },
            options: BTreeMap::new(),
            enabled: true,
        };
        spawn_local(async move {
            match api::create_provider(&req).await {
                Ok(_) => {
                    name.set(String::new());
                    endpoint.set(String::new());
                    toast.run((lang.get().pick("片源已添加", "Provider added").to_string(), false));
                    refresh();
                }
                Err(e) => err.set(e),
            }
        });
    };

    view! {
        <div class="overlay" on:click=move |ev| {
            if ev.target().is_some_and(|t| t == ev.current_target().unwrap()) {
                on_close.run(());
            }
        }>
            <div class="card modal wide">
                <div class="modal-head">
                    <h3>{move || lang.get().pick("片源管理", "Media Providers")}</h3>
                    <button class="btn icon-btn ghost" type="button" on:click=move |_| on_close.run(())>{icon("close", true)}</button>
                </div>
                <div class="tabs" style="grid-template-columns:repeat(2,minmax(0,1fr));margin-bottom:12px">
                    <button type="button" class:active=move || tab.get() == "alist" on:click=move |_| {
                        tab.set("alist");
                        relogin_target.set(None);
                        err.set(String::new());
                    }>
                        "AList / OpenList"
                    </button>
                    <button type="button" class:active=move || tab.get() == "local" on:click=move |_| {
                        tab.set("local");
                        relogin_target.set(None);
                        err.set(String::new());
                    }>
                        {move || lang.get().pick("本地 / 直链", "Local / Direct")}
                    </button>
                </div>
                <ul class="list" style="margin-bottom:14px">
                    <Show when=move || filtered_list().is_empty()>
                        <li class="hint">{move || lang.get().pick("暂无配置项", "No providers configured")}</li>
                    </Show>
                    <For
                        each=filtered_list
                        key=|p| p.id
                        children=move |p| {
                            let p_uuid = p.id;
                            let pid = p.id.to_string();
                            let p_name = p.name.clone();
                            let p_kind = p.kind;
                            let p_ep = p.endpoint.clone();
                            let p_ep_btn = StoredValue::new_local(p.endpoint.clone());
                            let p_name_btn = StoredValue::new_local(p.name.clone());
                            let p_root_btn = StoredValue::new_local(
                                p.options.get("root_path").cloned().unwrap_or_default(),
                            );
                            let is_alist = p_kind == ProviderKind::Alist;
                            let has_auth = p.options.get("token").is_some_and(|s| !s.trim().is_empty())
                                || (p.options.get("username").is_some_and(|s| !s.trim().is_empty())
                                    && p.options.get("password").is_some_and(|s| !s.is_empty()));
                            let is_enabled = p.enabled;
                            view! {
                                <li class="prov-item">
                                    <span class="badge eng">{p_kind.as_str()}</span>
                                    <b class="grow" style="min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">{p_name}</b>
                                    <Show when=move || !is_enabled>
                                        <span class="badge off">{move || lang.get().pick("已禁用", "Disabled")}</span>
                                    </Show>
                                    <Show when=move || is_alist>
                                        <span class=if has_auth { "badge ok" } else { "badge" }>
                                            {move || if has_auth {
                                                lang.get().pick("已登录", "Authed")
                                            } else {
                                                lang.get().pick("游客", "Guest")
                                            }}
                                        </span>
                                    </Show>
                                    <span class="hint" style="max-width:180px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">{p_ep.clone()}</span>
                                    <Show when=move || is_alist>
                                        <button class="btn sm outline" type="button" on:click=move |_| {
                                            let nm = p_name_btn.get_value();
                                            let ep = p_ep_btn.get_value();
                                            let rp = p_root_btn.get_value();
                                            relogin_target.set(Some((p_uuid, nm.clone(), ep.clone())));
                                            name.set(nm);
                                            endpoint.set(ep);
                                            root_path.set(rp);
                                            err.set(String::new());
                                        }>
                                            {move || lang.get().pick("登录", "Login")}
                                        </button>
                                    </Show>
                                    <button class="btn icon-btn ghost danger" type="button"
                                            title=move || lang.get().pick("删除", "Delete")
                                            on:click=move |_| {
                                        let id = pid.clone();
                                        spawn_local(async move {
                                            match api::delete_provider(&id).await {
                                                Ok(()) => {
                                                    if relogin_target.get_untracked().is_some_and(|(tid, _, _)| tid == p_uuid) {
                                                        relogin_target.set(None);
                                                        name.set(String::new());
                                                        endpoint.set(String::new());
                                                        root_path.set(String::new());
                                                        err.set(String::new());
                                                    }
                                                    toast.run((lang.get().pick("片源已删除", "Provider deleted").to_string(), false));
                                                    refresh();
                                                }
                                                Err(e) => toast.run((e, true)),
                                            }
                                        });
                                    }>{icon("trash", true)}</button>
                                </li>
                            }
                        }
                    />
                </ul>
                <form on:submit=submit style="border-top:1px solid var(--line);padding-top:12px">
                    <Show when=move || tab.get() == "alist">
                        <Show when=move || relogin_target.get().is_some()>
                            <div class="row between" style="margin-bottom:8px;padding:6px 10px;border:1px solid var(--line);border-radius:8px;background:rgba(255,255,255,0.03)">
                                <span class="hint" style="margin:0">
                                    {move || {
                                        let label = relogin_target.get().map(|(_, n, _)| n).unwrap_or_default();
                                        format!("{} {label}", lang.get().pick("正在刷新登录：", "Refreshing login:"))
                                    }}
                                </span>
                                <button class="btn sm ghost" type="button" on:click=move |_| {
                                    relogin_target.set(None);
                                    name.set(String::new());
                                    endpoint.set(String::new());
                                    err.set(String::new());
                                }>{move || lang.get().pick("取消", "Cancel")}</button>
                            </div>
                        </Show>
                        <div class="form-grid">
                            <label>
                                <span>{move || lang.get().pick("片源名称", "Name")}</span>
                                <input prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev))
                                       placeholder="OpenList" />
                            </label>
                            <label>
                                <span>{move || lang.get().pick("接口地址", "Endpoint URL")}</span>
                                <input required prop:value=move || endpoint.get() on:input=move |ev| endpoint.set(event_target_value(&ev))
                                       placeholder="https://alist.example.com" />
                            </label>
                        </div>
                        <div class="form-grid">
                            <label>
                                <span>{move || lang.get().pick("用户名（游客留空）", "Username (optional)")}</span>
                                <input autocomplete="username" prop:value=move || alist_user.get() on:input=move |ev| alist_user.set(event_target_value(&ev)) />
                            </label>
                            <label>
                                <span>{move || lang.get().pick("密码（可选）", "Password (optional)")}</span>
                                <input type="password" autocomplete="current-password" prop:value=move || alist_pass.get() on:input=move |ev| alist_pass.set(event_target_value(&ev)) />
                            </label>
                        </div>
                        <div class="form-grid">
                            <label>
                                <span>{move || lang.get().pick("Token（填此项可免密）", "Token (optional)")}</span>
                                <input prop:value=move || alist_token.get() on:input=move |ev| alist_token.set(event_target_value(&ev))
                                       placeholder="eyJ..." />
                            </label>
                            <label>
                                <span>{move || lang.get().pick("根目录（可选）", "Root Path (optional)")}</span>
                                <input prop:value=move || root_path.get() on:input=move |ev| root_path.set(event_target_value(&ev))
                                       placeholder="/" />
                            </label>
                        </div>
                        <label>
                            <span>{move || lang.get().pick("OTP 动态码（启用 2FA 时填写）", "OTP Code (if 2FA enabled)")}</span>
                            <input prop:value=move || alist_otp.get() on:input=move |ev| alist_otp.set(event_target_value(&ev))
                                   placeholder="123456" />
                        </label>
                    </Show>
                    <Show when=move || tab.get() == "local">
                        <div class="form-grid">
                            <label>
                                <span>{move || lang.get().pick("片源类型", "Type")}</span>
                                <select prop:value=move || kind.get() on:change=move |ev| kind.set(event_target_value(&ev))>
                                    <option value="local">{move || lang.get().pick("本地目录", "Local Directory")}</option>
                                    <option value="direct">{move || lang.get().pick("直链 URL", "Direct URL")}</option>
                                </select>
                            </label>
                            <label>
                                <span>{move || lang.get().pick("片源名称", "Name")}</span>
                                <input prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev)) />
                            </label>
                        </div>
                        <label>
                            <span>{move || lang.get().pick("目录路径 / URL", "Directory Path / URL")}</span>
                            <input prop:value=move || endpoint.get() on:input=move |ev| endpoint.set(event_target_value(&ev))
                                   placeholder="/media" />
                        </label>
                    </Show>
                    <p class="error">{move || err.get()}</p>
                    <div class="row between">
                        <button class="btn ghost" type="button" on:click=move |_| on_close.run(())>{move || lang.get().pick("关闭", "Close")}</button>
                        <button class="btn primary" type="submit" disabled=move || busy.get()>
                            {move || {
                                if busy.get() {
                                    lang.get().pick("处理中…", "Working…")
                                } else if relogin_target.get().is_some() {
                                    lang.get().pick("验证并更新 Token", "Verify & Update Token")
                                } else {
                                    lang.get().pick("添加片源", "Add Provider")
                                }
                            }}
                        </button>
                    </div>
                </form>
            </div>
        </div>
    }
}

#[component]
pub fn UsersModal(
    me: PublicUser,
    on_close: Callback<()>,
    toast: Callback<(String, bool)>,
) -> impl IntoView {
    let lang = use_lang();
    let users = RwSignal::new(Vec::<PublicUser>::new());
    let online_sessions = RwSignal::new(Vec::<OnlineSessionInfo>::new());
    let allow_reg = RwSignal::new(false);
    let default_bili_label = RwSignal::new(String::new());
    let confirm_delete_uid = RwSignal::new(Option::<uuid::Uuid>::None);
    let u_name = RwSignal::new(String::new());
    let u_pwd = RwSignal::new(String::new());
    let u_nick = RwSignal::new(String::new());
    let u_err = RwSignal::new(String::new());

    let refresh = move || {
        spawn_local(async move {
            if let Ok(v) = api::list_users().await {
                users.set(v);
            }
            if let Ok(o) = api::admin_list_online().await {
                online_sessions.set(o.sessions);
            }
            if let Ok(s) = api::admin_get_settings().await {
                allow_reg.set(s.allow_registration);
                let def_id = s.default_bili_provider_id;
                if let (Some(id), Ok(provs)) = (def_id, api::list_providers().await) {
                    let name = provs
                        .into_iter()
                        .find(|p| p.id == id)
                        .map(|p| p.name)
                        .unwrap_or_else(|| id.to_string());
                    default_bili_label.set(name);
                } else {
                    default_bili_label.set(String::new());
                }
            }
        });
    };
    refresh();

    let submit_create = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let req = AdminCreateUserRequest {
            username: u_name.get().trim().to_string(),
            password: u_pwd.get(),
            nickname: Some(u_nick.get().trim().to_string()).filter(|s| !s.is_empty()),
            role: UserRole::User,
        };
        u_err.set(String::new());
        spawn_local(async move {
            match api::admin_create_user(&req).await {
                Ok(_) => {
                    u_name.set(String::new());
                    u_pwd.set(String::new());
                    u_nick.set(String::new());
                    toast.run((lang.get().pick("账号已创建", "Account created").to_string(), false));
                    refresh();
                }
                Err(e) => u_err.set(e),
            }
        });
    };

    view! {
        <div class="overlay" on:click=move |ev| {
            if ev.target().is_some_and(|t| t == ev.current_target().unwrap()) {
                on_close.run(());
            }
        }>
            <div class="card modal wide">
                <div class="modal-head">
                    <h3>{move || lang.get().pick("管理员与账号管理", "Admin & Accounts")}</h3>
                    <button class="btn icon-btn ghost" type="button" on:click=move |_| on_close.run(())>{icon("close", true)}</button>
                </div>
                <div class="row between" style="flex-wrap:wrap;gap:10px;padding:10px 12px;margin-bottom:12px;border:1px solid var(--line);border-radius:10px;background:rgba(255,255,255,0.02)">
                    <label class="switch" style="margin:0">
                        <input type="checkbox" prop:checked=move || allow_reg.get() on:change=move |ev| {
                            let next = event_target_checked(&ev);
                            spawn_local(async move {
                                match api::admin_update_settings(next, None, false).await {
                                    Ok(res) => {
                                        allow_reg.set(res.allow_registration);
                                        toast.run((
                                            if res.allow_registration {
                                                lang.get().pick("已开启公开注册", "Public registration enabled").to_string()
                                            } else {
                                                lang.get().pick("已关闭公开注册", "Public registration disabled").to_string()
                                            },
                                            false,
                                        ));
                                    }
                                    Err(e) => toast.run((e, true)),
                                }
                            });
                        } />
                        <span class="track"></span>
                        <span>{move || lang.get().pick("允许公开注册", "Allow Public Registration")}</span>
                    </label>
                    <Show when=move || !default_bili_label.get().is_empty()>
                        <span class="badge ok">
                            {move || format!("{}: {}", lang.get().pick("默认播放", "Playback"), default_bili_label.get())}
                        </span>
                    </Show>
                </div>
                <div class="row between" style="margin-bottom:6px">
                    <b style="font-size:13px">
                        {move || format!("{} ({})", lang.get().pick("当前在线会话", "Online Sessions"), online_sessions.get().len())}
                    </b>
                    <button class="btn sm ghost" type="button" on:click=move |_| refresh()>
                        {icon("refresh", true)}
                        <span>{move || lang.get().pick("刷新", "Refresh")}</span>
                    </button>
                </div>
                <ul class="list" style="margin-bottom:14px;border:1px solid var(--line);border-radius:10px;padding:4px">
                    <Show when=move || online_sessions.get().is_empty()>
                        <li class="hint">{move || lang.get().pick("当前暂无在线用户", "No online sessions")}</li>
                    </Show>
                    <For
                        each=move || online_sessions.get()
                        key=|s| s.session_id
                        children=move |s| {
                            let uname = s.username.clone();
                            let ip = s.ip.clone();
                            let room_name = s.room_name.clone();
                            let transport = s.transport.to_ascii_uppercase();
                            view! {
                                <li>
                                    <span class="dot sm on"></span>
                                    <b class="grow" style="min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
                                        {uname}
                                    </b>
                                    <span class="badge ok" style="font-family:var(--font-mono)">{ip}</span>
                                    <span class="badge eng">{transport}</span>
                                    <span class="hint" style="max-width:110px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">{room_name}</span>
                                </li>
                            }
                        }
                    />
                </ul>
                <div class="row between" style="margin-bottom:6px">
                    <b style="font-size:13px">
                        {move || format!("{} ({})", lang.get().pick("注册账号", "Accounts"), users.get().len())}
                    </b>
                </div>
                <ul class="list" style="margin-bottom:14px">
                    <For
                        each=move || users.get()
                        key=|u| u.id
                        children=move |u| {
                            let is_self = u.id == me.id;
                            let uid = u.id;
                            let is_u_admin = u.role == UserRole::Admin;
                            let uname = u.username.clone();
                            let display = match u.nickname.as_deref().filter(|s| !s.is_empty() && *s != uname) {
                                Some(nick) => format!("{nick} ({uname})"),
                                None => uname,
                            };
                            let role_str = if is_u_admin {
                                lang.get().pick("管理员", "Admin")
                            } else {
                                lang.get().pick("普通用户", "User")
                            };
                            view! {
                                <li>
                                    <span class="grow"><b>{display}</b>" "<span class={if is_u_admin { "badge ok" } else { "badge" }}>{role_str}</span></span>
                                    <Show when=move || !is_self>
                                        <button class="btn sm outline" type="button" on:click=move |_| {
                                            let next_role = if is_u_admin { UserRole::User } else { UserRole::Admin };
                                            spawn_local(async move {
                                                let _ = api::admin_update_user(uid, &AdminUpdateUserRequest {
                                                    role: Some(next_role),
                                                    ..Default::default()
                                                }).await;
                                                refresh();
                                            });
                                        }>
                                            {move || if is_u_admin { lang.get().pick("降为用户", "Set User") } else { lang.get().pick("设为管理", "Set Admin") }}
                                        </button>
                                        <Show
                                            when=move || confirm_delete_uid.get() == Some(uid)
                                            fallback=move || view! {
                                                <button class="btn icon-btn ghost danger" type="button"
                                                        title=move || lang.get().pick("删除", "Delete")
                                                        on:click=move |_| confirm_delete_uid.set(Some(uid))>
                                                    {icon("trash", true)}
                                                </button>
                                            }
                                        >
                                            <button class="btn sm danger" type="button" on:click=move |_| {
                                                confirm_delete_uid.set(None);
                                                spawn_local(async move {
                                                    match api::admin_delete_user(uid).await {
                                                        Ok(()) => refresh(),
                                                        Err(e) => toast.run((e, true)),
                                                    }
                                                });
                                            }>{move || lang.get().pick("确认删除", "Confirm")}</button>
                                            <button class="btn sm ghost" type="button" on:click=move |_| confirm_delete_uid.set(None)>
                                                {move || lang.get().pick("取消", "Cancel")}
                                            </button>
                                        </Show>
                                    </Show>
                                </li>
                            }
                        }
                    />
                </ul>
                <form on:submit=submit_create style="border-top:1px solid var(--line);padding-top:12px">
                    <div class="form-grid">
                        <label>
                            <span>{move || lang.get().pick("用户名", "Username")}</span>
                            <input required prop:value=move || u_name.get() on:input=move |ev| u_name.set(event_target_value(&ev)) />
                        </label>
                        <label>
                            <span>{move || lang.get().pick("密码", "Password")}</span>
                            <input type="password" required prop:value=move || u_pwd.get() on:input=move |ev| u_pwd.set(event_target_value(&ev)) />
                        </label>
                    </div>
                    <label>
                        <span>{move || lang.get().pick("昵称（选填）", "Nickname (optional)")}</span>
                        <input prop:value=move || u_nick.get() on:input=move |ev| u_nick.set(event_target_value(&ev)) />
                    </label>
                    <p class="error">{move || u_err.get()}</p>
                    <div class="row between">
                        <button class="btn ghost" type="button" on:click=move |_| on_close.run(())>{move || lang.get().pick("关闭", "Close")}</button>
                        <button class="btn primary" type="submit">{move || lang.get().pick("新建账号", "Create Account")}</button>
                    </div>
                </form>
            </div>
        </div>
    }
}

#[component]
pub fn ShortcutsModal(on_close: Callback<()>) -> impl IntoView {
    let lang = use_lang();
    let rows = [
        ("Space / K", "播放 / 暂停", "Play / Pause"),
        ("← / →", "后退 / 前进 5 秒", "Seek -5s / +5s"),
        ("J / L", "后退 / 前进 10 秒", "Seek -10s / +10s"),
        ("↑ / ↓", "音量 +5% / -5%", "Volume +5% / -5%"),
        ("M", "静音切换", "Toggle Mute"),
        ("F", "全屏（保留弹幕）", "Fullscreen (with Danmaku)"),
        ("T", "剧场宽屏模式", "Theater Mode"),
        ("D", "开关弹幕", "Toggle Danmaku"),
        ("C", "聚焦弹幕输入框", "Focus Danmaku Input"),
        ("P", "画中画", "Picture-in-Picture"),
        ("[ / ]", "减速 / 加速 0.25×", "Speed -0.25× / +0.25×"),
        ("0 – 9", "跳转至 0%–90%", "Jump to 0%–90%"),
        ("?", "打开 / 关闭快捷键面板", "Toggle Shortcuts Help"),
    ];

    view! {
        <div class="overlay" on:click=move |ev| {
            if ev.target().is_some_and(|t| t == ev.current_target().unwrap()) {
                on_close.run(());
            }
        }>
            <div class="card modal">
                <div class="modal-head">
                    <h3>{move || lang.get().pick("键盘快捷键", "Keyboard Shortcuts")}</h3>
                    <button class="btn icon-btn ghost" type="button" on:click=move |_| on_close.run(())>{icon("close", true)}</button>
                </div>
                <div class="shortcuts-grid">
                    {rows.into_iter().map(|(k, zh, en)| view! {
                        <div class="sc-row"><kbd>{k}</kbd><span>{move || lang.get().pick(zh, en)}</span></div>
                    }).collect_view()}
                </div>
            </div>
        </div>
    }
}

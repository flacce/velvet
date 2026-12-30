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

#[component]
pub fn ProvidersModal(
    on_close: Callback<()>,
    toast: Callback<(String, bool)>,
) -> impl IntoView {
    let lang = use_lang();
    let list = RwSignal::new(Vec::<ProviderConfig>::new());
    let name = RwSignal::new(String::new());
    let kind = RwSignal::new("bilibili".to_string());
    let endpoint = RwSignal::new(String::new());
    let cookie = RwSignal::new(String::new());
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

    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let k = match kind.get().as_str() {
            "local" => ProviderKind::Local,
            "alist" => ProviderKind::Alist,
            "direct" => ProviderKind::Direct,
            _ => ProviderKind::Bilibili,
        };
        let mut options = BTreeMap::new();
        let c = cookie.get().trim().to_string();
        if !c.is_empty() {
            options.insert("cookie".to_string(), c);
        }
        let ep = endpoint.get().trim().to_string();
        let nm = name.get().trim().to_string();
        let req = CreateProviderRequest {
            name: if nm.is_empty() {
                k.as_str().to_string()
            } else {
                nm
            },
            kind: k,
            endpoint: if ep.is_empty() {
                match k {
                    ProviderKind::Bilibili => "https://www.bilibili.com".to_string(),
                    ProviderKind::Local => ".".to_string(),
                    _ => String::new(),
                }
            } else {
                ep
            },
            options,
            enabled: true,
        };
        err.set(String::new());
        spawn_local(async move {
            match api::create_provider(&req).await {
                Ok(_) => {
                    name.set(String::new());
                    endpoint.set(String::new());
                    cookie.set(String::new());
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
                <ul class="list" style="margin-bottom:14px">
                    <For
                        each=move || list.get()
                        key=|p| p.id
                        children=move |p| {
                            let pid = p.id.to_string();
                            let p_name = p.name.clone();
                            let p_kind = p.kind.as_str().to_string();
                            let p_ep = p.endpoint.clone();
                            view! {
                                <li class="prov-item">
                                    <span class="badge eng">{p_kind}</span>
                                    <b class="grow">{p_name}</b>
                                    <span class="hint">{p_ep}</span>
                                    <button class="btn icon-btn ghost danger" type="button" on:click=move |_| {
                                        let id = pid.clone();
                                        spawn_local(async move {
                                            match api::delete_provider(&id).await {
                                                Ok(()) => {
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
                    <div class="form-grid">
                        <label>
                            <span>{move || lang.get().pick("片源类型", "Provider Type")}</span>
                            <select prop:value=move || kind.get() on:change=move |ev| kind.set(event_target_value(&ev))>
                                <option value="bilibili">{move || lang.get().pick("哔哩哔哩", "Bilibili")}</option>
                                <option value="local">{move || lang.get().pick("本地目录", "Local Directory")}</option>
                                <option value="alist">AList / OpenList</option>
                                <option value="direct">{move || lang.get().pick("直链 URL", "Direct URL")}</option>
                            </select>
                        </label>
                        <label>
                            <span>{move || lang.get().pick("片源名称", "Name")}</span>
                            <input prop:value=move || name.get() on:input=move |ev| name.set(event_target_value(&ev)) />
                        </label>
                    </div>
                    <label>
                        <span>{move || lang.get().pick("路径 / 接口地址", "Endpoint / Path")}</span>
                        <input prop:value=move || endpoint.get() on:input=move |ev| endpoint.set(event_target_value(&ev))
                               placeholder="https://www.bilibili.com / /media" />
                    </label>
                    <Show when=move || kind.get() == "bilibili">
                        <label>
                            <span>Cookie (SESSDATA)</span>
                            <input prop:value=move || cookie.get() on:input=move |ev| cookie.set(event_target_value(&ev))
                                   placeholder="SESSDATA=...; bili_jct=..." />
                        </label>
                    </Show>
                    <p class="error">{move || err.get()}</p>
                    <div class="row between">
                        <button class="btn ghost" type="button" on:click=move |_| on_close.run(())>{move || lang.get().pick("关闭", "Close")}</button>
                        <button class="btn primary" type="submit">{move || lang.get().pick("添加片源", "Add Provider")}</button>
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
                    <h3>{move || lang.get().pick("账号管理", "Account Management")}</h3>
                    <button class="btn icon-btn ghost" type="button" on:click=move |_| on_close.run(())>{icon("close", true)}</button>
                </div>
                <label class="switch" style="margin-bottom:12px">
                    <input type="checkbox" prop:checked=move || allow_reg.get() on:change=move |ev| {
                        let next = event_target_checked(&ev);
                        spawn_local(async move {
                            match api::admin_update_settings(next).await {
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
                <div class="row between" style="margin-bottom:6px">
                    <b style="font-size:13px">
                        {move || format!("{} ({})", lang.get().pick("当前在线用户", "Online Users"), online_sessions.get().len())}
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
                <ul class="list" style="margin-bottom:14px">
                    <For
                        each=move || users.get()
                        key=|u| u.id
                        children=move |u| {
                            let is_self = u.id == me.id;
                            let uid = u.id;
                            let is_u_admin = u.role == UserRole::Admin;
                            let uname = u.username.clone();
                            let role_str = if is_u_admin {
                                lang.get().pick("管理员", "Admin")
                            } else {
                                lang.get().pick("普通用户", "User")
                            };
                            view! {
                                <li>
                                    <span class="grow"><b>{uname}</b>" "<span class="badge">{role_str}</span></span>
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
                                        <button class="btn icon-btn ghost danger" type="button" on:click=move |_| {
                                            spawn_local(async move {
                                                match api::admin_delete_user(uid).await {
                                                    Ok(()) => refresh(),
                                                    Err(e) => toast.run((e, true)),
                                                }
                                            });
                                        }>{icon("trash", true)}</button>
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

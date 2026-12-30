use leptos::prelude::*;
use leptos::task::spawn_local;
use velvet_common::models::{PublicUser, UserRole};

use crate::api;
use crate::i18n::Lang;
use crate::icons::icon;
use crate::lobby::LobbyView;
use crate::media_browser::MediaBrowserModal;
use crate::modals::{ChangePasswordModal, ProviderAccountsModal, UsersModal};
use crate::room::RoomView;
use crate::storage::{current_pathname, get_token, push_path, set_token};
use velvet_common::dto::AddPlaylistItemRequest;

/// Optional callback registered by the active `RoomView` so the topbar
/// `MediaBrowserModal` («片源管理») can add items directly to the current room's playlist.
#[derive(Clone, Copy)]
pub struct RoomAddMediaHook(pub RwSignal<Option<Callback<AddPlaylistItemRequest>>>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Lobby,
    Room(String),
}

fn parse_route(path: &str) -> Route {
    if let Some(rest) = path.strip_prefix("/rooms/") {
        let key = rest.trim_matches('/').to_string();
        if !key.is_empty() {
            return Route::Room(key);
        }
    }
    Route::Lobby
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ActiveModal {
    None,
    ProviderAccounts,
    MediaBrowser,
    Users,
    Password,
}

#[component]
pub fn App() -> impl IntoView {
    let lang = RwSignal::new(Lang::load());
    provide_context(lang);
    let room_add_hook = RoomAddMediaHook(RwSignal::new(None));
    provide_context(room_add_hook);

    let route = RwSignal::new(parse_route(&current_pathname()));
    let user = RwSignal::new(None::<PublicUser>);
    let auth_ready = RwSignal::new(false);
    let allow_reg = RwSignal::new(false);
    let is_register = RwSignal::new(false);
    let auth_user = RwSignal::new(String::new());
    let auth_pwd = RwSignal::new(String::new());
    let auth_nick = RwSignal::new(String::new());
    let auth_err = RwSignal::new(String::new());
    let modal = RwSignal::new(ActiveModal::None);
    let toasts = RwSignal::new(Vec::<(u64, String, bool)>::new());
    let toast_seq = RwSignal::new(0u64);

    let push_toast = Callback::new(move |(msg, is_err): (String, bool)| {
        let id = toast_seq.get_untracked().wrapping_add(1);
        toast_seq.set(id);
        toasts.update(|v| v.push((id, msg, is_err)));
        set_timeout(
            move || toasts.update(|v| v.retain(|x| x.0 != id)),
            std::time::Duration::from_millis(3500),
        );
    });

    // Bootstrap session & server info
    spawn_local(async move {
        if let Ok(info) = api::get_info().await {
            allow_reg.set(info.allow_registration.unwrap_or(false));
        }
        if !get_token().is_empty() {
            match api::me().await {
                Ok(u) => user.set(Some(u)),
                Err(_) => set_token(None),
            }
        }
        auth_ready.set(true);
    });

    let submit_auth = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let u = auth_user.get().trim().to_string();
        let p = auth_pwd.get();
        let n = Some(auth_nick.get().trim().to_string()).filter(|s| !s.is_empty());
        let reg = is_register.get();
        auth_err.set(String::new());
        spawn_local(async move {
            let res = if reg {
                api::register(u, p, n).await
            } else {
                api::login(u, p).await
            };
            match res {
                Ok(auth) => {
                    set_token(Some(&auth.token));
                    user.set(Some(auth.user));
                    auth_pwd.set(String::new());
                }
                Err(e) => auth_err.set(e),
            }
        });
    };

    let enter_room = Callback::new(move |room_id: String| {
        push_path(&format!("/rooms/{room_id}"));
        route.set(Route::Room(room_id));
    });

    let leave_room = Callback::new(move |_| {
        push_path("/");
        route.set(Route::Lobby);
    });

    let is_admin = move || user.get().is_some_and(|u| u.role == UserRole::Admin);

    view! {
        <header id="topbar">
            <a id="brand" href="/" on:click=move |ev| {
                ev.prevent_default();
                push_path("/");
                route.set(Route::Lobby);
            }>
                <span class="brand-mark">{icon("film", false)}</span>
                <span>"Velvet"</span>
                <small>{move || lang.get().pick("绒幕", "Cinema")}</small>
            </a>
            <nav id="topnav">
                <Show when=move || user.get().is_some()>
                    <button id="whoami" class="btn ghost sm" type="button"
                        aria-label=move || lang.get().pick("修改密码", "Change Password")
                        title=move || lang.get().pick("修改密码", "Change Password")
                        on:click=move |_| modal.set(ActiveModal::Password)>
                        {icon("user", true)}
                        <span>{move || user.get().map(|u| u.nickname.unwrap_or(u.username)).unwrap_or_default()}</span>
                    </button>
                    <Show when=is_admin>
                        <button class="btn ghost sm" type="button"
                            aria-label=move || lang.get().pick("账号管理", "Accounts")
                            title=move || lang.get().pick("账号管理", "Accounts")
                            on:click=move |_| modal.set(ActiveModal::Users)>
                            {icon("users", true)}
                            <span>{move || lang.get().pick("账号管理", "Accounts")}</span>
                        </button>
                    </Show>
                    <button class="btn ghost sm" type="button"
                        aria-label=move || lang.get().pick("片源账号", "Accounts")
                        title=move || lang.get().pick("片源账号（B站 / OpenList / 本地）", "Provider Accounts")
                        on:click=move |_| modal.set(ActiveModal::ProviderAccounts)>
                        {icon("tv", true)}
                        <span>{move || lang.get().pick("片源账号", "Provider Accounts")}</span>
                    </button>
                    <button class="btn ghost sm" type="button"
                        aria-label=move || lang.get().pick("片源管理", "Sources")
                        title=move || lang.get().pick("片源管理（浏览 OpenList 路径 / B站推荐）", "Media Sources & Browser")
                        on:click=move |_| modal.set(ActiveModal::MediaBrowser)>
                        {icon("server", true)}
                        <span>{move || lang.get().pick("片源管理", "Sources")}</span>
                    </button>
                </Show>
                <button class="lang-toggle" type="button"
                    aria-label=move || lang.get().pick("切换语言", "Toggle Language")
                    on:click=move |_| {
                    let next = lang.get().toggle();
                    next.save();
                    lang.set(next);
                }>
                    {move || lang.get().pick("EN", "中")}
                </button>
                <Show when=move || user.get().is_some()>
                    <button class="btn ghost sm" type="button"
                        aria-label=move || lang.get().pick("退出登录", "Logout")
                        title=move || lang.get().pick("退出登录", "Logout")
                        on:click=move |_| {
                        set_token(None);
                        user.set(None);
                        push_path("/");
                        route.set(Route::Lobby);
                    }>
                        {icon("logout", true)}
                        <span>{move || lang.get().pick("退出登录", "Logout")}</span>
                    </button>
                </Show>
            </nav>
        </header>

        <main id="view">
            <Show when=move || auth_ready.get() && user.get().is_some()>
                {move || match route.get() {
                    Route::Lobby => view! {
                        <LobbyView user=user toast=push_toast on_enter_room=enter_room />
                    }.into_any(),
                    Route::Room(room_key) => view! {
                        <RoomView room_key=room_key toast=push_toast on_leave=leave_room />
                    }.into_any(),
                }}
            </Show>
        </main>

        <Show when=move || auth_ready.get() && user.get().is_none()>
            <div class="overlay">
                <form class="card modal auth-card" on:submit=submit_auth>
                    <div class="auth-brand">
                        <div class="brand-mark">{icon("film", false)}</div>
                        <h2>{move || if is_register.get() { lang.get().pick("注册新账号", "Create Account") } else { lang.get().pick("登录绒幕影院", "Sign in to Velvet") }}</h2>
                        <p>{move || lang.get().pick("与好友实时同步观影，共享弹幕与聊天", "Watch together in real-time with danmaku and chat")}</p>
                    </div>
                    <label>
                        <span>{move || lang.get().pick("用户名", "Username")}</span>
                        <input required autocomplete="username" placeholder="root"
                               prop:value=move || auth_user.get()
                               on:input=move |ev| auth_user.set(event_target_value(&ev)) />
                    </label>
                    <label>
                        <span>{move || lang.get().pick("密码", "Password")}</span>
                        <input type="password" required autocomplete="current-password"
                               prop:value=move || auth_pwd.get()
                               on:input=move |ev| auth_pwd.set(event_target_value(&ev)) />
                    </label>
                    <Show when=move || is_register.get()>
                        <label>
                            <span>{move || lang.get().pick("昵称（选填）", "Nickname (optional)")}</span>
                            <input prop:value=move || auth_nick.get()
                                   on:input=move |ev| auth_nick.set(event_target_value(&ev)) />
                        </label>
                    </Show>
                    <p class="hint">
                        {move || if allow_reg.get() {
                            lang.get().pick("默认管理员账号为 root，支持公开注册。", "Default admin username is root. Public registration is open.")
                        } else {
                            lang.get().pick("私有影院模式：公开注册已关闭，请联系管理员为您创建账号。", "Private cinema: public registration is closed.")
                        }}
                    </p>
                    <p class="error">{move || auth_err.get()}</p>
                    <div class="row between" style="margin-top:14px">
                        <Show when=move || allow_reg.get()>
                            <button class="btn ghost sm" type="button" on:click=move |_| {
                                is_register.update(|v| *v = !*v);
                                auth_err.set(String::new());
                            }>
                                {move || if is_register.get() { lang.get().pick("已有账号？返回登录", "Back to Sign In") } else { lang.get().pick("没有账号？去注册", "Create Account") }}
                            </button>
                        </Show>
                        <button class="btn primary" type="submit">
                            {move || if is_register.get() { lang.get().pick("创建账号", "Register") } else { lang.get().pick("立即登录", "Sign In") }}
                        </button>
                    </div>
                </form>
            </div>
        </Show>

        {move || match modal.get() {
            ActiveModal::None => view! { <span hidden></span> }.into_any(),
            ActiveModal::ProviderAccounts => view! {
                <ProviderAccountsModal
                    is_admin=is_admin()
                    on_close=Callback::new(move |_| modal.set(ActiveModal::None))
                    on_open_browser=Callback::new(move |_| modal.set(ActiveModal::MediaBrowser))
                    toast=push_toast
                />
            }.into_any(),
            ActiveModal::MediaBrowser => {
                let on_add_media = room_add_hook.0.get();
                match on_add_media {
                    Some(cb) => view! {
                        <MediaBrowserModal
                            on_close=Callback::new(move |_| modal.set(ActiveModal::None))
                            on_open_accounts=Callback::new(move |_| modal.set(ActiveModal::ProviderAccounts))
                            on_add_media=Callback::new(move |req| {
                                cb.run(req);
                                modal.set(ActiveModal::None);
                            })
                            toast=push_toast
                        />
                    }.into_any(),
                    None => view! {
                        <MediaBrowserModal
                            on_close=Callback::new(move |_| modal.set(ActiveModal::None))
                            on_open_accounts=Callback::new(move |_| modal.set(ActiveModal::ProviderAccounts))
                            toast=push_toast
                        />
                    }.into_any(),
                }
            },
            ActiveModal::Password => view! {
                <ChangePasswordModal on_close=Callback::new(move |_| modal.set(ActiveModal::None)) toast=push_toast />
            }.into_any(),
            ActiveModal::Users => match user.get() {
                Some(me) => view! {
                    <UsersModal me=me on_close=Callback::new(move |_| modal.set(ActiveModal::None)) toast=push_toast />
                }.into_any(),
                None => view! { <span hidden></span> }.into_any(),
            },
        }}

        <div id="toast">
            <For
                each=move || toasts.get()
                key=|t| t.0
                children=|(_, msg, is_err)| view! {
                    <div class=if is_err { "err" } else { "" }>{msg}</div>
                }
            />
        </div>
    }
}

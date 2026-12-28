use leptos::prelude::*;
use leptos::task::spawn_local;
use velvet_common::dto::{CreateRoomRequest, RoomSummary};
use velvet_common::models::{PublicUser, RoomSettings};

use crate::api;
use crate::i18n::use_lang;
use crate::icons::icon;

#[component]
pub fn LobbyView(
    user: RwSignal<Option<PublicUser>>,
    toast: Callback<(String, bool)>,
    on_enter_room: Callback<String>,
) -> impl IntoView {
    let lang = use_lang();
    let rooms = RwSignal::new(Vec::<RoomSummary>::new());
    let loading = RwSignal::new(true);
    let show_create = RwSignal::new(false);

    // Create room form state
    let c_name = RwSignal::new(String::new());
    let c_slug = RwSignal::new(String::new());
    let c_desc = RwSignal::new(String::new());
    let c_pwd = RwSignal::new(String::new());
    let c_guest_ctrl = RwSignal::new(true);
    let c_err = RwSignal::new(String::new());

    // Password prompt state
    let pwd_room = RwSignal::new(None::<RoomSummary>);
    let join_pwd = RwSignal::new(String::new());
    let join_err = RwSignal::new(String::new());

    let refresh = move || {
        loading.set(true);
        spawn_local(async move {
            match api::list_rooms().await {
                Ok(list) => rooms.set(list),
                Err(e) => toast.run((e, true)),
            }
            loading.set(false);
        });
    };
    refresh();

    let submit_create = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let name = c_name.get().trim().to_string();
        if name.is_empty() {
            return;
        }
        let slug = Some(c_slug.get().trim().to_string()).filter(|s| !s.is_empty());
        let description = Some(c_desc.get().trim().to_string()).filter(|s| !s.is_empty());
        let password = Some(c_pwd.get()).filter(|s| !s.is_empty());
        let req = CreateRoomRequest {
            name,
            slug,
            description,
            password,
            settings: RoomSettings {
                allow_guest_control: c_guest_ctrl.get(),
                ..Default::default()
            },
        };
        c_err.set(String::new());
        spawn_local(async move {
            match api::create_room(&req).await {
                Ok(created) => {
                    show_create.set(false);
                    c_name.set(String::new());
                    c_slug.set(String::new());
                    c_desc.set(String::new());
                    c_pwd.set(String::new());
                    refresh();
                    on_enter_room.run(created.room.id.to_string());
                }
                Err(e) => c_err.set(e),
            }
        });
    };

    let enter_summary = move |summary: RoomSummary| {
        if summary.room.has_password {
            join_pwd.set(String::new());
            join_err.set(String::new());
            pwd_room.set(Some(summary));
            return;
        }
        let id = summary.room.id.to_string();
        spawn_local(async move {
            match api::join_room(&id, None).await {
                Ok(_) => on_enter_room.run(id),
                Err(e) => toast.run((e, true)),
            }
        });
    };

    let submit_join_pwd = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let Some(summary) = pwd_room.get() else {
            return;
        };
        let id = summary.room.id.to_string();
        let pwd = join_pwd.get();
        join_err.set(String::new());
        spawn_local(async move {
            match api::join_room(&id, Some(pwd)).await {
                Ok(_) => {
                    pwd_room.set(None);
                    on_enter_room.run(id);
                }
                Err(e) => join_err.set(e),
            }
        });
    };

    let is_admin = move || {
        user.get()
            .is_some_and(|u| u.role == velvet_common::models::UserRole::Admin)
    };

    view! {
        <div class="lobby-banner">
            <div>
                <h2>{move || lang.get().pick("放映大厅", "Watch Rooms")}</h2>
                <p>{move || lang.get().pick("加入正在进行的放映厅，或创建专属同步观影空间", "Join an active screening room or create your own cinema")}</p>
            </div>
            <div class="row">
                <button class="btn outline" type="button" on:click=move |_| refresh()>
                    {icon("refresh", true)}
                    <span>{move || lang.get().pick("刷新", "Refresh")}</span>
                </button>
                <button class="btn primary" type="button" on:click=move |_| show_create.set(true)>
                    {icon("plus", true)}
                    <span>{move || lang.get().pick("创建放映厅", "Create Room")}</span>
                </button>
            </div>
        </div>

        <Show
            when=move || !loading.get()
            fallback=move || view! { <div class="empty-state"><span>{move || lang.get().pick("正在加载放映厅...", "Loading rooms...")}</span></div> }
        >
            <Show
                when=move || !rooms.get().is_empty()
                fallback=move || view! {
                    <div class="empty-state">
                        {icon("film", false)}
                        <span>{move || lang.get().pick("暂无放映厅，点击右上角「创建放映厅」开始一起看片吧！", "No rooms yet. Create one to start watching together.")}</span>
                    </div>
                }
            >
                <div class="grid">
                    <For
                        each=move || rooms.get()
                        key=|item| item.room.id
                        children=move |item| {
                            let item_for_enter = item.clone();
                            let del_id = StoredValue::new(item.room.id.to_string());
                            let room_name = item.room.name.clone();
                            let room_desc = item.room.description.clone().unwrap_or_default();
                            let now_title = item.current_media_title.clone();
                            let member_count = item.member_count;
                            let has_pwd = item.room.has_password;
                            let creator_id = item.room.owner_id;
                            let can_del = move || {
                                is_admin() || user.get().is_some_and(|u| creator_id == u.id)
                            };
                            view! {
                                <div class="card room-card" on:click=move |_| enter_summary(item_for_enter.clone())>
                                    <div class="row between">
                                        <h3>{room_name}</h3>
                                        <Show when=can_del>
                                            <button class="btn icon-btn ghost danger" type="button"
                                                title=move || lang.get().pick("删除放映厅", "Delete Room")
                                                on:click=move |ev| {
                                                    ev.stop_propagation();
                                                    let id = del_id.get_value();
                                                    spawn_local(async move {
                                                        match api::delete_room(&id).await {
                                                            Ok(()) => {
                                                                toast.run((lang.get().pick("放映厅已删除", "Room deleted").to_string(), false));
                                                                refresh();
                                                            }
                                                            Err(e) => toast.run((e, true)),
                                                        }
                                                    });
                                                }>
                                                {icon("trash", true)}
                                            </button>
                                        </Show>
                                    </div>
                                    <div class="hint">{if room_desc.is_empty() { lang.get().pick("暂无简介", "No description").to_string() } else { room_desc }}</div>
                                    {now_title.map(|title| view! {
                                        <div class="room-now">{icon("play", true)}<span>{title}</span></div>
                                    })}
                                    <div class="room-meta">
                                        {if member_count > 0 {
                                            view! {
                                                <span class="badge ok">
                                                    <span class="dot sm on"></span>
                                                    <span>{move || format!("{} {}", member_count, lang.get().pick("人在线", "online"))}</span>
                                                </span>
                                            }.into_any()
                                        } else {
                                            view! {
                                                <span class="badge off">
                                                    <span class="dot sm off"></span>
                                                    <span>{move || lang.get().pick("无人在线", "Offline")}</span>
                                                </span>
                                            }.into_any()
                                        }}
                                        <Show when=move || has_pwd>
                                            <span class="badge warn">{icon("lock", true)}<span>{move || lang.get().pick("需要密码", "Password")}</span></span>
                                        </Show>
                                    </div>
                                </div>
                            }
                        }
                    />
                </div>
            </Show>
        </Show>

        <Show when=move || show_create.get()>
            <div class="overlay" on:click=move |ev| {
                if ev.target().is_some_and(|t| t == ev.current_target().unwrap()) {
                    show_create.set(false);
                }
            }>
                <form class="card modal" on:submit=submit_create>
                    <div class="modal-head">
                        <h3>{move || lang.get().pick("创建放映厅", "Create Room")}</h3>
                        <button class="btn icon-btn ghost" type="button" on:click=move |_| show_create.set(false)>{icon("close", true)}</button>
                    </div>
                    <label>
                        <span>{move || lang.get().pick("放映厅名称", "Room Name")}</span>
                        <input required prop:value=move || c_name.get() on:input=move |ev| c_name.set(event_target_value(&ev))
                               placeholder=move || lang.get().pick("例如：周末电影之夜", "e.g. Movie Night") />
                    </label>
                    <label>
                        <span>{move || lang.get().pick("自定义路径（选填）", "Slug (optional)")}</span>
                        <input prop:value=move || c_slug.get() on:input=move |ev| c_slug.set(event_target_value(&ev))
                               placeholder="movie-night" />
                    </label>
                    <label>
                        <span>{move || lang.get().pick("简介（选填）", "Description (optional)")}</span>
                        <input prop:value=move || c_desc.get() on:input=move |ev| c_desc.set(event_target_value(&ev)) />
                    </label>
                    <label>
                        <span>{move || lang.get().pick("访问密码（选填）", "Password (optional)")}</span>
                        <input type="password" prop:value=move || c_pwd.get() on:input=move |ev| c_pwd.set(event_target_value(&ev)) />
                    </label>
                    <label class="switch" style="margin:12px 0">
                        <input type="checkbox" prop:checked=move || c_guest_ctrl.get() on:change=move |ev| c_guest_ctrl.set(event_target_checked(&ev)) />
                        <span class="track"></span>
                        <span>{move || lang.get().pick("允许成员共同控制播放进度", "Allow guest playback control")}</span>
                    </label>
                    <p class="error">{move || c_err.get()}</p>
                    <div class="row between" style="margin-top:14px">
                        <button class="btn ghost" type="button" on:click=move |_| show_create.set(false)>{move || lang.get().pick("取消", "Cancel")}</button>
                        <button class="btn primary" type="submit">{move || lang.get().pick("创建", "Create")}</button>
                    </div>
                </form>
            </div>
        </Show>

        <Show when=move || pwd_room.get().is_some()>
            <div class="overlay">
                <form class="card modal" on:submit=submit_join_pwd>
                    <div class="modal-head">
                        <h3>{move || pwd_room.get().map(|r| r.room.name).unwrap_or_default()}</h3>
                        <button class="btn icon-btn ghost" type="button" on:click=move |_| pwd_room.set(None)>{icon("close", true)}</button>
                    </div>
                    <label>
                        <span>{move || lang.get().pick("请输入访问密码", "Enter room password")}</span>
                        <input type="password" required prop:value=move || join_pwd.get() on:input=move |ev| join_pwd.set(event_target_value(&ev)) />
                    </label>
                    <p class="error">{move || join_err.get()}</p>
                    <div class="row between" style="margin-top:14px">
                        <button class="btn ghost" type="button" on:click=move |_| pwd_room.set(None)>{move || lang.get().pick("取消", "Cancel")}</button>
                        <button class="btn primary" type="submit">{move || lang.get().pick("进入放映厅", "Enter Room")}</button>
                    </div>
                </form>
            </div>
        </Show>
    }
}

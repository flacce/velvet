use leptos::prelude::*;
use velvet_common::models::DanmakuMode;
use velvet_common::ws::WsClientMsg;
use wasm_bindgen::JsCast;

use crate::audio;
use crate::danmaku;
use crate::i18n::use_lang;
use crate::icons::icon;
use crate::storage::{format_time, now_ms, set_str, SKIP_SPONSOR_KEY, THEATER_KEY, VOL_KEY};

use super::state::{video_el, with_suppress, RoomCtx, DM_COLORS, PLAYBACK_RATES};
use super::ws::manual_toggle_play;

#[component]
pub fn PlayerDock(ctx: RoomCtx) -> impl IntoView {
    let lang = use_lang();

    let toggle_play = move |_| {
        manual_toggle_play(ctx, lang.get_untracked(), true);
    };

    let has_prev = move || ctx.adjacent_episode_reactive(-1).is_some();
    let has_next = move || ctx.adjacent_episode_reactive(1).is_some();

    let scrubbing = RwSignal::new(false);
    let scrub_pos = RwSignal::new(0.0_f64);

    let calc_scrub_pos = move |ev: &leptos::ev::PointerEvent| -> Option<f64> {
        let mut dur = ctx.duration.get_untracked();
        if dur <= 0.0
            && let Some(v) = video_el()
        {
            let d = v.duration();
            if d.is_finite() && d > 0.0 {
                dur = d;
                ctx.duration.set(d);
            }
        }
        if dur <= 0.0 {
            return None;
        }
        let target = ev
            .current_target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())?;
        let rect = target.get_bounding_client_rect();
        let pct = if ctx.web_fullscreen.get_untracked() && ctx.rotated_fullscreen.get_untracked() {
            ((ev.client_y() as f64 - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0)
        } else {
            ((ev.client_x() as f64 - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0)
        };
        Some(pct * dur)
    };

    let on_scrub_down = move |ev: leptos::ev::PointerEvent| {
        if ctx.controls_locked.get_untracked() {
            ctx.flash_lock_hint();
            return;
        }
        let Some(pos) = calc_scrub_pos(&ev) else {
            return;
        };
        ev.prevent_default();
        ev.stop_propagation();
        if let Some(target) = ev
            .current_target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        {
            let _ = target.set_pointer_capture(ev.pointer_id());
        }
        scrubbing.set(true);
        ctx.is_scrubbing.set(true);
        scrub_pos.set(pos);
        ctx.wake_controls();
    };

    let on_scrub_move = move |ev: leptos::ev::PointerEvent| {
        if !scrubbing.get_untracked() {
            return;
        }
        if let Some(pos) = calc_scrub_pos(&ev) {
            ev.prevent_default();
            ev.stop_propagation();
            scrub_pos.set(pos);
        }
    };

    let finish_scrub = move |ev: leptos::ev::PointerEvent| {
        if !scrubbing.get_untracked() {
            return;
        }
        ev.stop_propagation();
        if let Some(target) = ev
            .current_target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        {
            let _ = target.release_pointer_capture(ev.pointer_id());
        }
        let pos = calc_scrub_pos(&ev).unwrap_or_else(|| scrub_pos.get_untracked());
        scrubbing.set(false);
        ctx.is_scrubbing.set(false);
        scrub_pos.set(pos);
        ctx.current_time.set(pos);
        ctx.playback_state.update(|st| {
            st.position_secs = pos;
            st.updated_at_ms = now_ms() + ctx.clock_offset_ms.get_untracked();
        });
        if let Some(v) = video_el() {
            with_suppress(ctx, || {
                v.set_current_time(pos);
            });
        }
        ctx.send_ws(&WsClientMsg::Seek { position_secs: pos });
        ctx.show_hud(format_time(pos));
        ctx.wake_controls();
    };

    let cancel_scrub = move |ev: leptos::ev::PointerEvent| {
        if !scrubbing.get_untracked() {
            return;
        }
        if let Some(target) = ev
            .current_target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        {
            let _ = target.release_pointer_capture(ev.pointer_id());
        }
        scrubbing.set(false);
        ctx.is_scrubbing.set(false);
    };

    let display_time = move || {
        if scrubbing.get() {
            scrub_pos.get()
        } else {
            ctx.current_time.get()
        }
    };

    let pct_play = move || {
        let d = ctx.duration.get();
        if d > 0.0 {
            format!("{:.2}%", (display_time() / d * 100.0).clamp(0.0, 100.0))
        } else {
            "0%".to_string()
        }
    };
    let pct_tip = move || {
        let d = ctx.duration.get();
        if d > 0.0 {
            format!("{:.2}%", (display_time() / d * 100.0).clamp(8.0, 92.0))
        } else {
            "8%".to_string()
        }
    };
    let pct_buf = move || {
        let d = ctx.duration.get();
        if d > 0.0 {
            format!("{:.2}%", (ctx.buffered_end.get() / d * 100.0).clamp(0.0, 100.0))
        } else {
            "0%".to_string()
        }
    };

    view! {
        <div class="player-dock" id="r-dock"
             on:pointerdown=move |ev| {
                 ev.stop_propagation();
                 ctx.wake_controls();
             }>
            <Show when=move || ctx.rate_menu_open.get() && !ctx.controls_idle.get() && !ctx.controls_locked.get()>
                <div class="rate-popover" role="menu"
                     on:pointerdown=move |ev| ev.stop_propagation()
                     on:click=move |ev| ev.stop_propagation()>
                    {PLAYBACK_RATES.iter().rev().copied().map(|r| {
                        let is_active = move || (ctx.rate.get() - r).abs() < 0.01;
                        view! {
                            <button type="button" class="rate-opt" role="menuitemradio"
                                    aria-checked=move || if is_active() { "true" } else { "false" }
                                    class:active=is_active
                                    on:click=move |_| {
                                        ctx.rate.set(r);
                                        if let Some(v) = video_el() {
                                            v.set_playback_rate(r);
                                        }
                                        ctx.send_ws(&WsClientMsg::SetRate { playback_rate: r });
                                        ctx.rate_menu_open.set(false);
                                        ctx.show_hud(format!("{r}×"));
                                        ctx.wake_controls();
                                    }>
                                <span>{format!("{r}×")}</span>
                                <span class="rate-dot"></span>
                            </button>
                        }
                    }).collect_view()}
                </div>
            </Show>
            <div class="scrub-wrap" id="r-scrub"
                 class:dragging=move || scrubbing.get()
                 on:pointerdown=on_scrub_down
                 on:pointermove=on_scrub_move
                 on:pointerup=finish_scrub
                 on:pointercancel=cancel_scrub>
                <Show when=move || scrubbing.get()>
                    <div class="scrub-tip" style:left=pct_tip>
                        {move || format_time(scrub_pos.get())}
                    </div>
                </Show>
                <div class="scrub-rail">
                    <div class="scrub-buf" style:width=pct_buf></div>
                    <For
                        each=move || {
                            let d = ctx.duration.get();
                            if d > 0.0 {
                                ctx.sponsor_segments.get()
                            } else {
                                Vec::new()
                            }
                        }
                        key=|s| s.uuid.clone()
                        children=move |seg| {
                            let start_secs = seg.start_secs;
                            let end_secs = seg.end_secs;
                            let cls = match seg.category.as_str() {
                                "sponsor" => "scrub-seg sponsor",
                                "selfpromo" => "scrub-seg selfpromo",
                                "interaction" => "scrub-seg interaction",
                                "intro" => "scrub-seg intro",
                                "outro" => "scrub-seg outro",
                                _ => "scrub-seg",
                            };
                            let cat_label = match seg.category.as_str() {
                                "sponsor" => "赞助广告",
                                "selfpromo" => "恰饭/推广",
                                "interaction" => "三连提醒",
                                "intro" => "片头",
                                "outro" => "片尾",
                                other => other,
                            };
                            let tip = format!(
                                "{cat_label} ({} - {})",
                                format_time(start_secs),
                                format_time(end_secs)
                            );
                            let style = move || {
                                let d = ctx.duration.get();
                                let left = if d > 0.0 {
                                    (start_secs / d * 100.0).clamp(0.0, 100.0)
                                } else {
                                    0.0
                                };
                                let right = if d > 0.0 {
                                    (end_secs / d * 100.0).clamp(left, 100.0)
                                } else {
                                    left
                                };
                                let width = (right - left).min(100.0 - left);
                                format!("left:{left:.2}%;width:{width:.2}%")
                            };
                            view! {
                                <div class=cls style=style title=tip></div>
                            }
                        }
                    />
                    <div class="scrub-fill" style:width=pct_play></div>
                    <div class="scrub-thumb" style:left=pct_play></div>
                </div>
            </div>
            <div class="dock-row">
                <div class="dock-group">
                    <button class="dock-btn ep-btn" type="button"
                            prop:disabled=move || !has_prev()
                            on:click=move |_| {
                                ctx.switch_episode(-1, lang.get_untracked(), true);
                            }
                            aria-label=move || lang.get().pick("上一集", "Previous Episode")
                            title=move || lang.get().pick("上一集", "Previous Episode")>
                        {icon("prev", true)}
                    </button>
                    <button class="dock-btn" type="button" on:click=toggle_play
                            aria-label=move || lang.get().pick("播放 / 暂停", "Play / Pause")
                            title=move || lang.get().pick("播放 / 暂停", "Play / Pause")>
                        {move || if ctx.playing.get() { icon("pause", true).into_any() } else { icon("play", true).into_any() }}
                    </button>
                    <button class="dock-btn ep-btn" type="button"
                            prop:disabled=move || !has_next()
                            on:click=move |_| {
                                ctx.switch_episode(1, lang.get_untracked(), true);
                            }
                            aria-label=move || lang.get().pick("下一集", "Next Episode")
                            title=move || lang.get().pick("下一集", "Next Episode")>
                        {icon("next", true)}
                    </button>
                    <div class="vol-wrap">
                        <button class="dock-btn" type="button" on:click=move |_| {
                            let next = !ctx.muted.get_untracked();
                            ctx.muted.set(next);
                            if let Some(v) = video_el() {
                                v.set_muted(next);
                            }
                        }>
                            {move || if ctx.muted.get() || ctx.volume.get() == 0.0 { icon("mute", true).into_any() } else { icon("volume", true).into_any() }}
                        </button>
                        <input class="vol-slider" type="range" min="0" max="1" step="0.02"
                               prop:value=move || format!("{:.2}", ctx.volume.get())
                               on:input=move |ev| {
                                   if let Ok(val) = event_target_value(&ev).parse::<f64>() {
                                       ctx.volume.set(val);
                                       ctx.muted.set(val == 0.0);
                                       set_str(VOL_KEY, &format!("{val:.2}"));
                                       if let Some(v) = video_el() {
                                           v.set_volume(val);
                                           v.set_muted(val == 0.0);
                                       }
                                   }
                               } />
                    </div>
                    <span class="time-readout">
                        <b>{move || format_time(display_time())}</b>
                        <span class="sep">"/"</span>
                        <span>{move || format_time(ctx.duration.get())}</span>
                    </span>
                </div>

                <div class="dock-group">
                    <button type="button"
                            class={move || if ctx.dm_enabled.get() { "dock-btn dm-mobile-btn active" } else { "dock-btn dm-mobile-btn" }}
                            title=move || lang.get().pick("开关弹幕", "Toggle Danmaku")
                            aria-label=move || if ctx.dm_enabled.get() { lang.get().pick("关闭弹幕", "Disable Danmaku") } else { lang.get().pick("开启弹幕", "Enable Danmaku") }
                            on:click=move |_| {
                                let next = !ctx.dm_enabled.get_untracked();
                                ctx.dm_enabled.set(next);
                                danmaku::set_enabled(next);
                            }>
                        {move || if ctx.dm_enabled.get() { icon("dm-on", false) } else { icon("dm-off", false) }}
                    </button>
                    {
                        let rate_active = move || (ctx.rate.get() - 1.0).abs() > 0.01 || ctx.rate_menu_open.get();
                        let rate_expanded = move || if ctx.rate_menu_open.get() { "true" } else { "false" };
                        let rate_label = move || {
                            let r = ctx.rate.get();
                            if (r - 1.0).abs() < 0.01 {
                                lang.get().pick("倍速", "1×").to_string()
                            } else {
                                format!("{r}×")
                            }
                        };
                        view! {
                            <button class="dock-rate-btn" type="button"
                                    class:active=rate_active
                                    aria-haspopup="menu"
                                    aria-expanded=rate_expanded
                                    aria-label=move || lang.get().pick("播放倍速", "Playback speed")
                                    title=move || lang.get().pick("播放倍速", "Playback speed")
                                    on:pointerdown=move |ev| ev.stop_propagation()
                                    on:click=move |ev| {
                                        ev.stop_propagation();
                                        ctx.rate_menu_open.update(|o| *o = !*o);
                                        ctx.wake_controls();
                                    }>
                                {rate_label}
                            </button>
                        }
                    }
                    <button class="dock-btn lock-btn" type="button"
                            title=move || lang.get().pick("锁定屏幕（防误触）", "Lock controls")
                            on:click=move |_| {
                                ctx.set_controls_locked(true, lang.get_untracked());
                            }>
                        {icon("lock", true)}
                    </button>
                    <button class="dock-btn theater-btn" type="button"
                            title=move || lang.get().pick("剧场模式", "Theater Mode")
                            on:click=move |_| {
                                let next = !ctx.theater.get_untracked();
                                ctx.theater.set(next);
                                set_str(THEATER_KEY, if next { "1" } else { "0" });
                            }>
                        {icon("theater", true)}
                    </button>
                    <button class="dock-btn" type="button"
                            aria-label=move || if ctx.web_fullscreen.get() { lang.get().pick("退出全屏", "Exit Fullscreen") } else { lang.get().pick("全屏", "Fullscreen") }
                            title=move || if ctx.web_fullscreen.get() { lang.get().pick("退出全屏", "Exit Fullscreen") } else { lang.get().pick("全屏", "Fullscreen") }
                            on:click=move |_| {
                                ctx.toggle_fullscreen();
                            }>
                        {move || if ctx.web_fullscreen.get() { icon("exitfs", true).into_any() } else { icon("fullscreen", true).into_any() }}
                    </button>
                </div>
            </div>
        </div>
    }
}

#[component]
pub fn ComposerBar(ctx: RoomCtx) -> impl IntoView {
    let lang = use_lang();
    let dm_input = RwSignal::new(String::new());
    let dm_more_open = RwSignal::new(false);

    let send_dm = move || {
        let text = dm_input.get_untracked().trim().to_string();
        if text.is_empty() {
            return;
        }
        let time_secs = video_el().map(|v| v.current_time()).unwrap_or(0.0);
        ctx.send_ws(&WsClientMsg::Danmaku {
            text,
            time_secs,
            mode: DanmakuMode::Scroll,
            color: ctx.dm_color.get_untracked(),
        });
        dm_input.set(String::new());
    };

    view! {
        <div class="card composer-bar" class:more-open=move || dm_more_open.get()>
            <div class="ctrl-row">
                <label class="switch dm-toggle-label">
                    <input type="checkbox" prop:checked=move || ctx.dm_enabled.get()
                           on:change=move |ev| {
                               let on = event_target_checked(&ev);
                               ctx.dm_enabled.set(on);
                               danmaku::set_enabled(on);
                           } />
                    <span class="track"></span>
                    <span>{move || lang.get().pick("弹幕", "Danmaku")}</span>
                </label>
                <input class="op-slider dm-extra" type="range" min="0.1" max="1" step="0.1"
                       prop:value=move || format!("{:.1}", ctx.dm_opacity.get())
                       on:input=move |ev| {
                           if let Ok(op) = event_target_value(&ev).parse::<f64>() {
                               ctx.dm_opacity.set(op);
                               danmaku::set_opacity(op);
                           }
                       } />
                <div class="swatches dm-extra">
                    {DM_COLORS.iter().map(|&c| view! {
                        <button type="button" class="swatch"
                                class:active=move || ctx.dm_color.get() == c
                                style=format!("background:{c}")
                                on:click=move |_| ctx.dm_color.set(c.to_string())></button>
                    }).collect_view()}
                </div>
                <input class="grow" id="dm-input" autocomplete="off"
                       placeholder=move || lang.get().pick("发一条弹幕…", "Send a danmaku…")
                       prop:value=move || dm_input.get()
                       on:input=move |ev| dm_input.set(event_target_value(&ev))
                       on:keydown=move |ev| {
                           if ev.key() == "Enter" {
                               ev.prevent_default();
                               send_dm();
                           }
                       } />
                <button class="btn sm primary dm-send-btn" type="button" on:click=move |_| send_dm()>
                    {icon("send", true)}
                    <span>{move || lang.get().pick("发送", "Send")}</span>
                </button>
                <button class="btn sm outline dm-more-btn" type="button"
                        aria-label=move || lang.get().pick("弹幕与音效设置", "Danmaku & audio settings")
                        on:click=move |_| dm_more_open.update(|v| *v = !*v)>
                    {icon("sliders", true)}
                </button>
                <Show when=move || {
                    ctx.playback_state.with(|st| {
                        st.media
                            .as_ref()
                            .is_some_and(|m| m.provider_kind == velvet_common::models::ProviderKind::Bilibili)
                    })
                }>
                    <label class="switch dm-extra" title=move || lang.get().pick("空降助手自动跳过广告 (BSB)", "Auto-skip sponsor segments (BSB)")>
                        <input type="checkbox" prop:checked=move || ctx.skip_sponsor.get()
                               on:change=move |ev| {
                                   let on = event_target_checked(&ev);
                                   ctx.skip_sponsor.set(on);
                                   set_str(SKIP_SPONSOR_KEY, if on { "1" } else { "0" });
                               } />
                        <span class="track"></span>
                        <span>{move || lang.get().pick("跳广告", "Skip")}</span>
                    </label>
                </Show>
                <button class="btn sm outline dm-extra" type="button" on:click=move |_| ctx.audio_open.update(|v| *v = !*v)>
                    {icon("sliders", true)}
                    <span>{move || lang.get().pick("音效", "Audio")}</span>
                </button>
            </div>
            <div class="audio-panel" hidden=move || !ctx.audio_open.get()>
                <span class="audio-label">{icon("volume", true)}<span>{move || lang.get().pick("音量增益", "Audio Gain")}</span></span>
                <input class="gain-slider" type="range" min="0" max="300"
                       prop:value=move || format!("{:.0}", ctx.audio_gain.get())
                       on:input=move |ev| {
                           if let Ok(pct) = event_target_value(&ev).parse::<f64>() {
                               ctx.audio_gain.set(pct);
                               audio::set_gain_pct(pct);
                           }
                       } />
                <span class={move || if ctx.audio_gain.get() > 100.0 { "pct boost" } else { "pct" }}>
                    {move || format!("{:.0}%", ctx.audio_gain.get())}
                </span>
                <button class="btn sm outline" type="button" on:click=move |_| {
                    audio::reset();
                    ctx.audio_gain.set(100.0);
                    ctx.audio_loudness.set(false);
                }>"100%"</button>
                <label class="switch">
                    <input type="checkbox" prop:checked=move || ctx.audio_loudness.get()
                           on:change=move |ev| {
                               let on = event_target_checked(&ev);
                               ctx.audio_loudness.set(on);
                               audio::set_loudness(on);
                           } />
                    <span class="track"></span>
                    <span>{move || lang.get().pick("响度均衡", "Loudness")}</span>
                </label>
            </div>
        </div>
    }
}

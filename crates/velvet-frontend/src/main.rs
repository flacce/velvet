mod api;
mod app;
mod audio;
mod bridge;
mod danmaku;
mod dom;
mod i18n;
mod icons;
mod lobby;
mod media_browser;
mod modals;
mod mse;
mod mse_sidx;
mod room;
mod storage;

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(app::App);
}

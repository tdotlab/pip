//! The Pip desktop shell: Tauri commands over pip-core (`pack.rs`) and
//! Builder, Pip's own agent on the person's ChatGPT plan (`builder/`).

mod builder;
mod pack;

use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(builder::Builder::default())
        .invoke_handler(tauri::generate_handler![
            pack::packs,
            pack::load_pack,
            pack::select_pack,
            pack::open_recipe,
            pack::new_pack,
            pack::setup,
            pack::choose_instance,
            pack::nexus,
            pack::plugins,
            pack::fix_load_order,
            pack::set_enabled,
            pack::mark_step,
            pack::install,
            pack::pending_recovery,
            pack::recover_pending,
            pack::play,
            pack::open_folder,
            pack::folders,
            builder::builder_status,
            builder::builder_login,
            builder::builder_cancel_login,
            builder::builder_logout,
            builder::builder_set_api_key,
            builder::builder_clear_api_key,
            builder::builder_welcomed,
            builder::builder_models,
            builder::builder_threads,
            builder::builder_thread,
            builder::builder_send,
            builder::builder_stop,
            builder::proposal_check,
            builder::proposal_peek,
            builder::proposal_accept,
            builder::proposal_discard,
            builder::proposal_set_aside,
            builder::open_url,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Pip")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                app.state::<builder::Builder>().stop();
            }
        });
}

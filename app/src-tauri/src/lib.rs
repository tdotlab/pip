//! The Pip desktop shell: Tauri commands over pip-core (`pack.rs`) and a
//! child `codex app-server` for Builder (`codex.rs`).

mod codex;
mod pack;

use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(codex::Codex::default())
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
            pack::set_enabled,
            pack::mark_step,
            pack::install,
            pack::play,
            pack::open_path,
            pack::folders,
            codex::codex_start,
            codex::codex_send,
            codex::codex_stop,
            codex::codex_context,
            codex::proposal_begin,
            codex::proposal_check,
            codex::proposal_accept,
            codex::proposal_discard,
            codex::open_url,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Pip")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                app.state::<codex::Codex>().stop();
            }
        });
}

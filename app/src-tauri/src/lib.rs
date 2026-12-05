//! The Pip desktop shell. For now it only hosts the window; the front end
//! still runs on mock data (`app/src/lib/backend.js`, `codex.js`).
//!
//! Next: Tauri commands that call pip-core for the pack, plugins and install,
//! and a child `codex app-server` whose JSON-RPC is forwarded to the window
//! for Builder.

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .run(tauri::generate_context!())
        .expect("error while running Pip");
}

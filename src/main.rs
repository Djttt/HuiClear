#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ai;
mod cache;
mod commands;
mod harness;
mod history;
mod rules;
mod safety;
mod scanner;
mod settings;
mod system;
mod walk;

fn main() {
    tauri::Builder::default()
        .manage(scanner::ScanRegistry::default())
        .manage(ai::agent::CleanupRegistry::default())
        .invoke_handler(tauri::generate_handler![
            commands::start_scan,
            commands::cancel_scan,
            commands::get_default_scan_path,
            commands::preview_trash,
            commands::delete_to_trash,
            commands::list_rules,
            commands::measure_rules,
            commands::get_settings,
            commands::update_settings,
            commands::get_history,
            commands::ai_chat,
            commands::check_ai,
            commands::agent_chat,
            commands::agent_cleanup_decision,
            commands::get_system_info,
        ])
        .run(tauri::generate_context!())
        .expect("error while running HuiClear");
}

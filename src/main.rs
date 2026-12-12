#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ai;
mod cache;
mod commands;
mod rules;
mod safety;
mod scanner;
mod walk;

fn main() {
    tauri::Builder::default()
        .manage(scanner::ScanRegistry::default())
        .invoke_handler(tauri::generate_handler![
            commands::start_scan,
            commands::cancel_scan,
            commands::get_default_scan_path,
            commands::preview_trash,
            commands::delete_to_trash,
            commands::list_rules,
            commands::measure_rules,
        ])
        .run(tauri::generate_context!())
        .expect("error while running HuiClear");
}

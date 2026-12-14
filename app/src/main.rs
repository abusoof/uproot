#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod settings;

use commands::AppState;

fn main() {
    tauri::Builder::default()
        .manage(AppState::default())
        .setup(|_| {
            let days = settings::Settings::load().backup_days;
            std::thread::spawn(move || uproot_core::backup::expire(days));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::info,
            commands::load,
            commands::icon,
            commands::measure,
            commands::open_location,
            commands::check,
            commands::close_program,
            commands::show_personal,
            commands::begin_removed,
            commands::begin,
            commands::skip_wait,
            commands::scan,
            commands::reveal_leftover,
            commands::clean,
            commands::backups,
            commands::restore_backup,
            commands::delete_backup,
            commands::get_settings,
            commands::set_settings,
        ])
        .run(tauri::generate_context!())
        .expect("Uproot could not start");
}

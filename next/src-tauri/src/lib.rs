pub mod commands;
pub mod engine;
pub mod startup_failure;

use crate::engine::runtime::initialize_engine_at;
use crate::engine::runtime::EngineState;
use crate::engine::sync_worker;
use tauri::{
    menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Manager,
};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
use tauri_plugin_window_state::{AppHandleExt, StateFlags};

/// Handle to the tray's "Pause Tracking" menu item so the label can be kept in
/// sync when tracking is paused/resumed from the UI rather than the tray.
pub struct TrayPauseItem(pub tauri::menu::MenuItem<tauri::Wry>);

/// Update the tray pause/resume label to match the current paused state.
/// No-op when the tray isn't set up (e.g. tests).
pub fn update_tray_pause_label(app: &tauri::AppHandle, paused: bool) {
    if let Some(item) = app.try_state::<TrayPauseItem>() {
        let label = if paused { "Resume Tracking" } else { "Pause Tracking" };
        let _ = item.0.set_text(label);
    }
}

/// Window-state flags: everything the plugin can persist except visibility.
///
/// `CloseRequested` hides the window to the tray rather than exiting, so
/// persisting `VISIBLE` would save `hidden` on every close and restore a window
/// that never appears on the next launch. Visibility stays under the manual
/// control in `setup()`.
pub fn window_state_flags() -> StateFlags {
    StateFlags::all() & !StateFlags::VISIBLE
}

pub fn run() {
    crate::startup_failure::install_panic_hook();
    let result = tauri::Builder::default()
        // Single-instance MUST be the first plugin registered. When a second
        // launch is attempted, this callback runs in the already-running instance
        // and brings its window forward instead of opening a duplicate.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(window_state_flags())
                .build(),
        )
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                // Save geometry before hiding: closing hides to tray instead of
                // exiting, so the plugin's save-on-exit may never run if the
                // process is killed rather than quit from the tray.
                let _ = window.app_handle().save_window_state(window_state_flags());
                let _ = window.hide();
                api.prevent_close();
            }
        })
        .setup(|app| {
            // Initialize file logging first (before engine, so all startup is logged).
            // Fall back to the app-data dir if the platform log dir can't be resolved,
            // rather than silently running with no logging at all.
            let log_dir = app
                .path()
                .app_log_dir()
                .or_else(|_| app.path().app_data_dir().map(|d| d.join("logs")));
            match log_dir {
                Ok(dir) => {
                    crate::engine::log::init_logging(&dir);
                    let _ = crate::startup_failure::LOG_DIR.set(dir);
                }
                Err(e) => eprintln!("[AniVault] could not resolve a log directory: {e}"),
            }

            // Handled here, not returned: see `startup_failure::require`.
            let database_path =
                crate::startup_failure::require(app.path().app_data_dir()).join("anivault.db");

            let state = crate::startup_failure::require(tauri::async_runtime::block_on(
                initialize_engine_at(database_path.clone(), Some(app.handle().clone())),
            ));
            sync_worker::spawn_sync_worker(&state);
            engine::library_watcher::spawn_library_scan_worker(&state);
            engine::library_watcher::spawn_library_watcher(&state);
            engine::sonarr_sync_worker::spawn_sonarr_sync_worker(&state);
            engine::anilist_pull_worker::spawn_anilist_pull_worker(&state);

            // Auto-start playback tracking on launch unless the user disabled it.
            {
                let s = state.clone();
                tauri::async_runtime::spawn(async move {
                    // One-time cleanup of any bogus window-title "paths" stored by
                    // older builds (they shadowed real mappings).
                    if let Ok(n) = s.storage.delete_pathless_file_index().await {
                        if n > 0 {
                            tracing::info!("Removed {n} bogus (pathless) file-index rows");
                        }
                    }

                    // Self-heal the Windows launch-on-startup registry entry so it
                    // always points at the exe that's actually running (repairs a
                    // stale path from a reinstall / identifier change).
                    commands::reconcile_startup_registry(&s).await;

                    use crate::engine::problems::area;
                    // Tracking is the app's main job, so an unreadable setting
                    // still starts it, but says the setting wasn't read.
                    let enabled = match s.storage.get_setting("tracking.enabled").await {
                        Ok(v) => v.map(|v| v != "false").unwrap_or(true),
                        Err(e) => {
                            // Its own area: a successful start resolves TRACKING
                            // and would otherwise wipe this straight away.
                            s.problems.report(
                                area::TRACKING_SETTING,
                                "Your tracking setting couldn't be read, so tracking was started as usual.",
                                e,
                            );
                            true
                        }
                    };
                    if enabled {
                        if let Err(e) = commands::start_tracking_inner(&s).await {
                            s.problems.report(
                                area::TRACKING,
                                "Automatic tracking couldn't be started.",
                                e,
                            );
                        }
                    }
                });
            }

            app.manage(state);

            tracing::info!("AniVault engine initialized at {}", database_path.display());

            // Build tray menu
            let show_item = MenuItemBuilder::with_id("show", "Show AniVault").build(app)?;
            let separator = PredefinedMenuItem::separator(app)?;
            let pause_item = MenuItemBuilder::with_id("pause", "Pause Tracking").build(app)?;
            let separator2 = PredefinedMenuItem::separator(app)?;
            let quit_item = MenuItemBuilder::with_id("quit", "Quit").build(app)?;

            let menu = MenuBuilder::new(app)
                .item(&show_item)
                .item(&separator)
                .item(&pause_item)
                .item(&separator2)
                .item(&quit_item)
                .build()?;

            // Expose the pause item so UI-driven toggles can update its label too.
            app.manage(TrayPauseItem(pause_item.clone()));

            let _tray = TrayIconBuilder::new()
                // Crisp 32px tray icon (extracted from the multi-size icon.ico).
                // Using the full-size PNG here made Windows downscale it to tray
                // size on the fly, which looked pixelated.
                .icon(tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png")).unwrap())
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(move |app, event| {
                    let id = event.id().as_ref();
                    match id {
                        "show" => {
                            if let Some(window) = app.get_webview_window("main") {
                                let _ = window.show();
                                let _ = window.set_focus();
                            }
                        }
                        "pause" => {
                            let state = app.state::<EngineState>();
                            let current = state
                                .tracking_paused
                                .load(std::sync::atomic::Ordering::Relaxed);
                            state
                                .tracking_paused
                                .store(!current, std::sync::atomic::Ordering::Relaxed);
                            update_tray_pause_label(app, !current);
                        }
                        "quit" => {
                            // Not `blocking_show`: this runs on the main thread, which
                            // the dialog itself needs.
                            let handle = app.clone();
                            app.dialog()
                                .message("Quit AniVault? Tracking will stop.")
                                .title("Quit AniVault")
                                .buttons(MessageDialogButtons::OkCancelCustom(
                                    "Quit".into(),
                                    "Cancel".into(),
                                ))
                                .show(move |confirmed| {
                                    if confirmed {
                                        handle.exit(0);
                                    }
                                });
                        }
                        _ => {}
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                })
                .build(app)?;

            // Show the main window unless launched with --minimized (start in tray).
            // The window is created hidden (visible: false) to avoid a flash.
            let start_minimized = std::env::args().any(|a| a == "--minimized");
            if !start_minimized {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }

            crate::startup_failure::mark_started();
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::backup_database,
            commands::continue_watching,
            commands::confirm_identification,
            commands::connect_anilist_oauth,
            commands::connect_sonarr,
            commands::delete_setting,
            commands::disconnect_anilist,
            commands::disconnect_sonarr,
            commands::discover_v1_data,
            commands::drain_engine_events,
            commands::export_database,
            commands::fetch_anime_detail,
            commands::get_anilist_connection_status,
            commands::get_anime_relations,
            commands::get_calendar,
            commands::get_collection,
            commands::get_statistics,
            commands::get_engine_status,
            commands::check_for_update,
            commands::get_episode_files,
            commands::get_episode_files_bulk,
            commands::get_future_anime,
            commands::get_ready_to_watch,
            commands::get_season_anime,
            commands::diff_season,
            commands::search_sonarr_episode,
            commands::get_sonarr_coverage,
            commands::get_sonarr_coverage_for,
            commands::lookup_sonarr_candidates,
            commands::lookup_sonarr_by_tvdb,
            commands::link_sonarr_coverage,
            commands::ignore_sonarr_coverage,
            commands::unignore_sonarr_coverage,
            commands::add_to_sonarr,
            commands::list_sonarr_tags,
            commands::get_launch_on_startup,
            commands::get_library_folders,
            commands::get_library_ids,
            commands::get_library_stats,
            commands::get_series_disk_size,
            commands::get_status_change_preview,
            commands::set_sonarr_monitored,
            commands::remove_from_sonarr,
            commands::delete_anime_files,
            commands::get_session_state,
            commands::get_sonarr_availability,
            commands::get_unmonitored_anime_ids,
            commands::get_sonarr_status,
            commands::get_setting,
            commands::get_ui_prefs,
            commands::get_background_problems,
            commands::refresh_calendar,
            commands::import_ui_prefs,
            commands::get_sync_status,
            commands::get_anilist_token_invalid,
            commands::retry_blocked_sync,
            commands::get_tracking_status,
            commands::get_watch_history,
            commands::identify_file,
            commands::import_sonarr_series,
            commands::list_sonarr_series,
            commands::import_anilist_library,
            commands::import_database,
            commands::list_known_files,
            commands::set_known_file_ignored,
            commands::delete_known_file,
            commands::set_known_file_mapping,
            commands::set_known_file_mappings,
            commands::set_known_files_ignored,
            commands::delete_known_files,
            commands::unmap_known_files,
            commands::restore_unmapped_files,
            commands::list_backups,
            commands::get_download_queue,
            commands::track_as,
            commands::find_unlisted_show,
            commands::dismiss_unlisted_show,
            commands::notify_unlisted_show,
            commands::pick_folder,
            commands::export_database_to_file,
            commands::import_database_from_file,
            commands::map_folder_to_anime,
            commands::import_anilist_anime,
            commands::deep_match_via_anilist,
            commands::delete_anime,
            commands::get_next_airing,
            commands::list_recent_history,
            commands::open_episode_file,
            commands::open_containing_folder,
            commands::mark_episode_watched,
            commands::preview_migration,
            commands::remap_sonarr,
            commands::rematch_unmapped_files,
            commands::repair_anime_file_mappings,
            commands::rescan_anime_files,
            commands::restore_database,
            commands::run_migration,
            commands::scan_library_folders,
            commands::search_anime,
            commands::search_library,
            commands::set_launch_on_startup,
            commands::get_start_in_tray,
            commands::set_start_in_tray,
            commands::get_up_next,
            commands::notify_up_next,
            commands::set_library_folders,
            commands::set_setting,
            commands::set_ui_pref,
            commands::start_tracking,
            commands::stop_tracking,
            commands::set_tracking_enabled,
            commands::store_anilist_token,
            commands::test_sonarr_connection,
            commands::toggle_pause_tracking,
            commands::trigger_sync,
            commands::update_list_entry,
        ])
        .run(tauri::generate_context!());
    // `run` returns an error only when the app can't be built at all (setup
    // failures panic instead and are handled in `setup` and the panic hook).
    if let Err(error) = result {
        crate::startup_failure::report(&error.to_string());
        std::process::exit(1);
    }
}

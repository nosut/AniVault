use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::watch;

use crate::engine::anilist::auth;
use crate::engine::anilist::client::AniListClient;
use crate::engine::anilist::import::ImportReport;
use crate::engine::anilist::oauth;
use crate::engine::events::EngineEvent;
use crate::engine::library_scanner;
use crate::engine::matcher::{
    confirm_identification as matcher_confirm, recognize_file, RecognitionResult,
};
use crate::engine::migration::{
    backup, discovery, importer, DuplicateStrategy, MigrationReport, V1DataPaths,
};
use crate::engine::runtime::EngineState;
use crate::engine::sonarr::client::SonarrClient;
use crate::engine::storage::{
    AnimeStats, ContinueWatchingRow, FileIndexRow, LibraryRow, LibraryStats, MappingSource,
    WatchHistoryFullRow, WatchHistoryRow,
};
use crate::engine::tracker::run_tracking_loop;
use tauri_plugin_notification::NotificationExt;

#[derive(Debug, serde::Serialize)]
pub struct SyncStatus {
    pub pending: i64,
    pub failed: i64,
    pub blocked: i64,
    pub last_sync_at: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SyncResult {
    pub processed: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct EngineStatus {
    pub ok: bool,
    pub database: String,
    pub database_path: String,
    pub migration_count: i64,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct AnimeDetailResponse {
    pub anime_id: i64,
    pub titles_json: String,
    pub episode_count: Option<i32>,
    pub image_url: Option<String>,
    pub synopsis: Option<String>,
    pub anime_status: Option<String>,
    pub last_modified: i64,
    pub list_status: Option<String>,
    pub watched_episodes: Option<i32>,
    pub score: Option<i32>,
    pub notes: Option<String>,
    pub local_updated: Option<i64>,
    pub remote_updated: Option<i64>,
    pub tracker_id: Option<String>,
    pub recent_history: Vec<WatchHistoryRow>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionState {
    pub paused: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SonarrStatus {
    pub connected: bool,
    pub series_count: i64,
    pub mapped_count: i64,
    pub last_sync_at: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SonarrAvailabilityResponse {
    pub sonarr_id: i64,
    pub sonarr_title: String,
    pub monitored: bool,
    pub episode_count: i32,
    pub episode_file_count: i32,
    pub next_airing: Option<i64>,
    pub path: Option<String>,
    pub season_count: i32,
    pub sonarr_status: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct UpNext {
    pub anime_id: i64,
    pub title: String,
    pub image_url: Option<String>,
    pub episode: i32,
    pub file_path: String,
}

fn command_error(error: anyhow::Error) -> String {
    error.to_string()
}

fn unix_now() -> Result<i64, String> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| error.to_string())?;
    Ok(duration.as_secs() as i64)
}

pub fn unix_now_inner() -> anyhow::Result<i64> {
    unix_now().map_err(|e| anyhow::anyhow!(e))
}

pub async fn store_anilist_token_inner(token: &str, state: &EngineState) -> anyhow::Result<()> {
    // Validate token before storing
    let client = AniListClient::new(token.to_string());
    client.fetch_user_list(None).await.map_err(|e| {
        anyhow::anyhow!(
            "Invalid AniList token. Make sure you copied the Access Token (not the Client ID) from https://anilist.co/settings/developer. Error: {}",
            e
        )
    })?;

    finish_anilist_connect(state, token).await
}

pub async fn connect_anilist_oauth_inner(
    client_id: String,
    client_secret: String,
    state: &EngineState,
) -> anyhow::Result<()> {
    // Start OAuth flow
    let token = oauth::start_oauth_flow(&client_id, &client_secret).await?;

    // Store credentials and token
    auth::store_client_credentials(&state.storage, &client_id, &client_secret).await?;
    finish_anilist_connect(state, &token).await?;

    Ok(())
}

/// Save a login that AniList accepted. After being disconnected, the library
/// and that account's list haven't been compared yet: changes made meanwhile
/// were never sent, and it may be another account.
pub async fn finish_anilist_connect(state: &EngineState, token: &str) -> anyhow::Result<()> {
    if !auth::token_stored(&state.storage).await? {
        state.storage.mark_all_not_compared().await?;
        state.storage.delete_setting(FIRST_CHECK_DONE_KEY).await?;
    }
    auth::store_token(&state.storage, token).await
}

pub async fn disconnect_anilist_inner(state: &EngineState) -> anyhow::Result<()> {
    auth::delete_token(&state.storage).await?;
    state.storage.delete_tracker_mappings("anilist").await?;
    // Queued rows would push stale state to whichever account connects next.
    state.storage.delete_sync_rows_for_service("anilist").await?;
    Ok(())
}

/// The Import Library button: brings in everything on the list, shows removed
/// from AniVault included.
pub async fn import_anilist_library_inner(state: &EngineState) -> anyhow::Result<ImportReport> {
    let report = read_anilist_library(state, false).await?;
    state.storage.delete_setting(crate::engine::anilist::import::REMOVED_SHOWS_KEY).await?;
    state.storage.set_setting(FIRST_CHECK_DONE_KEY, "true", unix_now_inner()?).await?;
    state.problems.resolve(crate::engine::problems::area::ANILIST_PULL);
    Ok(report)
}

/// The automatic check: leaves out shows the user removed.
pub async fn pull_anilist_library(state: &EngineState) -> anyhow::Result<ImportReport> {
    read_anilist_library(state, true).await
}

/// Set once AniVault knows which shows are deliberately not in the library.
const FIRST_CHECK_DONE_KEY: &str = "anilist.first_check_done";

/// The merge of the automatic check. Removals weren't remembered before this
/// existed, so the first check of a library already in use can't tell a show
/// that was removed from one added on the website: it adds neither and counts
/// them all as removed. Import Library brings them in.
pub async fn pull_with(state: &EngineState, client: &AniListClient) -> anyhow::Result<ImportReport> {
    let storage = &state.storage;
    let first = storage.get_setting(FIRST_CHECK_DONE_KEY).await?.is_none() && !storage.all_library_ids().await?.is_empty();
    use crate::engine::anilist::import::{Unlisted, REMOVED_SHOWS_KEY};
    let unlisted = if first { Unlisted::LeaveOut } else { Unlisted::AddUnlessRemoved };
    let report = crate::engine::anilist::import::import_library_except(client, storage, unlisted).await?;
    let now = unix_now_inner()?;
    if first {
        let mut removed = removed_shows(state).await?;
        removed.extend(&report.left_out);
        storage.set_setting(REMOVED_SHOWS_KEY, &serde_json::to_string(&removed)?, now).await?;
    }
    storage.set_setting(FIRST_CHECK_DONE_KEY, "true", now).await?;
    Ok(report)
}

async fn read_anilist_library(state: &EngineState, automatic: bool) -> anyhow::Result<ImportReport> {
    let token = auth::load_token(&state.storage)
        .await?
        .ok_or_else(|| anyhow::anyhow!("not connected"))?;
    let client = AniListClient::new(token);
    // Send what is waiting first, then keep pushes out while the list is read
    // and merged. A failed push only leaves its shows out of the merge.
    let _ = crate::engine::sync_worker::drain_and_report(state).await;
    let _pass = state.sync_lock.lock().await;
    let result = if automatic {
        pull_with(state, &client).await
    } else {
        crate::engine::anilist::import::import_library(&client, &state.storage).await
    };
    if let Err(err) = &result {
        if crate::engine::sync_worker::is_token_error(err) {
            auth::mark_token_invalid(&state.storage).await?;
            anyhow::bail!("AniList rejected the saved login. Reconnect AniList in Settings.");
        }
    }
    result
}

pub async fn get_anilist_connection_status_inner(state: &EngineState) -> anyhow::Result<bool> {
    auth::is_connected(&state.storage).await
}

/// True when AniList rejected the stored token, so the UI can ask to reconnect.
pub async fn get_anilist_token_invalid_inner(state: &EngineState) -> anyhow::Result<bool> {
    auth::is_token_invalid(&state.storage).await
}

/// Put blocked AniList sync rows back in the queue. Returns how many were reset.
pub async fn retry_blocked_sync_inner(state: &EngineState) -> anyhow::Result<u64> {
    state.storage.reset_blocked_sync_rows("anilist").await
}

pub async fn get_sync_status_inner(state: &EngineState) -> anyhow::Result<SyncStatus> {
    let (pending, failed, blocked) = state.storage.sync_status_counts("anilist").await?;
    let last_sync_at = state
        .storage
        .get_setting("anilist.last_sync_at")
        .await?
        .and_then(|v| v.parse::<i64>().ok());
    Ok(SyncStatus {
        pending,
        failed,
        blocked,
        last_sync_at,
    })
}

pub async fn get_engine_status_inner(state: &EngineState) -> Result<EngineStatus, String> {
    let migration_count = state
        .storage
        .migration_count()
        .await
        .map_err(command_error)?;

    Ok(EngineStatus {
        ok: true,
        database: "ready".to_string(),
        database_path: state.database_path.to_string_lossy().to_string(),
        migration_count,
    })
}

pub async fn get_setting_inner(
    key: &str,
    state: &EngineState,
) -> Result<Option<serde_json::Value>, String> {
    let Some(value_json) = state
        .storage
        .get_setting(key)
        .await
        .map_err(command_error)?
    else {
        return Ok(None);
    };
    let value = serde_json::from_str(&value_json).map_err(|error| error.to_string())?;
    Ok(Some(value))
}

pub async fn set_setting_inner(
    key: &str,
    value: serde_json::Value,
    state: &EngineState,
) -> Result<(), String> {
    let value_json = serde_json::to_string(&value).map_err(|error| error.to_string())?;
    state
        .storage
        .set_setting(key, &value_json, unix_now()?)
        .await
        .map_err(command_error)
}

pub async fn delete_setting_inner(key: &str, state: &EngineState) -> Result<bool, String> {
    state
        .storage
        .delete_setting(key)
        .await
        .map_err(command_error)
}

/// Frontend view preferences (tabs, sorts, layout) live under this prefix in
/// the settings table rather than in WebView2 localStorage, whose LevelDB can
/// corrupt and silently drop every later write.
const UI_PREF_PREFIX: &str = "ui.";
/// Set once the old localStorage values have been copied in, so the import
/// runs a single time even if the user later clears every preference.
const UI_PREFS_IMPORTED_KEY: &str = "ui_prefs.imported";

#[derive(Debug, serde::Serialize)]
pub struct UiPrefs {
    pub prefs: std::collections::HashMap<String, String>,
    pub imported: bool,
}

pub async fn get_ui_prefs_inner(state: &EngineState) -> Result<UiPrefs, String> {
    let rows = state
        .storage
        .settings_with_prefix(UI_PREF_PREFIX)
        .await
        .map_err(command_error)?;
    let mut prefs = std::collections::HashMap::with_capacity(rows.len());
    for (key, value_json) in rows {
        let value: String = serde_json::from_str(&value_json).map_err(|error| error.to_string())?;
        prefs.insert(key[UI_PREF_PREFIX.len()..].to_string(), value);
    }
    let imported = state
        .storage
        .get_setting(UI_PREFS_IMPORTED_KEY)
        .await
        .map_err(command_error)?
        .is_some();
    Ok(UiPrefs { prefs, imported })
}

/// Store one preference, or remove it when `value` is None.
pub async fn set_ui_pref_inner(
    key: &str,
    value: Option<String>,
    state: &EngineState,
) -> Result<(), String> {
    let full_key = format!("{UI_PREF_PREFIX}{key}");
    match value {
        Some(value) => set_setting_inner(&full_key, serde_json::Value::String(value), state).await,
        None => delete_setting_inner(&full_key, state).await.map(|_| ()),
    }
}

/// One-time copy of the old localStorage preferences. Values already in the
/// database are kept, and the imported marker is written in the same
/// transaction so a failed import is retried on the next launch.
pub async fn import_ui_prefs_inner(
    prefs: std::collections::HashMap<String, String>,
    state: &EngineState,
) -> Result<(), String> {
    let mut entries = Vec::with_capacity(prefs.len() + 1);
    for (key, value) in prefs {
        let value_json = serde_json::to_string(&value).map_err(|error| error.to_string())?;
        entries.push((format!("{UI_PREF_PREFIX}{key}"), value_json));
    }
    entries.push((UI_PREFS_IMPORTED_KEY.to_string(), "true".to_string()));
    state
        .storage
        .insert_settings_if_absent(&entries, unix_now()?)
        .await
        .map_err(command_error)
}

pub async fn get_session_state_inner(state: &EngineState) -> anyhow::Result<SessionState> {
    Ok(SessionState {
        paused: state
            .tracking_paused
            .load(std::sync::atomic::Ordering::Relaxed),
    })
}

pub async fn toggle_pause_tracking_inner(state: &EngineState) -> anyhow::Result<SessionState> {
    let current = state
        .tracking_paused
        .load(std::sync::atomic::Ordering::Relaxed);
    state
        .tracking_paused
        .store(!current, std::sync::atomic::Ordering::Relaxed);
    Ok(SessionState { paused: !current })
}

pub async fn get_launch_on_startup_inner(state: &EngineState) -> anyhow::Result<bool> {
    let val: Option<String> = state
        .storage
        .get_setting("startup.launch_on_startup")
        .await?;
    match val {
        Some(s) => {
            let v: serde_json::Value = serde_json::from_str(&s)?;
            Ok(v.as_bool().unwrap_or(false))
        }
        None => Ok(false),
    }
}

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE_NAME: &str = "AniVault";

/// The value the HKCU Run entry should hold, or `None` when the entry should be
/// absent. When `start_in_tray` is set the app launches with `--minimized` so
/// autostart goes straight to the tray. Pure so the toggle path and the
/// launch-time reconcile share one source of truth and it can be unit-tested
/// without touching the registry.
pub fn desired_run_value(enabled: bool, start_in_tray: bool, exe_path: &str) -> Option<String> {
    if !enabled {
        return None;
    }
    Some(if start_in_tray {
        format!("\"{exe_path}\" --minimized")
    } else {
        format!("\"{exe_path}\"")
    })
}

/// Write (`Some`) or remove (`None`) the AniVault HKCU Run entry via `reg`.
/// `CREATE_NO_WINDOW`: release builds are GUI-subsystem, so a console child
/// would otherwise flash a console window on screen.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn write_run_key(value: Option<&str>) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    match value {
        Some(v) => {
            let output = std::process::Command::new("reg")
                .creation_flags(CREATE_NO_WINDOW)
                .args([
                    "add",
                    RUN_KEY,
                    "/v",
                    RUN_VALUE_NAME,
                    "/t",
                    "REG_SZ",
                    "/d",
                    v,
                    "/f",
                ])
                .output()?;
            if !output.status.success() {
                anyhow::bail!("Could not write the startup entry: {}", reg_error(&output));
            }
        }
        None => {
            let output = std::process::Command::new("reg")
                .creation_flags(CREATE_NO_WINDOW)
                .args(["delete", RUN_KEY, "/v", RUN_VALUE_NAME, "/f"])
                .output()?;
            // Deleting an absent value also fails, and that's fine. Only a
            // value that is still there afterwards is a real failure: the
            // toggle would read Off while Windows keeps starting AniVault.
            if !output.status.success() && run_value_exists()? {
                anyhow::bail!("Could not remove the startup entry: {}", reg_error(&output));
            }
        }
    }
    Ok(())
}

fn run_value_exists() -> anyhow::Result<bool> {
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new("reg")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["query", RUN_KEY, "/v", RUN_VALUE_NAME])
        .output()?;
    Ok(output.status.success())
}

/// What `reg` said went wrong, for the error details.
fn reg_error(output: &std::process::Output) -> String {
    let text = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if text.is_empty() {
        format!("reg exited with {}", output.status)
    } else {
        text
    }
}

/// Write (or remove) the HKCU Run registry entry to match the requested state,
/// pointing at the current exe.
fn apply_startup_registry(
    enabled: bool,
    start_in_tray: bool,
    state: &EngineState,
) -> anyhow::Result<()> {
    // Only touch the registry when a real Tauri app handle exists (not in tests).
    if state.app_handle.is_none() {
        return Ok(());
    }
    let exe_path = std::env::current_exe()?.to_string_lossy().to_string();
    write_run_key(desired_run_value(enabled, start_in_tray, &exe_path).as_deref())?;
    state.problems.resolve(crate::engine::problems::area::STARTUP_ENTRY);
    Ok(())
}

/// Reconcile the HKCU Run entry with the persisted launch-on-startup setting on
/// every launch. This self-heals a stale exe path left by a reinstall, an app
/// move, or a bundle-identifier change — the entry is always rewritten to point
/// at the exe that is actually running. Best-effort: logs and swallows errors so
/// a registry hiccup never blocks startup. No-op when the feature is disabled
/// (the toggle already removed the entry) or in headless/test contexts.
pub async fn reconcile_startup_registry(state: &EngineState) {
    if state.app_handle.is_none() {
        return;
    }
    if !get_launch_on_startup_inner(state).await.unwrap_or(false) {
        return;
    }
    let start_in_tray = get_start_in_tray_inner(state).await.unwrap_or(false);
    let exe_path = match std::env::current_exe() {
        Ok(p) => p.to_string_lossy().to_string(),
        Err(e) => {
            tracing::warn!("startup reconcile: cannot resolve current exe: {e}");
            return;
        }
    };
    use crate::engine::problems::area;
    match write_run_key(desired_run_value(true, start_in_tray, &exe_path).as_deref()) {
        Ok(()) => {
            tracing::info!("launch-on-startup reconciled to {exe_path}");
            state.problems.resolve(area::STARTUP_ENTRY);
        }
        // Still best-effort for startup, but no longer only in the log: the
        // user believes AniVault starts with Windows.
        Err(e) => state.problems.report(
            area::STARTUP_ENTRY,
            "AniVault couldn't update its Windows startup entry, so it may not start with Windows.",
            e,
        ),
    }
}

pub async fn set_launch_on_startup_inner(enabled: bool, state: &EngineState) -> anyhow::Result<()> {
    let value_json = serde_json::to_string(&serde_json::Value::Bool(enabled))?;
    state
        .storage
        .set_setting("startup.launch_on_startup", &value_json, unix_now_inner()?)
        .await?;
    let tray = get_start_in_tray_inner(state).await?;
    apply_startup_registry(enabled, tray, state)
}

pub async fn get_start_in_tray_inner(state: &EngineState) -> anyhow::Result<bool> {
    let val: Option<String> = state.storage.get_setting("startup.start_in_tray").await?;
    match val {
        Some(s) => Ok(serde_json::from_str::<serde_json::Value>(&s)?
            .as_bool()
            .unwrap_or(false)),
        None => Ok(false),
    }
}

pub async fn set_start_in_tray_inner(enabled: bool, state: &EngineState) -> anyhow::Result<()> {
    let value_json = serde_json::to_string(&serde_json::Value::Bool(enabled))?;
    state
        .storage
        .set_setting("startup.start_in_tray", &value_json, unix_now_inner()?)
        .await?;
    // Re-apply the registry so the --minimized flag matches, if autostart is on.
    let launch = get_launch_on_startup_inner(state).await?;
    apply_startup_registry(launch, enabled, state)
}

pub async fn drain_engine_events_inner(state: &EngineState) -> Result<Vec<EngineEvent>, String> {
    Ok(state.events.drain())
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TrackingStatus {
    pub active: bool,
    pub watching: Option<crate::engine::runtime::ActivePlaybackPub>,
}

pub async fn start_tracking_inner(state: &EngineState) -> Result<TrackingStatus, String> {
    let result = start_tracking_unreported(state).await;
    if result.is_ok() {
        state.problems.resolve(crate::engine::problems::area::TRACKING);
    }
    result
}

async fn start_tracking_unreported(state: &EngineState) -> Result<TrackingStatus, String> {
    let mut ctrl = state.tracking.lock().map_err(|e| e.to_string())?;
    if ctrl.active {
        return Ok(TrackingStatus {
            active: true,
            watching: ctrl.watching.clone(),
        });
    }

    let (tx, rx) = watch::channel(false);
    ctrl.cancel_tx = Some(tx);
    ctrl.active = true;
    ctrl.generation += 1;
    let generation = ctrl.generation;

    let state_clone = state.clone();
    tokio::spawn(async move {
        run_tracking_loop(state_clone, 2000, rx, generation).await;
    });

    Ok(TrackingStatus {
        active: true,
        watching: ctrl.watching.clone(),
    })
}

pub async fn stop_tracking_inner(state: &EngineState) -> Result<TrackingStatus, String> {
    let mut ctrl = state.tracking.lock().map_err(|e| e.to_string())?;
    if let Some(tx) = ctrl.cancel_tx.take() {
        let _ = tx.send(true);
    }
    ctrl.active = false;
    ctrl.watching = None;

    Ok(TrackingStatus {
        active: false,
        watching: None,
    })
}

/// Persist the "Enable tracking" setting and apply it now: start or stop the
/// tracking loop to match, so the toggle takes effect without a restart.
pub async fn set_tracking_enabled_inner(
    enabled: bool,
    state: &EngineState,
) -> Result<TrackingStatus, String> {
    set_setting_inner("tracking.enabled", serde_json::json!(enabled), state).await?;
    // Saved again, so an earlier unreadable value no longer matters.
    state.problems.resolve(crate::engine::problems::area::TRACKING_SETTING);
    if enabled {
        start_tracking_inner(state).await
    } else {
        stop_tracking_inner(state).await
    }
}

pub async fn get_tracking_status_inner(state: &EngineState) -> Result<TrackingStatus, String> {
    let ctrl = state.tracking.lock().map_err(|e| e.to_string())?;
    Ok(TrackingStatus {
        active: ctrl.active,
        watching: ctrl.watching.clone(),
    })
}

pub async fn mark_episode_watched_inner(
    anime_id: i64,
    episode: i32,
    state: &EngineState,
) -> Result<(), String> {
    let old_status = state.list_status(anime_id).await;
    state
        .storage
        .append_watch_history(
            anime_id,
            episode,
            None,
            Some("manual"),
            "manual",
            unix_now()?,
        )
        .await
        .map_err(command_error)?;

    // Progress only: marking an earlier episode of a completed show must not
    // flip it back to "watching".
    state
        .storage
        .bump_list_entry_progress(anime_id, episode, unix_now()?)
        .await
        .map_err(command_error)?;

    // Auto-complete if the last episode is now watched. Progress is already
    // saved, so a failure here is reported, not hidden: the show would sit at
    // 12/12 as Watching.
    state
        .storage
        .auto_complete_if_capped(anime_id)
        .await
        .map_err(|e| format!("Your progress was saved, but the show couldn't be marked Completed: {e}"))?;
    state.announce_status_change(anime_id, old_status).await;

    // Push status + progress back to AniList (best-effort, queued), mirroring
    // the auto-detect path. After the auto-complete above so the queued status
    // is the final one.
    crate::engine::sync_worker::enqueue_anilist_sync(state, anime_id).await;

    state.events.publish(EngineEvent::ProgressAdvanced {
        anime_id,
        old_episode: episode.saturating_sub(1),
        new_episode: episode,
        source: "manual".to_string(),
    });

    if !state
        .tracking_paused
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        if let Some(ref handle) = state.app_handle {
            let title = state
                .storage
                .anime_detail(anime_id)
                .await
                .map(|d| {
                    serde_json::from_str::<serde_json::Value>(&d.titles_json)
                        .ok()
                        .and_then(|v| v.get("romaji").and_then(|r| r.as_str()).map(String::from))
                        .unwrap_or_else(|| format!("Anime #{}", anime_id))
                })
                .unwrap_or_else(|_| format!("Anime #{}", anime_id));

            let _ = handle
                .notification()
                .builder()
                .title(title)
                .body(format!("Episode {} watched", episode))
                .show();
        }
    }

    Ok(())
}

pub async fn list_recent_history_inner(
    limit: i64,
    state: &EngineState,
) -> Result<Vec<WatchHistoryRow>, String> {
    state
        .storage
        .list_recent_watch_history(limit)
        .await
        .map_err(command_error)
}

// Recognition commands

pub async fn identify_file_inner(
    file_path: &str,
    window_title: Option<&str>,
    state: &EngineState,
) -> Result<RecognitionResult, String> {
    recognize_file(file_path, window_title, &state.storage)
        .await
        .map_err(command_error)
}

pub async fn confirm_identification_inner(
    file_path: &str,
    anime_id: i64,
    episode: i32,
    state: &EngineState,
) -> Result<(), String> {
    matcher_confirm(state, file_path, anime_id, episode)
        .await
        .map_err(command_error)
}

pub async fn list_known_files_inner(
    limit: i64,
    state: &EngineState,
) -> Result<Vec<crate::engine::storage::KnownFileRow>, String> {
    state
        .storage
        .list_known_files(limit, 0)
        .await
        .map_err(command_error)
}

pub async fn rematch_unmapped_files_inner(state: &EngineState) -> anyhow::Result<usize> {
    let files = state.storage.list_file_index(100_000, 0).await?;
    let mut rematched = 0usize;
    let now = unix_now_inner()?;

    for file in &files {
        if file.ignored || file.anime_id.is_some() {
            continue;
        }

        let path = std::path::Path::new(&file.file_path);
        let matched = crate::engine::library_scanner::match_file(&state.storage, path).await?;
        let episode = matched.episode.unwrap_or(file.episode.unwrap_or(0));

        // Only write when something actually changed, to avoid needless churn.
        if matched.anime_id != file.anime_id || matched.confidence != file.confidence {
            state
                .storage
                .upsert_file_index(
                    &file.file_path,
                    matched.anime_id,
                    episode,
                    matched.confidence,
                    matched.mapping_source,
                    now,
                )
                .await?;
        }

        if matched.anime_id.is_some() {
            rematched += 1;
        }
    }

    Ok(rematched)
}

#[tauri::command]
pub async fn rematch_unmapped_files(state: tauri::State<'_, EngineState>) -> Result<usize, String> {
    rematch_unmapped_files_inner(&state)
        .await
        .map_err(command_error)
}

// ── Library command inner functions ─────────────────────────────────────────

pub async fn search_library_inner(
    query: String,
    status_filter: Option<String>,
    limit: i64,
    offset: i64,
    state: &EngineState,
) -> anyhow::Result<Vec<LibraryRow>> {
    state
        .storage
        .search_library(&query, status_filter.as_deref(), limit, offset)
        .await
}

pub async fn get_library_stats_inner(state: &EngineState) -> anyhow::Result<LibraryStats> {
    state.storage.library_stats().await
}

pub async fn get_library_ids_inner(state: &EngineState) -> anyhow::Result<Vec<i64>> {
    state.storage.all_library_ids().await
}

/// Fetch a single anime's metadata from AniList by id and upsert it into the
/// local `anime` table. Shared by detail auto-import and the file manager's
/// "search AniList" mapping flow. Errors if AniList isn't connected or the id
/// isn't found.
pub async fn import_anime_from_anilist(state: &EngineState, anime_id: i64) -> anyhow::Result<()> {
    let token = crate::engine::anilist::auth::load_token(&state.storage)
        .await?
        .ok_or_else(|| anyhow::anyhow!("not connected to AniList"))?;
    let client = crate::engine::anilist::client::AniListClient::new(token);
    let query_str = format!(
        "query {{ Media(id: {}, type: ANIME) {{ id title {{ romaji english native }} synonyms episodes type status coverImage {{ large }} description season seasonYear }} }}",
        anime_id
    );
    let raw = client
        .query::<serde_json::Value>(&query_str, serde_json::json!({}))
        .await?;
    let media = raw
        .get("data")
        .and_then(|d| d.get("Media"))
        .filter(|m| !m.is_null())
        .ok_or_else(|| anyhow::anyhow!("anime #{anime_id} not found on AniList"))?;

    let title = media.get("title");
    let titles_json = serde_json::json!({
        "romaji": title.and_then(|t| t.get("romaji")).and_then(|r| r.as_str()).unwrap_or(""),
        "english": title.and_then(|t| t.get("english")).and_then(|e| e.as_str()),
        "japanese": title.and_then(|t| t.get("native")).and_then(|n| n.as_str()),
        "synonyms": media.get("synonyms").cloned().unwrap_or_else(|| serde_json::json!([])),
    })
    .to_string();
    let ep_count = media.get("episodes").and_then(|e| e.as_i64()).unwrap_or(0) as i32;
    let image_url = media
        .get("coverImage")
        .and_then(|c| c.get("large"))
        .and_then(|l| l.as_str());
    let synopsis = media.get("description").and_then(|d| d.as_str());
    let anime_type = media.get("type").and_then(|t| t.as_str());
    let anime_status = media.get("status").and_then(|s| s.as_str());
    let season = media.get("season").and_then(|s| s.as_str());
    let season_year = media
        .get("seasonYear")
        .and_then(|y| y.as_i64())
        .map(|y| y as i32);
    let now = unix_now_inner()?;

    state
        .storage
        .upsert_anime_full(
            anime_id,
            &titles_json,
            ep_count,
            image_url,
            synopsis,
            anime_type,
            anime_status,
            now,
        )
        .await?;
    state
        .storage
        .set_anime_season(anime_id, season, season_year)
        .await?;
    Ok(())
}

/// Whether to look up a missing synopsis now. Notes the attempt; the same show
/// is left alone for ten minutes after it.
fn synopsis_lookup_due(state: &EngineState, anime_id: i64) -> bool {
    let mut tried = state.synopsis_tried.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    if tried.get(&anime_id).is_some_and(|t| now.duration_since(*t).as_secs() < 600) {
        return false;
    }
    tried.insert(anime_id, now);
    true
}

/// Run `work` on its own task, waiting at most `limit` for it. Work that takes
/// longer still finishes; only the waiting stops.
async fn within<T: Send + 'static>(
    limit: std::time::Duration,
    work: impl std::future::Future<Output = T> + Send + 'static,
) -> Option<T> {
    tokio::time::timeout(limit, tokio::spawn(work)).await.ok()?.ok()
}

pub async fn fetch_anime_detail_inner(
    anime_id: i64,
    state: &EngineState,
) -> anyhow::Result<AnimeDetailResponse> {
    let mut detail = match state.storage.anime_detail(anime_id).await {
        Ok(d) => d,
        // Not stored locally yet (e.g. opened from Search or Seasons): fetch it
        // from AniList, and if that fails, say why (offline, not signed in)
        // rather than reporting the missing row.
        Err(_) if state.storage.fetch_anime(anime_id).await?.is_none() => {
            import_anime_from_anilist(state, anime_id).await?;
            state.storage.anime_detail(anime_id).await?
        }
        Err(e) => return Err(e),
    };

    // Backfill a missing synopsis from AniList. Shows imported via the fast
    // bulk-match path have no description (the search endpoint doesn't return
    // one); fetch it on first detail view. Best-effort — stays empty if offline.
    // A slow or rate-limited AniList must not hold up local data: after a short
    // wait the lookup carries on by itself and shows on the next visit.
    if detail.synopsis.as_deref().unwrap_or("").trim().is_empty() && synopsis_lookup_due(state, anime_id) {
        let lookup = state.clone();
        let done = within(std::time::Duration::from_secs(2), async move {
            import_anime_from_anilist(&lookup, anime_id).await
        })
        .await;
        if let Some(Ok(())) = done {
            if let Ok(d) = state.storage.anime_detail(anime_id).await {
                detail = d;
            }
        }
    }

    let recent_history = state
        .storage
        .list_recent_watch_history_for_anime(anime_id, 10)
        .await?;
    Ok(AnimeDetailResponse {
        anime_id: detail.anime_id,
        titles_json: detail.titles_json,
        episode_count: detail.episode_count,
        image_url: detail.image_url,
        synopsis: detail.synopsis,
        anime_status: detail.anime_status,
        last_modified: detail.last_modified,
        list_status: detail.list_status,
        watched_episodes: detail.watched_episodes,
        score: detail.score,
        notes: detail.notes,
        local_updated: detail.local_updated,
        remote_updated: detail.remote_updated,
        tracker_id: detail.tracker_id,
        recent_history,
    })
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct NextAiring {
    pub episode: i32,
    pub airing_at: i64,
    pub time_until_airing: i64,
}

pub async fn get_next_airing_inner(
    state: &EngineState,
    anime_id: i64,
) -> anyhow::Result<Option<NextAiring>> {
    let token = match auth::load_token(&state.storage).await? {
        Some(t) => t,
        None => return Ok(None),
    };
    let client = AniListClient::new(token);
    let query_str = format!(
        "query {{ Media(id: {anime_id}, type: ANIME) {{ nextAiringEpisode {{ airingAt timeUntilAiring episode }} }} }}"
    );
    let raw: serde_json::Value = client.query(&query_str, serde_json::json!({})).await?;
    let n = raw
        .get("data")
        .and_then(|d| d.get("Media"))
        .and_then(|m| m.get("nextAiringEpisode"))
        .filter(|v| !v.is_null());
    Ok(n.map(|n| NextAiring {
        episode: n.get("episode").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
        airing_at: n.get("airingAt").and_then(|v| v.as_i64()).unwrap_or(0),
        time_until_airing: n
            .get("timeUntilAiring")
            .and_then(|v| v.as_i64())
            .unwrap_or(0),
    }))
}

/// Fetch the next airing episode for an anime from AniList (for the detail page
/// air-date + countdown). Returns None when not connected or not currently airing.
#[tauri::command]
pub async fn get_next_airing(
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<Option<NextAiring>, String> {
    get_next_airing_inner(&state, anime_id)
        .await
        .map_err(command_error)
}

pub async fn update_list_entry_inner(
    anime_id: i64,
    status: Option<String>,
    watched_episodes: Option<i32>,
    score: Option<i32>,
    state: &EngineState,
) -> anyhow::Result<()> {
    let old_entry = state.storage.get_list_entry(anime_id).await?;
    let old_progress = old_entry.as_ref().map(|e| e.watched_episodes).unwrap_or(0);
    let old_status = old_entry.map(|e| e.status);
    // Taking episodes back off a completed show means it isn't finished. If
    // the count is still full, auto_complete_if_capped below completes it again.
    let reopened = status.is_none()
        && old_status.as_deref() == Some("completed")
        && watched_episodes.is_some_and(|p| p < old_progress);
    let new_status = if reopened { Some("watching") } else { status.as_deref() };
    state
        .storage
        .update_list_entry_partial(anime_id, new_status, watched_episodes, score)
        .await?;
    // A manual +1 is a watch like any other: record it so Continue Watching,
    // Ready to Watch and History see it, the same as mark_episode_watched does.
    if let Some(new_progress) = watched_episodes.filter(|p| *p > old_progress) {
        state
            .storage
            .append_watch_history(anime_id, new_progress, None, None, "manual", unix_now_inner()?)
            .await?;
    }
    // When progress advances to the episode cap (and the caller didn't set an
    // explicit status), auto-move the show to "completed".
    if status.is_none() && watched_episodes.is_some() {
        state.storage.auto_complete_if_capped(anime_id).await?;
    }
    state.announce_status_change(anime_id, old_status).await;
    // Push the change (status + progress) back to AniList (best-effort, queued).
    crate::engine::sync_worker::enqueue_anilist_sync(state, anime_id).await;
    Ok(())
}

/// Shows the user removed, which the automatic AniList check leaves out.
pub async fn removed_shows(state: &EngineState) -> anyhow::Result<std::collections::HashSet<i64>> {
    crate::engine::anilist::import::removed_shows(&state.storage).await
}

pub async fn remember_removed(state: &EngineState, anime_id: i64) -> anyhow::Result<()> {
    let mut ids = removed_shows(state).await?;
    ids.insert(anime_id);
    state.storage.set_setting(crate::engine::anilist::import::REMOVED_SHOWS_KEY, &serde_json::to_string(&ids)?, unix_now_inner()?).await
}

pub async fn delete_anime_inner(anime_id: i64, state: &EngineState) -> anyhow::Result<()> {
    remember_removed(state, anime_id).await?;
    state.storage.delete_anime(anime_id).await
}

/// Completely remove an anime from the library (list entry, history, mappings).
#[tauri::command]
pub async fn delete_anime(
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    delete_anime_inner(anime_id, &state)
        .await
        .map_err(command_error)
}

// ── Library scanner command inner functions ─────────────────────────────────

pub async fn get_library_folders_inner(state: &EngineState) -> anyhow::Result<Vec<String>> {
    library_scanner::get_library_folders(&state.storage).await
}

pub async fn set_library_folders_inner(
    state: &EngineState,
    folders: Vec<String>,
) -> anyhow::Result<()> {
    library_scanner::set_library_folders(&state.storage, folders).await?;
    // Saving a fresh list replaces a damaged one.
    state.problems.resolve(crate::engine::problems::area::LIBRARY_FOLDERS);
    // Wake the filesystem watcher so it re-watches the new folder set.
    // notify_one() stores a permit when no task is waiting, ensuring a signal
    // is not lost while the watcher is busy scanning or rebuilding. Multiple
    // missed signals coalesce into one rebuild (which re-reads folders fresh).
    state.library_folders_changed.notify_one();
    Ok(())
}

pub async fn scan_library_folders_inner(
    state: &EngineState,
) -> anyhow::Result<library_scanner::LibraryScanReport> {
    let result = library_scanner::scan_library_folders(&state.storage).await;
    crate::engine::library_watcher::note_scan_result(state, &result, false);
    result
}

pub async fn rescan_anime_files_inner(
    state: &EngineState,
    anime_id: i64,
) -> anyhow::Result<library_scanner::LibraryScanReport> {
    library_scanner::rescan_anime_dirs(&state.storage, anime_id).await
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct FileMappingRepairReport {
    pub repaired: i64,
    pub skipped: i64,
    pub protected: i64,
}

/// Recompute conflicts for `anime_id` against current database and filesystem
/// state, then transactionally repair the repairable ones. Recomputing here
/// (rather than trusting candidates the frontend sent) prevents a stale UI
/// view from authorizing an obsolete change.
pub async fn repair_anime_file_mappings_inner(
    state: &EngineState,
    anime_id: i64,
) -> anyhow::Result<FileMappingRepairReport> {
    let dirs = library_scanner::anime_file_dirs(&state.storage, anime_id).await?;
    let conflicts =
        library_scanner::detect_mapping_conflicts(&state.storage, anime_id, &dirs).await?;
    let protected = conflicts.iter().filter(|c| !c.repairable).count() as i64;

    let mut repairs = Vec::new();
    for conflict in conflicts.iter().filter(|c| c.repairable) {
        // Prefer the episode re-parsed from the current filename; fall back to
        // the conflict's existing episode when parsing yields nothing usable.
        let episode = conflict.episode.unwrap_or(0);
        repairs.push(crate::engine::storage::FileMappingRepair {
            file_path: conflict.file_path.clone(),
            expected_anime_id: conflict.current_anime_id,
            target_anime_id: anime_id,
            episode,
            confidence: conflict.target_confidence,
        });
    }

    let requested = repairs.len() as i64;
    let repaired = state
        .storage
        .repair_file_mappings(&repairs, unix_now_inner()?)
        .await? as i64;

    Ok(FileMappingRepairReport {
        repaired,
        skipped: requested - repaired,
        protected,
    })
}

pub async fn get_episode_files_inner(
    state: &EngineState,
    anime_id: i64,
) -> anyhow::Result<Vec<FileIndexRow>> {
    state.storage.file_index_by_anime(anime_id).await
}

/// Episode files for many anime at once, keyed by anime id (ids with no files
/// are absent). Replaces one `get_episode_files` call per library row.
pub async fn get_episode_files_bulk_inner(
    state: &EngineState,
    anime_ids: Vec<i64>,
) -> anyhow::Result<std::collections::HashMap<i64, Vec<FileIndexRow>>> {
    state.storage.file_index_for_anime_ids(&anime_ids).await
}

pub async fn open_episode_file_inner(path: String) -> anyhow::Result<()> {
    library_scanner::open_file(&path)
}

/// Sum the on-disk byte size of the given paths. Missing/unreadable files
/// contribute 0 so a moved file never breaks the total.
pub fn sum_file_sizes(paths: &[String]) -> u64 {
    paths
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum()
}

#[tauri::command]
pub async fn get_series_disk_size(
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<u64, String> {
    let files = state
        .storage
        .file_index_by_anime(anime_id)
        .await
        .map_err(command_error)?;
    let paths: Vec<String> = files
        .into_iter()
        .filter(|f| !f.ignored)
        .map(|f| f.file_path)
        .collect();
    Ok(sum_file_sizes(&paths))
}

// ── Cleanup after dropping a show, and undoing it ───────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct CleanupSonarrSeries {
    pub sonarr_id: i64,
    pub title: String,
    pub monitored: bool,
    /// Other Watching/Planning shows this series also covers. Unmonitoring
    /// or removing it affects them too.
    pub shared_with: Vec<String>,
    /// Every other show in the library this series covers, whatever its
    /// status. Deleting the series' files takes theirs too.
    pub also_covers: Vec<String>,
}

/// Sonarr's view of one show, as the status-change prompts need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SonarrStanding {
    Series(CleanupSonarrSeries),
    /// Not in Sonarr, and not ignored by the coverage check.
    Missing,
    /// Ignored, or a movie: Sonarr has nothing to offer.
    Untracked,
}

/// Resolve each target show to its Sonarr series the way the coverage check
/// does (mapping, link, then title), noting the `library` shows that share it.
pub fn sonarr_standings(
    targets: &[crate::engine::storage::CoverageCandidateRow],
    library: &[crate::engine::storage::CoverageCandidateRow],
    series: &[crate::engine::sonarr::client::SonarrSeriesRaw],
    mapped: &[(i64, i64)],
    links: &[crate::engine::storage::CoverageLinkDb],
) -> std::collections::HashMap<i64, SonarrStanding> {
    use crate::engine::sonarr::coverage::{classify, CoverageState};
    let library_rows = classify(library, series, mapped, links);
    let active: std::collections::HashSet<i64> = library
        .iter()
        .filter(|c| matches!(c.list_status.as_str(), "watching" | "plan_to_watch"))
        .map(|c| c.anime_id)
        .collect();
    classify(targets, series, mapped, links)
        .into_iter()
        .map(|row| {
            let standing = match row.state {
                CoverageState::Covered { sonarr_id, .. } => {
                    let s = series.iter().find(|s| s.id == sonarr_id);
                    let others: Vec<_> = library_rows
                        .iter()
                        .filter(|a| a.anime_id != row.anime_id)
                        .filter(|a| matches!(a.state, CoverageState::Covered { sonarr_id: id, .. } if id == sonarr_id))
                        .collect();
                    SonarrStanding::Series(CleanupSonarrSeries {
                        sonarr_id,
                        title: s.map(|s| s.title.clone()).unwrap_or_default(),
                        monitored: s.is_some_and(|s| s.monitored),
                        shared_with: others
                            .iter()
                            .filter(|a| active.contains(&a.anime_id))
                            .map(|a| a.title.clone())
                            .collect(),
                        also_covers: others.iter().map(|a| a.title.clone()).collect(),
                    })
                }
                CoverageState::Missing => SonarrStanding::Missing,
                CoverageState::Ignored => SonarrStanding::Untracked,
            };
            (row.anime_id, standing)
        })
        .collect()
}

/// What can be cleaned up or restored for a show: its Sonarr series and its
/// local files.
#[derive(Debug, Clone, serde::Serialize)]
pub struct StatusChangePreview {
    pub anime_id: i64,
    pub sonarr: Option<CleanupSonarrSeries>,
    pub sonarr_missing: bool,
    /// Set when Sonarr is connected but could not be reached.
    pub sonarr_error: Option<String>,
    pub file_count: usize,
    pub total_bytes: u64,
}

pub async fn get_status_change_preview_inner(
    state: &EngineState,
    anime_ids: Vec<i64>,
) -> anyhow::Result<Vec<StatusChangePreview>> {
    let mut standings = std::collections::HashMap::new();
    let mut sonarr_error = None;
    // A saved connection that can't be read must still say why the Sonarr
    // options are missing, like an unreachable Sonarr does.
    let client = match sonarr_client_from_settings(state).await {
        Ok(client) => client,
        Err(e) => {
            sonarr_error = Some(e.to_string());
            None
        }
    };
    if let Some(client) = client {
        match client.fetch_series().await {
            Ok(series) => {
                let targets = state.storage.coverage_candidates_for(&anime_ids).await?;
                let library = state.storage.coverage_candidates_all().await?;
                let mapped = state.storage.sonarr_mapped_pairs().await?;
                let links = state.storage.coverage_links().await?;
                standings = sonarr_standings(&targets, &library, &series, &mapped, &links);
            }
            Err(e) => sonarr_error = Some(e.to_string()),
        }
    }

    let mut files = state.storage.file_index_for_anime_ids(&anime_ids).await?;
    Ok(anime_ids
        .into_iter()
        .map(|anime_id| {
            let paths: Vec<String> = files
                .remove(&anime_id)
                .unwrap_or_default()
                .into_iter()
                .filter(|f| !f.ignored)
                .map(|f| f.file_path)
                .collect();
            let standing = standings.remove(&anime_id).unwrap_or(SonarrStanding::Untracked);
            StatusChangePreview {
                anime_id,
                sonarr_missing: standing == SonarrStanding::Missing,
                sonarr: match standing {
                    SonarrStanding::Series(s) => Some(s),
                    _ => None,
                },
                sonarr_error: sonarr_error.clone(),
                file_count: paths.len(),
                total_bytes: sum_file_sizes(&paths),
            }
        })
        .collect())
}

#[tauri::command]
pub async fn get_status_change_preview(
    anime_ids: Vec<i64>,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<StatusChangePreview>, String> {
    get_status_change_preview_inner(&state, anime_ids)
        .await
        .map_err(command_error)
}

/// Turn monitoring of a Sonarr series on or off. Turning it on can also start
/// a search for the episodes it is missing.
pub async fn set_sonarr_monitored_inner(
    state: &EngineState,
    sonarr_id: i64,
    monitored: bool,
    search: bool,
) -> anyhow::Result<()> {
    let client = sonarr_client_from_settings(state)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Sonarr is not connected"))?;
    state.sonarr_series.clear();
    client.set_series_monitored(sonarr_id, monitored).await?;
    state.storage.sonarr_series_set_monitored(sonarr_id, monitored).await?;
    if monitored && search {
        client.search_series(sonarr_id).await?;
    }
    Ok(())
}

#[tauri::command]
pub async fn set_sonarr_monitored(
    sonarr_id: i64,
    monitored: bool,
    search: bool,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    set_sonarr_monitored_inner(&state, sonarr_id, monitored, search)
        .await
        .map_err(command_error)
}

pub async fn remove_from_sonarr_inner(
    state: &EngineState,
    sonarr_id: i64,
    delete_files: bool,
) -> anyhow::Result<()> {
    let client = sonarr_client_from_settings(state)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Sonarr is not connected"))?;
    state.sonarr_series.clear();
    client.delete_series(sonarr_id, delete_files).await?;
    state.storage.sonarr_series_delete(sonarr_id).await
}

#[tauri::command]
pub async fn remove_from_sonarr(
    sonarr_id: i64,
    delete_files: bool,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    remove_from_sonarr_inner(&state, sonarr_id, delete_files)
        .await
        .map_err(command_error)
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct DeleteFilesReport {
    /// Paths that are gone from disk, whether we removed them or they were
    /// already missing.
    pub deleted: Vec<String>,
    pub freed_bytes: u64,
    /// One "path: reason" line per file that could not be removed.
    pub failed: Vec<String>,
}

/// Remove each path with `remove`, measuring sizes first. A file already
/// missing counts as deleted, so its stale index row is cleared too.
pub fn remove_files_with<F>(paths: &[String], mut remove: F) -> DeleteFilesReport
where
    F: FnMut(&str) -> Result<(), String>,
{
    let mut report = DeleteFilesReport::default();
    for path in paths {
        let size = match std::fs::metadata(path) {
            Ok(m) => m.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                report.deleted.push(path.clone());
                continue;
            }
            Err(_) => 0,
        };
        match remove(path) {
            Ok(()) => {
                report.freed_bytes += size;
                report.deleted.push(path.clone());
            }
            Err(e) => report.failed.push(format!("{path}: {e}")),
        }
    }
    report
}

/// Parent folders of `deleted` that are now empty, excluding the library
/// roots themselves.
pub fn empty_parent_dirs(deleted: &[String], roots: &[String]) -> Vec<std::path::PathBuf> {
    let roots: Vec<std::path::PathBuf> = roots.iter().map(std::path::PathBuf::from).collect();
    let mut dirs: Vec<std::path::PathBuf> = deleted
        .iter()
        .filter_map(|p| std::path::Path::new(p).parent().map(|d| d.to_path_buf()))
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs.into_iter()
        .filter(|d| !roots.iter().any(|r| r == d))
        .filter(|d| std::fs::read_dir(d).map(|mut it| it.next().is_none()).unwrap_or(false))
        .collect()
}

/// Send a show's indexed episode files to the Recycle Bin and drop them from
/// the index. Folders left empty go too, except the library folders.
pub async fn delete_anime_files_inner(
    state: &EngineState,
    anime_id: i64,
) -> anyhow::Result<DeleteFilesReport> {
    let paths: Vec<String> = state
        .storage
        .file_index_by_anime(anime_id)
        .await?
        .into_iter()
        .filter(|f| !f.ignored)
        .map(|f| f.file_path)
        .collect();
    let report = remove_files_with(&paths, |p| trash::delete(p).map_err(|e| e.to_string()));
    state.storage.delete_file_indexes(&report.deleted).await?;
    // Tidying up emptied folders needs the library roots, so it never removes
    // a root itself. Without them, leave every folder alone.
    match library_scanner::get_library_folders(&state.storage).await {
        Ok(roots) => {
            for dir in empty_parent_dirs(&report.deleted, &roots) {
                // Best effort: a folder that isn't empty or can't be removed stays.
                let _ = std::fs::remove_dir(&dir);
            }
        }
        Err(e) => tracing::warn!("skipping empty-folder cleanup, library folders unavailable: {e}"),
    }
    Ok(report)
}

#[tauri::command]
pub async fn delete_anime_files(
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<DeleteFilesReport, String> {
    delete_anime_files_inner(&state, anime_id)
        .await
        .map_err(command_error)
}

// ── Sonarr command inner functions ──────────────────────────────────────────

pub async fn connect_sonarr_inner(
    url: &str,
    api_key: &str,
    state: &EngineState,
) -> anyhow::Result<()> {
    let client = SonarrClient::new(url.to_string(), api_key.to_string());

    // Validate the connection, then import, and only then save: a failure on
    // the way must not leave Settings showing a connection that never worked.
    client.validate_connection().await?;
    crate::engine::sonarr::import::import_sonarr_series(&client, &state.storage).await?;

    // Store settings
    let url_json = serde_json::to_string(url)?;
    let encrypted_key = crate::engine::secrets::protect_secret(api_key)?;
    let now = unix_now().map_err(|e| anyhow::anyhow!(e))?;

    state
        .storage
        .set_setting("sonarr.url", &url_json, now)
        .await?;
    state
        .storage
        .set_setting("sonarr.api_key", &encrypted_key, now)
        .await?;

    Ok(())
}

pub async fn disconnect_sonarr_inner(state: &EngineState) -> anyhow::Result<()> {
    state.storage.delete_setting("sonarr.url").await?;
    state.storage.delete_setting("sonarr.api_key").await?;
    state.storage.delete_setting("sonarr.last_sync_at").await?;
    state.storage.sonarr_mapping_delete_all().await?;
    state.storage.coverage_links_delete_all().await?;
    state.storage.sonarr_series_delete_all().await?;
    Ok(())
}

pub async fn get_sonarr_status_inner(state: &EngineState) -> anyhow::Result<SonarrStatus> {
    let connected = state.storage.get_setting("sonarr.api_key").await?.is_some();
    let series_count = if connected {
        state.storage.sonarr_series_count().await?
    } else {
        0
    };
    let mapped_count = if connected {
        state.storage.sonarr_mapping_count().await?
    } else {
        0
    };
    let last_sync_at = if connected {
        state
            .storage
            .get_setting("sonarr.last_sync_at")
            .await?
            .and_then(|v| serde_json::from_str::<i64>(&v).ok())
    } else {
        None
    };

    Ok(SonarrStatus {
        connected,
        series_count,
        mapped_count,
        last_sync_at,
    })
}

pub async fn import_sonarr_series_inner(
    state: &EngineState,
) -> anyhow::Result<crate::engine::sonarr::import::ImportReport> {
    // The timer and the Import Series button must not import at once, or
    // both would write the same mappings.
    static IMPORT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = IMPORT_LOCK.lock().await;
    let client = sonarr_client_from_settings(state)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Sonarr is not connected"))?;
    let report =
        crate::engine::sonarr::import::import_sonarr_series(&client, &state.storage).await?;

    // Update last sync time
    let now = unix_now().map_err(|e| anyhow::anyhow!(e))?;
    let now_json = serde_json::to_string(&now)?;
    state
        .storage
        .set_setting("sonarr.last_sync_at", &now_json, now)
        .await?;

    Ok(report)
}

pub async fn test_sonarr_connection_inner(url: &str, api_key: &str) -> anyhow::Result<()> {
    let client = SonarrClient::new(url.to_string(), api_key.to_string());
    client.validate_connection().await?;
    Ok(())
}

pub async fn get_sonarr_availability_inner(
    anime_id: i64,
    state: &EngineState,
) -> anyhow::Result<Option<SonarrAvailabilityResponse>> {
    let row = state.storage.sonarr_availability(anime_id).await?;
    Ok(row.map(|r| SonarrAvailabilityResponse {
        sonarr_id: r.sonarr_id,
        sonarr_title: r.sonarr_title,
        monitored: r.monitored,
        episode_count: r.episode_count,
        episode_file_count: r.episode_file_count,
        next_airing: r.next_airing,
        path: r.path,
        season_count: r.season_count,
        sonarr_status: r.sonarr_status,
    }))
}

/// Library shows whose Sonarr series is unmonitored, such as ones cleaned up.
#[tauri::command]
pub async fn get_unmonitored_anime_ids(state: tauri::State<'_, EngineState>) -> Result<Vec<i64>, String> {
    state.storage.unmonitored_anime_ids().await.map_err(command_error)
}

pub async fn remap_sonarr_inner(
    sonarr_id: i64,
    anime_id: Option<i64>,
    state: &EngineState,
) -> anyhow::Result<()> {
    let now = unix_now().map_err(|e| anyhow::anyhow!(e))?;

    // Update existing mapping or insert new. `title_match` holds the Sonarr
    // title the unmapped list sorts and displays by, so keep it.
    let title_match = state
        .storage
        .sonarr_mapping_by_sonarr_id(sonarr_id)
        .await?
        .map(|m| m.title_match)
        .unwrap_or_else(|| "manual".into());
    let mapping = crate::engine::storage::SonarrMappingDb {
        id: None,
        sonarr_id,
        anime_id,
        title_match,
        confidence: if anime_id.is_some() { 100 } else { 0 },
        mapped_at: now,
        user_confirmed: true,
    };
    state.storage.sonarr_mapping_upsert(&mapping).await?;
    Ok(())
}

// ── Migration command inner functions ──────────────────────────────────────

pub async fn discover_v1_data_inner() -> Result<V1DataPaths, String> {
    Ok(discovery::discover_v1_data())
}

pub async fn preview_migration_inner(_state: &EngineState) -> Result<MigrationReport, String> {
    let paths = discovery::discover_v1_data();
    importer::dry_run_import(&paths)
        .await
        .map_err(command_error)
}

pub async fn run_migration_inner(
    state: &EngineState,
    strategy: DuplicateStrategy,
) -> Result<MigrationReport, String> {
    let paths = discovery::discover_v1_data();
    if !paths.found {
        return Err("No v1 data found. Cannot run migration.".to_string());
    }
    // Backup first — abort rather than run a destructive import with no
    // safety net if the backup itself couldn't be taken.
    backup::backup_database(&state.storage)
        .await
        .map_err(|e| format!("Pre-migration backup failed, migration aborted: {e}"))?;
    importer::live_import(&state.storage, &paths, strategy)
        .await
        .map_err(command_error)
}

pub async fn backup_database_inner(state: &EngineState) -> Result<String, String> {
    backup::backup_database(&state.storage)
        .await
        .map_err(command_error)
}

pub async fn restore_database_inner(
    state: &EngineState,
    backup_path: String,
) -> Result<String, String> {
    backup::restore_database(&state.storage, &backup_path)
        .await
        .map_err(command_error)
}

pub async fn export_database_inner(state: &EngineState) -> Result<String, String> {
    backup::export_database(&state.storage)
        .await
        .map_err(command_error)
}

pub async fn import_database_inner(
    state: &EngineState,
    json: String,
) -> Result<MigrationReport, String> {
    backup::import_database(&state.storage, &json)
        .await
        .map_err(command_error)
}

// ── AniList Search ─────────────────────────────────────────────────────────────

pub async fn search_anime_inner(
    state: &EngineState,
    query: String,
) -> anyhow::Result<Vec<SeasonAnimeEntry>> {
    let token = crate::engine::anilist::auth::load_token(&state.storage)
        .await?
        .ok_or_else(|| anyhow::anyhow!("not connected"))?;
    let client = AniListClient::new(token);
    let results = client.search_anime(&query).await?;
    Ok(results
        .into_iter()
        .map(|r| {
            let title = r
                .title
                .as_ref()
                .and_then(|t| t.romaji.clone())
                .or_else(|| r.title.as_ref().and_then(|t| t.english.clone()))
                .unwrap_or_else(|| format!("#{}", r.id));
            SeasonAnimeEntry {
                id: r.id,
                title,
                image_url: r.cover_image.and_then(|c| c.large),
                episodes: r.episodes,
                status: r.status,
                format: r.format,
                average_score: r.average_score,
                popularity: None,
            }
        })
        .collect())
}

#[tauri::command]
pub async fn search_anime(
    query: String,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<SeasonAnimeEntry>, String> {
    search_anime_inner(&state, query)
        .await
        .map_err(command_error)
}

// ── Season Browser ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize)]
pub struct SeasonAnimeEntry {
    pub id: i64,
    pub title: String,
    pub image_url: Option<String>,
    pub episodes: Option<i32>,
    pub status: Option<String>,
    pub format: Option<String>,
    pub average_score: Option<i32>,
    pub popularity: Option<i32>,
}

pub async fn get_season_anime_inner(
    state: &EngineState,
    season: String,
    year: i32,
    genre: Option<String>,
) -> anyhow::Result<Vec<SeasonAnimeEntry>> {
    let token = crate::engine::anilist::auth::load_token(&state.storage)
        .await?
        .ok_or_else(|| anyhow::anyhow!("not connected"))?;
    let client = AniListClient::new(token);
    let entries = client
        .fetch_season_anime(&season, year, genre.as_deref())
        .await?;
    Ok(entries
        .into_iter()
        .map(|e| SeasonAnimeEntry {
            id: e.id,
            title: e
                .title
                .as_ref()
                .and_then(|t| t.english.clone())
                .or_else(|| e.title.as_ref().and_then(|t| t.romaji.clone()))
                .unwrap_or_else(|| format!("#{}", e.id)),
            image_url: e.cover_image.and_then(|c| c.large),
            episodes: e.episodes,
            status: e.status,
            format: e.format,
            average_score: e.average_score,
            popularity: e.popularity,
        })
        .collect())
}

#[tauri::command]
pub async fn get_season_anime(
    season: String,
    year: i32,
    genre: Option<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<SeasonAnimeEntry>, String> {
    get_season_anime_inner(&state, season, year, genre)
        .await
        .map_err(command_error)
}

/// Result of comparing a freshly fetched season listing against what the user
/// has already seen.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SeasonDiff {
    /// This season has no recorded baseline yet, so nothing may be flagged —
    /// on a first visit every id is trivially unseen and flagging them would
    /// mark the whole season new.
    pub first_visit: bool,
    /// Ids present in the listing but not previously recorded. Always empty
    /// when `first_visit`.
    pub new_ids: Vec<i64>,
}

/// Compare `ids` against the season's seen-set and, when `record`, extend it.
///
/// `record` must be false whenever the listing was genre-filtered: such a
/// listing holds only part of the season, and baselining it would mark every
/// other show new on the next unfiltered visit.
pub async fn diff_season_inner(
    state: &EngineState,
    season: String,
    year: i32,
    ids: Vec<i64>,
    record: bool,
) -> anyhow::Result<SeasonDiff> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    // Read-then-record in one transaction: the compare and the record are a
    // single round trip and cannot tear against a concurrent call.
    let seen: std::collections::HashSet<i64> = state
        .storage
        .diff_and_record_season_seen(&season, year, &ids, record, now)
        .await?
        .into_iter()
        .collect();

    let first_visit = seen.is_empty();
    let new_ids = if first_visit {
        Vec::new()
    } else {
        ids.iter().copied().filter(|id| !seen.contains(id)).collect()
    };

    Ok(SeasonDiff {
        first_visit,
        new_ids,
    })
}

#[tauri::command]
pub async fn diff_season(
    season: String,
    year: i32,
    ids: Vec<i64>,
    record: bool,
    state: tauri::State<'_, EngineState>,
) -> Result<SeasonDiff, String> {
    diff_season_inner(&state, season, year, ids, record)
        .await
        .map_err(command_error)
}

// ── Future seasons ───────────────────────────────────────────────────────────

/// Seasons reachable with the normal prev/next season browser: the current
/// season plus this many ahead. Anything further out — or with no season
/// assigned at all — belongs on the "Future seasons" page instead.
const BROWSABLE_SEASONS_AHEAD: i64 = 4;

fn season_abs_index(season: &str, year: i32) -> Option<i64> {
    let idx = match season {
        "WINTER" => 0,
        "SPRING" => 1,
        "SUMMER" => 2,
        "FALL" => 3,
        _ => return None,
    };
    Some(year as i64 * 4 + idx)
}

/// Should an unreleased show appear on the future-seasons page? Yes when its
/// season is missing/unparseable (TBA) or falls outside the browsable window —
/// including unreleased shows still tagged with a past season (delayed).
fn is_future_page_entry(season: Option<&str>, year: Option<i32>, current_abs: i64) -> bool {
    match (season, year) {
        (Some(s), Some(y)) => match season_abs_index(s, y) {
            Some(abs) => abs < current_abs || abs > current_abs + BROWSABLE_SEASONS_AHEAD,
            None => true,
        },
        _ => true,
    }
}

fn current_season_abs_index() -> i64 {
    use chrono::Datelike;
    let now = chrono::Local::now();
    let season = match now.month() {
        1..=3 => "WINTER",
        4..=6 => "SPRING",
        7..=9 => "SUMMER",
        _ => "FALL",
    };
    season_abs_index(season, now.year()).expect("known season name")
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct FutureAnimeEntry {
    pub id: i64,
    pub title: String,
    pub image_url: Option<String>,
    pub episodes: Option<i32>,
    pub status: Option<String>,
    pub format: Option<String>,
    pub average_score: Option<i32>,
    pub popularity: Option<i32>,
    pub season: Option<String>,
    pub season_year: Option<i32>,
    pub start_year: Option<i32>,
}

pub async fn get_future_anime_inner(
    state: &EngineState,
    genre: Option<String>,
) -> anyhow::Result<Vec<FutureAnimeEntry>> {
    let token = crate::engine::anilist::auth::load_token(&state.storage)
        .await?
        .ok_or_else(|| anyhow::anyhow!("not connected"))?;
    let client = AniListClient::new(token);
    let entries = client.fetch_future_anime(genre.as_deref()).await?;
    let current = current_season_abs_index();
    Ok(entries
        .into_iter()
        .filter(|e| is_future_page_entry(e.season.as_deref(), e.season_year, current))
        .map(|e| FutureAnimeEntry {
            id: e.id,
            title: e
                .title
                .as_ref()
                .and_then(|t| t.english.clone())
                .or_else(|| e.title.as_ref().and_then(|t| t.romaji.clone()))
                .unwrap_or_else(|| format!("#{}", e.id)),
            image_url: e.cover_image.and_then(|c| c.large),
            episodes: e.episodes,
            status: e.status,
            format: e.format,
            average_score: e.average_score,
            popularity: e.popularity,
            season: e.season,
            season_year: e.season_year,
            start_year: e.start_date.and_then(|d| d.year),
        })
        .collect())
}

#[tauri::command]
pub async fn get_future_anime(
    genre: Option<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<FutureAnimeEntry>, String> {
    get_future_anime_inner(&state, genre)
        .await
        .map_err(command_error)
}

// ── Anime Relations ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize)]
pub struct RelationEntry {
    pub id: i64,
    pub title: String,
    pub relation_type: String,
    pub format: Option<String>,
    pub status: Option<String>,
    pub image_url: Option<String>,
}

pub async fn get_anime_relations_inner(
    state: &EngineState,
    anime_id: i64,
) -> anyhow::Result<Vec<RelationEntry>> {
    let token = crate::engine::anilist::auth::load_token(&state.storage)
        .await?
        .ok_or_else(|| anyhow::anyhow!("not connected"))?;
    let client = AniListClient::new(token);
    let edges = client.fetch_anime_relations(anime_id).await?;
    Ok(edges
        .into_iter()
        .filter_map(|e| {
            let node = e.node?;
            let title = node
                .title
                .as_ref()
                .and_then(|t| t.romaji.clone().or_else(|| t.english.clone()))
                .unwrap_or_else(|| format!("#{}", node.id));
            Some(RelationEntry {
                id: node.id,
                title,
                relation_type: e.relation_type,
                format: node.format,
                status: node.status,
                image_url: node.cover_image.and_then(|c| c.large),
            })
        })
        .collect())
}

#[tauri::command]
pub async fn get_anime_relations(
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<RelationEntry>, String> {
    get_anime_relations_inner(&state, anime_id)
        .await
        .map_err(command_error)
}

// ── Calendar ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CalendarEntry {
    pub anime_id: i64,
    pub title: String,
    pub image_url: Option<String>,
    pub episode_count: Option<i32>,
    pub progress: Option<i32>,
    pub next_episode: Option<i32>,
    pub airing_at: Option<i64>,
    pub time_until_airing: Option<i64>,
    pub has_file: bool,
    /// Whether the user has already watched this specific episode. Like
    /// `has_file`, this is recomputed from the local DB on every read and is
    /// never trusted from `calendar.cache` — `serde(default)` only exists so a
    /// cache written before this field still deserializes instead of forcing a
    /// needless refetch.
    #[serde(default)]
    pub watched: bool,
}

/// The airing calendar changes slowly but was refetched from AniList on every
/// Calendar/Home view load. Cache the assembled schedule and serve it while
/// fresh; a stale cache still beats an empty calendar when the remote sources
/// fail (rate limit, offline). Download status is never cached — it reflects
/// the local file index at read time.
const CALENDAR_CACHE_KEY: &str = "calendar.cache";
const CALENDAR_CACHE_TTL_SECS: i64 = 15 * 60;
/// How long a calendar built with a source missing stays cached.
const PARTIAL_CALENDAR_TTL_SECS: i64 = 120;

#[derive(serde::Serialize, serde::Deserialize)]
struct CalendarCache {
    fetched_at: i64,
    entries: Vec<CalendarEntry>,
}

async fn load_calendar_cache(state: &EngineState) -> Option<CalendarCache> {
    let raw = state.storage.get_setting(CALENDAR_CACHE_KEY).await.ok().flatten()?;
    serde_json::from_str(&raw).ok()
}

async fn save_calendar_cache(state: &EngineState, fetched_at: i64, entries: &[CalendarEntry]) {
    let cache = CalendarCache { fetched_at, entries: entries.to_vec() };
    match serde_json::to_string(&cache) {
        Ok(json) => {
            if let Err(e) = state.storage.set_setting(CALENDAR_CACHE_KEY, &json, fetched_at).await {
                tracing::warn!("failed to persist calendar cache: {e}");
            }
        }
        Err(e) => tracing::warn!("failed to serialize calendar cache: {e}"),
    }
}

fn refresh_time_until_airing(entries: &mut [CalendarEntry], now: i64) {
    for e in entries.iter_mut() {
        e.time_until_airing = e.airing_at.map(|a| (a - now).max(0));
    }
}

/// Fill the per-entry local state that is never cached — download status and
/// watched status. Both reflect the local DB at read time, so they are
/// recomputed on every call, including cache hits. A failing query degrades
/// that one show to "no file" / "not watched" rather than failing the calendar.
async fn attach_local_status(state: &EngineState, entries: &mut [CalendarEntry]) {
    let marker_ids: std::collections::HashSet<i64> = entries
        .iter()
        .filter(|e| e.next_episode.is_some())
        .map(|e| e.anime_id)
        .collect();
    let ids: Vec<i64> = marker_ids.into_iter().collect();
    let mut have: std::collections::HashSet<(i64, i32)> = std::collections::HashSet::new();
    let mut history: std::collections::HashSet<(i64, i32)> = std::collections::HashSet::new();
    let mut progress: std::collections::HashMap<i64, i32> = std::collections::HashMap::new();
    if let Ok(files) = state.storage.file_index_for_anime_ids(&ids).await {
        for (id, rows) in files {
            for row in rows.iter().filter(|r| !r.ignored) {
                if let Some(ep) = row.episode {
                    have.insert((id, ep));
                }
            }
        }
    }
    if let Ok(watched) = state.storage.watch_history_episodes_for(&ids).await {
        for (id, eps) in watched {
            history.extend(eps.into_iter().map(|ep| (id, ep)));
        }
    }
    if let Ok(entries) = state.storage.list_entries_for(&ids).await {
        progress.extend(entries.into_iter().map(|(id, e)| (id, e.watched_episodes)));
    }
    apply_has_file(entries, &have);
    apply_watched(entries, &history, &progress);
}

/// Mark entries whose airing episode already exists in the local file index.
fn apply_has_file(entries: &mut [CalendarEntry], files: &std::collections::HashSet<(i64, i32)>) {
    for e in entries.iter_mut() {
        e.has_file = e
            .next_episode
            .is_some_and(|ep| files.contains(&(e.anime_id, ep)));
    }
}

/// Mark entries for episodes the user has already watched. Two independent
/// sources: a local play record (covers in-app and out-of-order plays) or list
/// progress having reached the episode (covers anything watched before or
/// outside AniVault and synced from AniList).
fn apply_watched(
    entries: &mut [CalendarEntry],
    history: &std::collections::HashSet<(i64, i32)>,
    progress: &std::collections::HashMap<i64, i32>,
) {
    for e in entries.iter_mut() {
        e.watched = e.next_episode.is_some_and(|ep| {
            history.contains(&(e.anime_id, ep))
                || progress
                    .get(&e.anime_id)
                    .is_some_and(|&p| ep >= 1 && ep <= p)
        });
    }
}

pub async fn get_calendar_inner(state: &EngineState) -> anyhow::Result<Vec<CalendarEntry>> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    // Fresh cache: no network at all.
    let cache = load_calendar_cache(state).await;
    if let Some(ref c) = cache {
        if now - c.fetched_at < CALENDAR_CACHE_TTL_SECS {
            let mut entries = c.entries.clone();
            refresh_time_until_airing(&mut entries, now);
            if entries.is_empty() {
                entries = local_watching_calendar(state).await?;
            }
            attach_local_status(state, &mut entries).await;
            return Ok(entries);
        }
    }
    // Set when a configured source failed, so an empty result is not cached as
    // if nothing were airing.
    let mut source_failed = false;
    let mut failures: Vec<String> = Vec::new();

    // Universe of the airing calendar: the shows you're watching or plan to watch.
    // A failed read is an error, not "following nothing": that empty result
    // would be cached as the schedule for the whole TTL.
    let calendar_ids: Vec<i64> = state.storage.calendar_anime_ids().await?;
    let calendar_id_set: std::collections::HashSet<i64> = calendar_ids.iter().copied().collect();
    // Cover the previous ~month through ~2 months ahead so the month grid the
    // user pages through (prev / current / next) is populated.
    let window_start = now - 31 * 86_400;
    let window_end = now + 60 * 86_400;

    // One entry per airing episode (a show can appear on many days). AniList is
    // primary; Sonarr only fills shows AniList returned nothing for.
    let mut result: Vec<CalendarEntry> = Vec::new();
    let mut anilist_covered: std::collections::HashSet<i64> = std::collections::HashSet::new();
    // Whether AniList is worth asking where an entry starts in its series.
    let mut ask_anilist = true;
    // Guards against the same episode appearing twice across sources.
    let mut seen: std::collections::HashSet<(i64, i32)> = std::collections::HashSet::new();

    // ── PRIMARY: AniList full airing schedule for followed shows ──────────────
    if !calendar_ids.is_empty() {
        if let Some(token) = crate::engine::anilist::auth::load_token(&state.storage).await? {
            let client = crate::engine::anilist::client::AniListClient::new(token);
            match client
                .fetch_airing_schedule_range(&calendar_ids, window_start, window_end)
                .await
            {
                Ok(items) => {
                    for it in items {
                        if !calendar_id_set.contains(&it.media_id) {
                            continue;
                        }
                        anilist_covered.insert(it.media_id);
                        if !seen.insert((it.media_id, it.episode)) {
                            continue;
                        }
                        result.push(CalendarEntry {
                            anime_id: it.media_id,
                            title: it.title,
                            image_url: it.image_url,
                            episode_count: it.episode_count,
                            progress: None,
                            next_episode: Some(it.episode),
                            airing_at: Some(it.airing_at),
                            time_until_airing: Some(it.time_until_airing),
                            has_file: false,
                            watched: false,
                        });
                    }
                    tracing::info!(
                        "Calendar AniList primary: {} episodes across {} shows",
                        result.len(),
                        anilist_covered.len()
                    );
                }
                Err(e) => {
                    source_failed = true;
                    ask_anilist = false;
                    tracing::warn!("AniList calendar failed: {}, relying on Sonarr", e);
                    failures.push(format!("AniList: {e}"));
                }
            }
        }
    }

    // ── FALLBACK: Sonarr fills followed shows AniList had no airing for ───────
    let sonarr = match sonarr_client_from_settings(state).await {
        Ok(client) => client,
        Err(e) => {
            source_failed = true;
            failures.push(format!("Sonarr: {e}"));
            None
        }
    };
    {
        if let Some(client) = sonarr {
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            let future = (chrono::Local::now() + chrono::Duration::days(60))
                .format("%Y-%m-%d")
                .to_string();

            match client.fetch_calendar(&today, &future).await {
                Ok(entries) => {
                    let mut filled = 0i64;
                    let mut starts = std::collections::HashMap::new();
                    for e in entries {
                        let anime_id = match e.series_id {
                            Some(sid) => state
                                .storage
                                .sonarr_mapping_by_sonarr_id(sid)
                                .await
                                .ok()
                                .flatten()
                                .and_then(|m| m.anime_id)
                                .unwrap_or(0),
                            None => 0,
                        };

                        // Only followed shows that AniList didn't already cover.
                        if anime_id <= 0
                            || !calendar_id_set.contains(&anime_id)
                            || anilist_covered.contains(&anime_id)
                        {
                            continue;
                        }
                        let Some((anime_id, next_episode)) =
                            place_sonarr_airing(state, &client, anime_id, &e, &mut starts, &mut ask_anilist).await?
                        else {
                            continue;
                        };
                        // Placing can move the episode on to the next entry.
                        if !calendar_id_set.contains(&anime_id) || anilist_covered.contains(&anime_id) {
                            continue;
                        }

                        let air_ts = e
                            .air_date_utc
                            .as_deref()
                            .and_then(crate::engine::sonarr::import::parse_sonarr_date);
                        // Without a number, one airing per show and time.
                        let duplicate = match next_episode {
                            Some(ep) => !seen.insert((anime_id, ep)),
                            None => result
                                .iter()
                                .any(|r| r.anime_id == anime_id && r.next_episode.is_none() && r.airing_at == air_ts),
                        };
                        if duplicate {
                            continue;
                        }
                        result.push(CalendarEntry {
                            anime_id,
                            title: e
                                .series
                                .as_ref()
                                .and_then(|s| s.title.as_deref())
                                .unwrap_or("Unknown")
                                .to_string(),
                            image_url: None,
                            episode_count: None,
                            progress: None,
                            next_episode,
                            airing_at: air_ts,
                            time_until_airing: air_ts.map(|air| (air - now).max(0)),
                            has_file: false,
                            watched: false,
                        });
                        filled += 1;
                    }
                    tracing::info!("Calendar Sonarr fallback: {} episodes filled", filled);
                }
                Err(e) => {
                    source_failed = true;
                    tracing::warn!("Sonarr calendar failed: {}", e);
                    failures.push(format!("Sonarr: {e}"));
                }
            }
        }
    }

    result.sort_by_key(|e| e.airing_at.unwrap_or(i64::MAX));

    {
        use crate::engine::problems::area;
        if failures.is_empty() {
            state.problems.resolve(area::CALENDAR);
        } else {
            state.problems.report(
                area::CALENDAR,
                "Airing times couldn't be updated, so the calendar may be missing episodes.",
                failures.join("; "),
            );
        }
    }

    let stale = cache.filter(|c| !c.entries.is_empty());
    if !result.is_empty() && source_failed {
        // Partial data: keep it for a short while only, so a failed source is
        // asked again soon instead of after the full TTL.
        save_calendar_cache(state, now - CALENDAR_CACHE_TTL_SECS + PARTIAL_CALENDAR_TTL_SECS, &result).await;
    } else if !result.is_empty() {
        save_calendar_cache(state, now, &result).await;
    } else if let Some(c) = stale {
        // Remote sources came back empty (rate limit, offline) but an expired
        // cache exists — stale data beats a blank calendar.
        tracing::info!(
            "Calendar remote sources empty; serving stale cache from {}",
            c.fetched_at
        );
        result = c.entries;
        refresh_time_until_airing(&mut result, now);
    } else if !source_failed {
        // Nothing is airing (or no source is set up): remember that for the TTL
        // instead of asking AniList again on every Dashboard/Calendar open.
        save_calendar_cache(state, now, &result).await;
    }

    // ── LAST RESORT: no airing data from either source → local watching list ──
    if result.is_empty() {
        result = local_watching_calendar(state).await?;
    }

    attach_local_status(state, &mut result).await;

    Ok(result)
}

/// A Sonarr series' episodes, and when the entry mapped to it first aired.
type SeriesStart = (
    Vec<crate::engine::sonarr::client::SonarrEpisode>,
    Option<crate::engine::sonarr::client::FirstAiring>,
);

/// Which entry a Sonarr calendar episode belongs to, and its number there.
/// Sonarr numbers episodes within its season while the library numbers them
/// within the AniList entry, and one series can hold several entries. The
/// number is `None` when it can't be told: no number beats a wrong one, which
/// would mark the wrong episode watched or missing. The whole result is `None`
/// for specials and for episodes from before the entry.
///
/// `starts` caches what was looked up per series; `ask_anilist` is cleared
/// once AniList fails, so a long list can't wait on it again and again.
async fn place_sonarr_airing(
    state: &EngineState,
    client: &SonarrClient,
    anime_id: i64,
    airing: &crate::engine::sonarr::client::SonarrCalendarEntry,
    starts: &mut std::collections::HashMap<i64, SeriesStart>,
    ask_anilist: &mut bool,
) -> anyhow::Result<Option<(i64, Option<i32>)>> {
    use crate::engine::sonarr::client::{anchor_episode, number_from_anchor};
    let count = state.storage.fetch_series_part(anime_id).await?.and_then(|p| p.episode_count).filter(|c| *c > 0);
    let season = airing.season_number.unwrap_or(1);
    let plain = airing.episode_number.filter(|n| season == 1 && *n > 0);
    if let (Some(n), Some(count)) = (plain, count) {
        if n <= count {
            return Ok(Some((anime_id, plain)));
        }
    }

    let (Some(series_id), Some(episode_id)) = (airing.series_id, airing.id) else {
        return Ok((season > 0).then_some((anime_id, None)));
    };
    if let std::collections::hash_map::Entry::Vacant(slot) = starts.entry(series_id) {
        let episodes = client.list_episodes(series_id).await.unwrap_or_else(|e| {
            tracing::warn!("Sonarr episodes for series {series_id} failed: {e}");
            Vec::new()
        });
        let mut first = None;
        if *ask_anilist && !episodes.is_empty() {
            let limit = std::time::Duration::from_secs(8);
            match tokio::time::timeout(limit, first_airing(state, anime_id)).await {
                Ok(Ok(f)) => first = f,
                Ok(Err(e)) => {
                    *ask_anilist = false;
                    tracing::warn!("AniList air date for {anime_id} failed: {e}");
                }
                Err(_) => {
                    *ask_anilist = false;
                    tracing::warn!("AniList air date for {anime_id} timed out");
                }
            }
        }
        slot.insert((episodes, first));
    }
    let (episodes, first) = &starts[&series_id];

    let number = match first.and_then(|f| anchor_episode(episodes, f)) {
        Some(anchor) => match number_from_anchor(episodes, anchor, episode_id) {
            Some(n) => Some(n),
            None => return Ok(None),
        },
        None if season == 0 => return Ok(None),
        None => plain,
    };
    let Some(number) = number else {
        return Ok(Some((anime_id, None)));
    };
    if count.is_some_and(|c| number > c) {
        let next = library_scanner::place_overflow(&state.storage, anime_id, number).await?;
        return Ok(Some(match next {
            Some((id, n)) => (id, Some(n)),
            None => (anime_id, None),
        }));
    }
    Ok(Some((anime_id, Some(number))))
}

/// The calendar of last resort: the local watching list, without airing data.
async fn local_watching_calendar(state: &EngineState) -> anyhow::Result<Vec<CalendarEntry>> {
    let watching = state.storage.continue_watching(50).await?;
    let entries: Vec<CalendarEntry> = watching
        .into_iter()
        .map(|w| CalendarEntry {
            anime_id: w.anime_id,
            title: w.anime_title,
            image_url: w.image_url,
            episode_count: w.episode_count,
            progress: Some(w.watched_episodes),
            next_episode: None,
            airing_at: None,
            time_until_airing: None,
            has_file: false,
            watched: false,
        })
        .collect();
    tracing::info!(
        "Calendar fallback: {} watching entries from local DB",
        entries.len()
    );
    Ok(entries)
}

pub async fn get_statistics_inner(state: &EngineState) -> anyhow::Result<AnimeStats> {
    state.storage.compute_stats().await
}

#[tauri::command]
pub async fn get_statistics(state: tauri::State<'_, EngineState>) -> Result<AnimeStats, String> {
    get_statistics_inner(&state).await.map_err(command_error)
}

pub async fn continue_watching_inner(
    state: &EngineState,
) -> anyhow::Result<Vec<ContinueWatchingRow>> {
    state.storage.continue_watching(10).await
}

// ── Sonarr episode search ────────────────────────────────────────────────────

/// Configured Sonarr client from settings, or None when not connected.
/// The saved Sonarr connection. `Ok(None)` only when none is saved; a damaged
/// address, an API key this Windows account can't decrypt, or a database
/// error is an error, so it never reads as "Sonarr is not connected" while
/// the Settings status says it is.
async fn sonarr_client_from_settings(
    state: &EngineState,
) -> anyhow::Result<Option<crate::engine::sonarr::client::SonarrClient>> {
    let (Some(url_raw), Some(api_key_enc)) = (
        state.storage.get_setting("sonarr.url").await?,
        state.storage.get_setting("sonarr.api_key").await?,
    ) else {
        return Ok(None);
    };
    let url = serde_json::from_str::<String>(&url_raw)
        .map_err(|e| anyhow::anyhow!("The saved Sonarr address is damaged: {e}"))?;
    let api_key = crate::engine::secrets::unprotect_secret(&api_key_enc)?;
    Ok(Some(crate::engine::sonarr::client::SonarrClient::new(url, api_key)))
}

/// The tags defined in Sonarr, for the import filter in Settings.
pub async fn list_sonarr_tags_inner(
    state: &EngineState,
) -> anyhow::Result<Vec<crate::engine::sonarr::client::SonarrTagOption>> {
    let client = sonarr_client_from_settings(state)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Sonarr is not connected"))?;
    let details = client.fetch_tag_details().await?;
    Ok(crate::engine::sonarr::client::tag_options(details))
}

#[tauri::command]
pub async fn list_sonarr_tags(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<crate::engine::sonarr::client::SonarrTagOption>, String> {
    list_sonarr_tags_inner(&state).await.map_err(command_error)
}

/// When the entry's episode 1 aired, from AniList: its airing time, else its
/// start date. `None` when AniList isn't connected or has neither.
async fn first_airing(
    state: &EngineState,
    anime_id: i64,
) -> anyhow::Result<Option<crate::engine::sonarr::client::FirstAiring>> {
    use crate::engine::sonarr::client::FirstAiring;
    let Some(token) = auth::load_token(&state.storage).await? else {
        return Ok(None);
    };
    let query_str = format!(
        "query {{ Media(id: {anime_id}, type: ANIME) {{ startDate {{ year month day }}          airingSchedule(perPage: 1) {{ nodes {{ episode airingAt }} }} }} }}"
    );
    let raw: serde_json::Value = AniListClient::new(token).query(&query_str, serde_json::json!({})).await?;
    let media = &raw["data"]["Media"];
    let first = &media["airingSchedule"]["nodes"][0];
    if first["episode"].as_i64() == Some(1) {
        if let Some(at) = first["airingAt"].as_i64() {
            return Ok(Some(FirstAiring::At(at)));
        }
    }
    let d = &media["startDate"];
    Ok(match (d["year"].as_i64(), d["month"].as_i64(), d["day"].as_i64()) {
        (Some(y), Some(m), Some(day)) => {
            chrono::NaiveDate::from_ymd_opt(y as i32, m as u32, day as u32).map(FirstAiring::Date)
        }
        _ => None,
    })
}

pub async fn search_sonarr_episode_inner(
    state: &EngineState,
    anime_id: i64,
    episode: i32,
) -> anyhow::Result<String> {
    use crate::engine::sonarr::client::{anchor_episode, find_episode_from_anchor, find_episode_id};
    use crate::engine::sonarr::coverage::CoverageState;
    let client = sonarr_client_from_settings(state)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Sonarr is not connected"))?;
    // The series: this entry's own mapping, else the series that covers it by
    // link or title. Sonarr often keeps a later cour or season under the first
    // one's series, which is mapped to that first entry.
    let mapped = state.storage.sonarr_mapping_by_anime(anime_id).await?.map(|m| m.sonarr_id);
    let sonarr_id = match mapped {
        Some(id) => id,
        None => {
            let coverage = get_sonarr_coverage_inner(state).await?;
            if !coverage.reachable {
                anyhow::bail!("Sonarr couldn't be reached: {}", coverage.error.unwrap_or_default());
            }
            match coverage.rows.into_iter().find(|r| r.anime_id == anime_id).map(|r| r.state) {
                Some(CoverageState::Covered { sonarr_id, .. }) => sonarr_id,
                _ => anyhow::bail!("This show is not linked to a Sonarr series"),
            }
        }
    };
    let episodes = client.list_episodes(sonarr_id).await?;
    // Find where this entry starts in the series by when its episode 1 aired.
    // A missing air date only falls back to plain numbering for the entry's
    // own series, where episode 1 is the series' episode 1.
    // Bounded: AniList's client waits out rate limits for minutes, and this is
    // a button click. Without the date, a mapped show uses plain numbering.
    let first = match tokio::time::timeout(std::time::Duration::from_secs(8), first_airing(state, anime_id)).await {
        Ok(Ok(f)) => f,
        Ok(Err(e)) => {
            tracing::warn!("AniList air date for {anime_id} failed: {e}");
            None
        }
        Err(_) => {
            tracing::warn!("AniList air date for {anime_id} timed out");
            None
        }
    };
    let anchor = first.and_then(|f| anchor_episode(&episodes, f));
    let episode_id = match (anchor, mapped) {
        (Some(a), _) => find_episode_from_anchor(&episodes, a, episode),
        (None, Some(_)) => find_episode_id(&episodes, episode),
        (None, None) => anyhow::bail!(
            "Couldn't tell which Sonarr episode is episode {episode}: the Sonarr series also holds other seasons, and no episode in it aired when AniList says this one started"
        ),
    }
    .ok_or_else(|| anyhow::anyhow!("Episode {episode} not found in Sonarr"))?;
    client.search_episodes(&[episode_id]).await?;
    Ok(format!("Search started for episode {episode}"))
}

#[tauri::command]
pub async fn search_sonarr_episode(
    anime_id: i64,
    episode: i32,
    state: tauri::State<'_, EngineState>,
) -> Result<String, String> {
    search_sonarr_episode_inner(&state, anime_id, episode)
        .await
        .map_err(command_error)
}

// ── Sonarr coverage ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize)]
pub struct SonarrCoverageResponse {
    pub reachable: bool,
    pub error: Option<String>,
    pub rows: Vec<crate::engine::sonarr::coverage::CoverageRow>,
}

pub async fn get_sonarr_coverage_inner(state: &EngineState) -> anyhow::Result<SonarrCoverageResponse> {
    let client = sonarr_client_from_settings(state)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Sonarr is not connected"))?;
    // Unreachable Sonarr must never read as "everything is missing".
    let series = match client.fetch_series().await {
        Ok(s) => std::sync::Arc::new(s),
        Err(e) => {
            return Ok(SonarrCoverageResponse {
                reachable: false,
                error: Some(e.to_string()),
                rows: vec![],
            })
        }
    };
    state.sonarr_series.store(&client.url, series.clone());
    Ok(SonarrCoverageResponse {
        reachable: true,
        error: None,
        rows: classify_coverage(state, &series).await?,
    })
}

async fn classify_coverage(
    state: &EngineState,
    series: &[crate::engine::sonarr::client::SonarrSeriesRaw],
) -> anyhow::Result<Vec<crate::engine::sonarr::coverage::CoverageRow>> {
    let candidates = state.storage.coverage_candidates().await?;
    let mapped = state.storage.sonarr_mapped_pairs().await?;
    let links = state.storage.coverage_links().await?;
    Ok(crate::engine::sonarr::coverage::classify(&candidates, series, &mapped, &links))
}

pub async fn get_sonarr_coverage_for_inner(
    state: &EngineState,
    anime_id: i64,
) -> anyhow::Result<Option<crate::engine::sonarr::coverage::CoverageRow>> {
    // Asked on every detail page, and Sonarr sends its whole library each
    // time, so going from show to show reuses the last list for a while.
    let recent = match sonarr_client_from_settings(state).await? {
        Some(client) => state.sonarr_series.recent(&client.url),
        None => None,
    };
    let rows = match recent {
        Some(series) => classify_coverage(state, &series).await?,
        None => get_sonarr_coverage_inner(state).await?.rows,
    };
    Ok(rows.into_iter().find(|r| r.anime_id == anime_id))
}

pub async fn lookup_sonarr_candidates_inner(
    state: &EngineState,
    anime_id: i64,
) -> anyhow::Result<Vec<crate::engine::sonarr::client::SonarrCandidate>> {
    let client = sonarr_client_from_settings(state)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Sonarr is not connected"))?;
    let titles_json = state
        .storage
        .coverage_candidates()
        .await?
        .into_iter()
        .find(|c| c.anime_id == anime_id)
        .map(|c| c.titles_json)
        .ok_or_else(|| anyhow::anyhow!("This show is not Watching or Planning"))?;
    let terms = crate::engine::sonarr::coverage::lookup_terms(&titles_json);
    let found = crate::engine::sonarr::client::lookup_across_terms(&terms, |term| {
        let client = client.clone();
        async move { client.lookup_series(&term).await }
    })
    .await?;
    Ok(crate::engine::sonarr::coverage::rank_candidates(&titles_json, found, 5))
}

/// The series behind a TVDB ID or thetvdb.com link the user pasted, for when
/// Sonarr's name search misses it.
pub async fn lookup_sonarr_by_tvdb_inner(
    state: &EngineState,
    input: &str,
) -> anyhow::Result<Vec<crate::engine::sonarr::client::SonarrCandidate>> {
    use crate::engine::sonarr::tvdb::{parse_tvdb_ref, resolve_slug, TvdbRef};
    let client = sonarr_client_from_settings(state)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Sonarr is not connected"))?;
    let tvdb_id = match parse_tvdb_ref(input) {
        Some(TvdbRef::Id(id)) => id,
        Some(TvdbRef::Slug(slug)) => resolve_slug(&slug).await?,
        None => anyhow::bail!("{:?} isn't a TVDB ID or thetvdb.com link", input.trim()),
    };
    let found = client.lookup_series(&format!("tvdb:{tvdb_id}")).await?;
    let candidates = crate::engine::sonarr::client::lookup_candidates(found, 1);
    if candidates.is_empty() {
        anyhow::bail!("Sonarr could not find TVDB id {tvdb_id}");
    }
    Ok(candidates)
}

pub async fn add_to_sonarr_inner(state: &EngineState, anime_id: i64, tvdb_id: i64) -> anyhow::Result<i64> {
    let client = sonarr_client_from_settings(state)
        .await?
        .ok_or_else(|| anyhow::anyhow!("Sonarr is not connected"))?;
    let lists = client.fetch_import_lists().await?;
    let list = crate::engine::sonarr::client::pick_anilist_import_list(&lists)
        .ok_or_else(|| anyhow::anyhow!("No AniList import list in Sonarr to copy settings from"))?;
    let title = client
        .lookup_series(&format!("tvdb:{tvdb_id}"))
        .await?
        .into_iter()
        .next()
        .map(|s| s.title)
        .ok_or_else(|| anyhow::anyhow!("Sonarr could not find TVDB id {tvdb_id}"))?;
    let body = crate::engine::sonarr::coverage::add_series_body(tvdb_id, &title, list)?;
    let sonarr_id = client.add_series(&body).await?;
    state.sonarr_series.clear();
    state.storage.coverage_link_set(anime_id, sonarr_id, unix_now_inner()?).await?;
    // Pull the new series into sonarr_series so availability and episode search
    // see it. A failure here doesn't undo the add.
    if let Err(e) = import_sonarr_series_inner(state).await {
        tracing::warn!("Sonarr re-import after add failed: {e}");
    }
    Ok(sonarr_id)
}

#[tauri::command]
pub async fn get_sonarr_coverage(state: tauri::State<'_, EngineState>) -> Result<SonarrCoverageResponse, String> {
    get_sonarr_coverage_inner(&state).await.map_err(command_error)
}

#[tauri::command]
pub async fn get_sonarr_coverage_for(
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<Option<crate::engine::sonarr::coverage::CoverageRow>, String> {
    get_sonarr_coverage_for_inner(&state, anime_id).await.map_err(command_error)
}

#[tauri::command]
pub async fn lookup_sonarr_candidates(
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<crate::engine::sonarr::client::SonarrCandidate>, String> {
    lookup_sonarr_candidates_inner(&state, anime_id).await.map_err(command_error)
}

#[tauri::command]
pub async fn lookup_sonarr_by_tvdb(
    input: String,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<crate::engine::sonarr::client::SonarrCandidate>, String> {
    lookup_sonarr_by_tvdb_inner(&state, &input).await.map_err(command_error)
}

#[tauri::command]
pub async fn link_sonarr_coverage(
    anime_id: i64,
    sonarr_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    state
        .storage
        .coverage_link_set(anime_id, sonarr_id, unix_now()?)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn ignore_sonarr_coverage(anime_id: i64, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    state
        .storage
        .coverage_ignore(anime_id, unix_now()?)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn unignore_sonarr_coverage(anime_id: i64, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    state
        .storage
        .coverage_link_delete(anime_id)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn add_to_sonarr(
    anime_id: i64,
    tvdb_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<i64, String> {
    add_to_sonarr_inner(&state, anime_id, tvdb_id).await.map_err(command_error)
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DownloadEntry {
    pub anime_id: i64,
    pub title: String,
    pub image_url: Option<String>,
    pub episode: Option<i32>,
    pub percent: i32,
    pub state: String,
    pub seconds_left: Option<i64>,
}

/// How long the place found for a download is kept.
/// Briefly when Sonarr or AniList didn't answer, so the episode number that is
/// missing without them gets filled in.
pub fn keep_queue_place(sure: bool) -> std::time::Duration {
    std::time::Duration::from_secs(if sure { 600 } else { 60 })
}

/// What Sonarr is downloading for shows in the library, numbered the way the
/// library numbers them. Empty when Sonarr isn't connected.
pub async fn get_download_queue_inner(state: &EngineState) -> anyhow::Result<Vec<DownloadEntry>> {
    let Some(client) = sonarr_client_from_settings(state).await? else {
        return Ok(Vec::new());
    };
    let mut starts = std::collections::HashMap::new();
    let mut ask_anilist = true;
    let mut result = Vec::new();
    for item in client.fetch_queue().await? {
        let (Some(series_id), Some(mut episode)) = (item.series_id, item.episode.clone()) else { continue };
        let Some(episode_id) = item.episode_id.or(episode.id) else { continue };
        episode.id = Some(episode_id);
        episode.series_id = Some(series_id);
        let known = {
            let places = state.queue_places.lock().unwrap_or_else(|e| e.into_inner());
            places.get(&(series_id, episode_id)).filter(|(until, _)| *until > std::time::Instant::now()).map(|(_, p)| *p)
        };
        let place = match known {
            Some(place) => place,
            None => {
                let mapped = state.storage.sonarr_mapping_by_sonarr_id(series_id).await?.and_then(|m| m.anime_id);
                let place = match mapped {
                    Some(id) => place_sonarr_airing(state, &client, id, &episode, &mut starts, &mut ask_anilist).await?,
                    None => None,
                };
                let mut places = state.queue_places.lock().unwrap_or_else(|e| e.into_inner());
                // The page polls this, and placing a later season asks Sonarr
                // and AniList.
                let sure = ask_anilist && starts.get(&series_id).is_none_or(|(episodes, _)| !episodes.is_empty());
                let now = std::time::Instant::now();
                places.retain(|_, (until, _)| *until > now);
                places.insert((series_id, episode_id), (now + keep_queue_place(sure), place));
                place
            }
        };
        let Some((anime_id, number)) = place else { continue };
        let show = state.storage.anime_detail(anime_id).await?;
        result.push(DownloadEntry {
            anime_id,
            title: crate::engine::sonarr::coverage::display_title(&show.titles_json),
            image_url: show.image_url,
            episode: number,
            percent: item.percent(),
            state: item.state().to_string(),
            seconds_left: item.seconds_left(),
        });
    }
    Ok(result)
}

#[tauri::command]
pub async fn get_download_queue(state: tauri::State<'_, EngineState>) -> Result<Vec<DownloadEntry>, String> {
    get_download_queue_inner(&state).await.map_err(command_error)
}

// ── What is playing ──────────────────────────────────────────────────────────

/// Track the file being played as the show the user picked.
#[tauri::command]
pub async fn track_as(
    file: String,
    anime_id: i64,
    episode: i32,
    instead_of: Option<i64>,
    watched: bool,
    state: tauri::State<'_, EngineState>,
) -> Result<crate::engine::now_tracking::TrackAsReport, String> {
    use crate::engine::now_tracking::{track_as, TrackAs};
    track_as(&state, TrackAs { file: &file, anime_id, episode, instead_of, watched })
        .await
        .map_err(command_error)
}

/// The show being played, when it isn't on the list and AniVault should ask.
#[tauri::command]
pub async fn find_unlisted_show(
    file: String,
    window_title: Option<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<Option<crate::engine::now_tracking::UnlistedShow>, String> {
    let client = auth::load_token(&state.storage).await.map_err(command_error)?.map(AniListClient::new);
    crate::engine::now_tracking::find_unlisted(&state, client.as_ref(), &file, window_title.as_deref())
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn dismiss_unlisted_show(anime_id: i64, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    crate::engine::now_tracking::dismiss(&state, anime_id).await.map_err(command_error)
}

/// The question itself is in the window, which may be hidden in the tray.
#[tauri::command]
pub async fn notify_unlisted_show(title: String, state: tauri::State<'_, EngineState>) -> Result<(), String> {
    if let Some(handle) = &state.app_handle {
        handle
            .notification()
            .builder()
            .title(format!("Add {title} to your library?"))
            .body("It isn't in your library, so AniVault isn't tracking it. Open AniVault to answer.")
            .show()
            .map_err(|e| format!("Windows couldn't show the notification: {e}"))?;
    }
    Ok(())
}

// ── Update check ─────────────────────────────────────────────────────────────

/// Numeric semver-style comparison of the running version against a release
/// tag (leading `v` optional). Malformed tags are never "newer".
fn is_newer_version(current: &str, latest_tag: &str) -> bool {
    fn parse(v: &str) -> Option<Vec<i64>> {
        let v = v.trim().trim_start_matches('v');
        if v.is_empty() {
            return None;
        }
        v.split('.').map(|p| p.parse::<i64>().ok()).collect()
    }
    match (parse(current), parse(latest_tag)) {
        (Some(cur), Some(latest)) => latest > cur,
        _ => false,
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    pub url: String,
    pub update_available: bool,
}

pub async fn check_for_update_inner() -> anyhow::Result<UpdateInfo> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()?;
    let raw: serde_json::Value = client
        .get("https://api.github.com/repos/nosut/AniVault/releases/latest")
        // GitHub's API rejects requests without a User-Agent.
        .header("User-Agent", "AniVault")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let latest = raw
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let url = raw
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/nosut/AniVault/releases")
        .to_string();
    let update_available = is_newer_version(&current, &latest);
    Ok(UpdateInfo { current, latest, url, update_available })
}

#[tauri::command]
pub async fn check_for_update() -> Result<UpdateInfo, String> {
    check_for_update_inner().await.map_err(command_error)
}

// ── Ready to watch ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize)]
pub struct ReadyToWatchEntry {
    pub anime_id: i64,
    pub title: String,
    pub image_url: Option<String>,
    pub next_episode: i32,
    pub ready_count: i32,
    pub watched_episodes: i32,
    pub episode_count: Option<i32>,
}

/// Shows whose next unwatched episode exists in the file index, ordered by
/// most recently watched. `ready_count` is the total number of unwatched
/// episodes on disk (not necessarily consecutive).
fn ready_to_watch_entries(
    watching: Vec<ContinueWatchingRow>,
    files: &std::collections::HashMap<i64, std::collections::HashSet<i32>>,
) -> Vec<ReadyToWatchEntry> {
    let mut out: Vec<(i64, ReadyToWatchEntry)> = watching
        .into_iter()
        .filter_map(|w| {
            let eps = files.get(&w.anime_id)?;
            let next = w.watched_episodes + 1;
            if !eps.contains(&next) {
                return None;
            }
            let ready_count = eps.iter().filter(|&&e| e > w.watched_episodes).count() as i32;
            Some((
                w.last_watched_at,
                ReadyToWatchEntry {
                    anime_id: w.anime_id,
                    title: w.anime_title,
                    image_url: w.image_url,
                    next_episode: next,
                    ready_count,
                    watched_episodes: w.watched_episodes,
                    episode_count: w.episode_count,
                },
            ))
        })
        .collect();
    out.sort_by_key(|(last_watched, _)| -*last_watched);
    out.into_iter().map(|(_, e)| e).collect()
}

pub async fn get_ready_to_watch_inner(
    state: &EngineState,
) -> anyhow::Result<Vec<ReadyToWatchEntry>> {
    let watching = state.storage.continue_watching(50).await?;
    let ids: Vec<i64> = watching.iter().map(|w| w.anime_id).collect();
    let files: std::collections::HashMap<i64, std::collections::HashSet<i32>> = state
        .storage
        .file_index_for_anime_ids(&ids)
        .await?
        .into_iter()
        .map(|(id, rows)| {
            let eps = rows.iter().filter(|r| !r.ignored).filter_map(|r| r.episode).collect();
            (id, eps)
        })
        .collect();
    Ok(ready_to_watch_entries(watching, &files))
}

#[tauri::command]
pub async fn get_ready_to_watch(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<ReadyToWatchEntry>, String> {
    get_ready_to_watch_inner(&state).await.map_err(command_error)
}

#[tauri::command]
pub async fn continue_watching(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<ContinueWatchingRow>, String> {
    continue_watching_inner(&state).await.map_err(command_error)
}

// ── Collection ───────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize)]
pub struct CollectionEntry {
    pub anime_id: i64,
    pub title: String,
    pub image_url: Option<String>,
    pub status: String,
    pub watched_episodes: i32,
    pub episode_count: Option<i32>,
    pub downloaded_count: i32,
    pub max_downloaded_episode: i32,
    pub next_unwatched_episode: Option<i32>,
    pub next_episode_path: Option<String>,
    pub new_count: i32,
    pub last_indexed_at: i64,
}

/// Summarize one anime's downloaded episodes into a Collection row. Returns
/// `None` when the anime has no usable (non-ignored, numbered) files on disk —
/// those anime are not part of the downloaded collection.
pub fn collection_entry(row: &LibraryRow, files: &[FileIndexRow]) -> Option<CollectionEntry> {
    let mut eps: Vec<i32> = files
        .iter()
        .filter(|f| !f.ignored)
        .filter_map(|f| f.episode)
        .collect();
    if eps.is_empty() {
        return None;
    }
    let last_indexed_at = files
        .iter()
        .filter(|f| !f.ignored)
        .map(|f| f.indexed_at)
        .max()
        .unwrap_or(0);
    eps.sort_unstable();
    eps.dedup();
    let watched = row.watched_episodes;
    let next_unwatched_episode = eps.iter().copied().find(|&e| e > watched);
    let next_episode_path = next_unwatched_episode.and_then(|next| {
        files
            .iter()
            .find(|f| !f.ignored && f.episode == Some(next))
            .map(|f| f.file_path.clone())
    });
    Some(CollectionEntry {
        anime_id: row.anime_id,
        title: row.title.clone(),
        image_url: row.image_url.clone(),
        status: row.status.clone(),
        watched_episodes: watched,
        episode_count: row.episode_count,
        downloaded_count: eps.len() as i32,
        max_downloaded_episode: *eps.last().unwrap(),
        next_unwatched_episode,
        next_episode_path,
        new_count: eps.iter().filter(|&&e| e > watched).count() as i32,
        last_indexed_at,
    })
}

pub async fn get_collection_inner(state: &EngineState) -> anyhow::Result<Vec<CollectionEntry>> {
    // search_library("", None, …) returns every listed anime plus any anime with
    // non-ignored files (see its WHERE clause), so it is a superset of the
    // collection; collection_entry drops the ones without files.
    let library = state.storage.search_library("", None, i64::MAX, 0).await?;
    let ids: Vec<i64> = library.iter().map(|row| row.anime_id).collect();
    let files = state.storage.file_index_for_anime_ids(&ids).await?;
    Ok(library
        .iter()
        .filter_map(|row| collection_entry(row, files.get(&row.anime_id).map_or(&[][..], |f| f)))
        .collect())
}

#[tauri::command]
pub async fn get_collection(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<CollectionEntry>, String> {
    get_collection_inner(&state).await.map_err(command_error)
}

// Tauri command wrappers

#[tauri::command]
pub async fn get_calendar(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<CalendarEntry>, String> {
    get_calendar_inner(&state).await.map_err(command_error)
}

/// Rebuild the calendar now, for "Try again" on a calendar problem. The
/// cache is marked expired rather than deleted, so a source that still fails
/// falls back to the last schedule instead of a blank one.
pub async fn refresh_calendar_inner(state: &EngineState) -> anyhow::Result<Vec<CalendarEntry>> {
    if let Some(cache) = load_calendar_cache(state).await {
        save_calendar_cache(state, 0, &cache.entries).await;
    }
    get_calendar_inner(state).await
}

#[tauri::command]
pub async fn refresh_calendar(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<CalendarEntry>, String> {
    refresh_calendar_inner(&state).await.map_err(command_error)
}

pub async fn get_watch_history_inner(
    state: &EngineState,
    query: Option<String>,
    limit: i64,
    offset: i64,
) -> anyhow::Result<Vec<WatchHistoryFullRow>> {
    match query.filter(|q| !q.is_empty()) {
        Some(q) => state.storage.search_watch_history(&q, limit, offset).await,
        None => state.storage.list_all_watch_history(limit, offset).await,
    }
}

#[tauri::command]
pub async fn get_watch_history(
    query: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<WatchHistoryFullRow>, String> {
    get_watch_history_inner(&state, query, limit.unwrap_or(100), offset.unwrap_or(0))
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn get_engine_status(
    state: tauri::State<'_, EngineState>,
) -> Result<EngineStatus, String> {
    get_engine_status_inner(&state).await
}

// ── Migration command wrappers ─────────────────────────────────────────────

#[tauri::command]
pub async fn backup_database(state: tauri::State<'_, EngineState>) -> Result<String, String> {
    backup_database_inner(&state).await
}

#[tauri::command]
pub async fn discover_v1_data() -> Result<V1DataPaths, String> {
    discover_v1_data_inner().await
}

#[tauri::command]
pub async fn export_database(state: tauri::State<'_, EngineState>) -> Result<String, String> {
    export_database_inner(&state).await
}

#[tauri::command]
pub async fn import_database(
    json: String,
    state: tauri::State<'_, EngineState>,
) -> Result<MigrationReport, String> {
    import_database_inner(&state, json).await
}

#[tauri::command]
pub async fn preview_migration(
    state: tauri::State<'_, EngineState>,
) -> Result<MigrationReport, String> {
    preview_migration_inner(&state).await
}

#[tauri::command]
pub async fn restore_database(
    backup_path: String,
    app: tauri::AppHandle,
    state: tauri::State<'_, EngineState>,
) -> Result<String, String> {
    restore_database_inner(&state, backup_path).await?;
    // The pool is closed after a restore; relaunch so the app comes back up on
    // the restored database instead of erroring until a manual restart.
    app.restart()
}

#[tauri::command]
pub async fn run_migration(
    strategy: DuplicateStrategy,
    state: tauri::State<'_, EngineState>,
) -> Result<MigrationReport, String> {
    run_migration_inner(&state, strategy).await
}

#[tauri::command]
pub async fn get_setting(
    key: String,
    state: tauri::State<'_, EngineState>,
) -> Result<Option<serde_json::Value>, String> {
    get_setting_inner(&key, &state).await
}

#[tauri::command]
pub async fn set_setting(
    key: String,
    value: serde_json::Value,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    set_setting_inner(&key, value, &state).await
}

/// Background problems the user should see; the frontend polls this.
#[tauri::command]
pub async fn get_background_problems(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<crate::engine::problems::Problem>, String> {
    Ok(state.problems.current())
}

#[tauri::command]
pub async fn get_ui_prefs(state: tauri::State<'_, EngineState>) -> Result<UiPrefs, String> {
    get_ui_prefs_inner(&state).await
}

#[tauri::command]
pub async fn set_ui_pref(
    key: String,
    value: Option<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    set_ui_pref_inner(&key, value, &state).await
}

#[tauri::command]
pub async fn import_ui_prefs(
    prefs: std::collections::HashMap<String, String>,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    import_ui_prefs_inner(prefs, &state).await
}

#[tauri::command]
pub async fn delete_setting(
    key: String,
    state: tauri::State<'_, EngineState>,
) -> Result<bool, String> {
    delete_setting_inner(&key, &state).await
}

#[tauri::command]
pub async fn drain_engine_events(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<EngineEvent>, String> {
    drain_engine_events_inner(&state).await
}

#[tauri::command]
pub async fn start_tracking(
    state: tauri::State<'_, EngineState>,
) -> Result<TrackingStatus, String> {
    start_tracking_inner(&state).await
}

#[tauri::command]
pub async fn set_tracking_enabled(
    enabled: bool,
    state: tauri::State<'_, EngineState>,
) -> Result<TrackingStatus, String> {
    set_tracking_enabled_inner(enabled, &state).await
}

#[tauri::command]
pub async fn stop_tracking(state: tauri::State<'_, EngineState>) -> Result<TrackingStatus, String> {
    stop_tracking_inner(&state).await
}

#[tauri::command]
pub async fn get_tracking_status(
    state: tauri::State<'_, EngineState>,
) -> Result<TrackingStatus, String> {
    get_tracking_status_inner(&state).await
}

#[tauri::command]
pub async fn mark_episode_watched(
    anime_id: i64,
    episode: i32,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    mark_episode_watched_inner(anime_id, episode, &state).await
}

#[tauri::command]
pub async fn list_recent_history(
    limit: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<WatchHistoryRow>, String> {
    list_recent_history_inner(limit, &state).await
}

#[tauri::command]
pub async fn identify_file(
    file_path: String,
    window_title: Option<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<RecognitionResult, String> {
    identify_file_inner(&file_path, window_title.as_deref(), &state).await
}

#[tauri::command]
pub async fn confirm_identification(
    file_path: String,
    anime_id: i64,
    episode: i32,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    confirm_identification_inner(&file_path, anime_id, episode, &state).await
}

#[tauri::command]
pub async fn list_known_files(
    limit: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<crate::engine::storage::KnownFileRow>, String> {
    list_known_files_inner(limit, &state).await
}

/// Persistently ignore (tombstone) or un-ignore a known file so the library
/// scanner and rematch never re-index/re-match it.
#[tauri::command]
pub async fn set_known_file_ignored(
    file_path: String,
    ignored: bool,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    state
        .storage
        .set_file_index_ignored(&file_path, ignored)
        .await
        .map_err(command_error)
}

/// Delete a file from the index. Note: a file still present on disk will be
/// re-indexed on the next library scan — use `set_known_file_ignored` to
/// suppress a file permanently.
#[tauri::command]
pub async fn delete_known_file(
    file_path: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    state
        .storage
        .delete_file_index(&file_path)
        .await
        .map_err(command_error)
}

/// Manually map a known file to an anime + episode at full confidence, then
/// re-match the unmatched files in the same folder so siblings inherit the
/// mapping immediately. Unlike `confirm_identification`, this is a management
/// write and does not emit a playback identification event.
pub async fn set_known_file_mapping_inner(
    state: &EngineState,
    file_path: &str,
    anime_id: i64,
    episode: i32,
) -> anyhow::Result<()> {
    let now = unix_now_inner()?;
    state
        .storage
        .upsert_file_index(
            file_path,
            Some(anime_id),
            episode,
            100,
            MappingSource::Manual,
            now,
        )
        .await?;
    let dirs = crate::engine::library_scanner::parent_dirs(&[file_path.to_string()]);
    crate::engine::library_scanner::rematch_unmatched_in_dirs(&state.storage, &dirs).await?;
    Ok(())
}

#[tauri::command]
pub async fn set_known_file_mapping(
    file_path: String,
    anime_id: i64,
    episode: i32,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    set_known_file_mapping_inner(&state, &file_path, anime_id, episode)
        .await
        .map_err(command_error)
}

/// One entry of a bulk mapping request.
#[derive(serde::Deserialize)]
pub struct FileMappingInput {
    pub file_path: String,
    pub anime_id: i64,
    pub episode: i32,
}

/// Bulk manual mapping — map many files to anime + episode at once (one
/// transaction), then sweep unmatched siblings in the affected folders.
pub async fn set_known_file_mappings_inner(
    state: &EngineState,
    mappings: Vec<FileMappingInput>,
) -> anyhow::Result<usize> {
    let now = unix_now_inner()?;
    let tuples: Vec<(String, i64, i32)> = mappings
        .into_iter()
        .map(|m| (m.file_path, m.anime_id, m.episode))
        .collect();
    let count = tuples.len();
    state
        .storage
        .upsert_file_mappings(&tuples, MappingSource::Manual, now)
        .await?;
    let paths: Vec<String> = tuples.into_iter().map(|(p, _, _)| p).collect();
    let dirs = crate::engine::library_scanner::parent_dirs(&paths);
    crate::engine::library_scanner::rematch_unmatched_in_dirs(&state.storage, &dirs).await?;
    Ok(count)
}

#[tauri::command]
pub async fn set_known_file_mappings(
    mappings: Vec<FileMappingInput>,
    state: tauri::State<'_, EngineState>,
) -> Result<usize, String> {
    set_known_file_mappings_inner(&state, mappings)
        .await
        .map_err(command_error)
}

/// Bulk ignore / un-ignore.
#[tauri::command]
pub async fn set_known_files_ignored(
    file_paths: Vec<String>,
    ignored: bool,
    state: tauri::State<'_, EngineState>,
) -> Result<usize, String> {
    let count = file_paths.len();
    state
        .storage
        .set_file_indexes_ignored(&file_paths, ignored)
        .await
        .map_err(command_error)?;
    Ok(count)
}

/// Bulk delete of index rows.
#[tauri::command]
pub async fn delete_known_files(
    file_paths: Vec<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<usize, String> {
    let count = file_paths.len();
    state
        .storage
        .delete_file_indexes(&file_paths)
        .await
        .map_err(command_error)?;
    Ok(count)
}

/// A file's mapping as it was before it was unmapped.
#[derive(serde::Deserialize)]
pub struct UnmappedFile {
    pub file_path: String,
    pub anime_id: i64,
    pub episode: i32,
    pub confidence: i32,
    pub mapping_source: MappingSource,
}

/// Undo an unmap: put back each file's mapping, unless it has another by now.
pub async fn restore_unmapped_files_inner(files: Vec<UnmappedFile>, state: &EngineState) -> anyhow::Result<usize> {
    let now = unix_now_inner()?;
    let mut restored = 0;
    for f in files {
        let mapped = state.storage.get_file_index(&f.file_path).await?.is_some_and(|r| r.anime_id.is_some());
        if mapped {
            continue;
        }
        state
            .storage
            .upsert_file_index(&f.file_path, Some(f.anime_id), f.episode, f.confidence, f.mapping_source, now)
            .await?;
        restored += 1;
    }
    Ok(restored)
}

#[tauri::command]
pub async fn restore_unmapped_files(
    files: Vec<UnmappedFile>,
    state: tauri::State<'_, EngineState>,
) -> Result<usize, String> {
    restore_unmapped_files_inner(files, &state).await.map_err(command_error)
}

/// The backups that can be restored, newest first.
#[tauri::command]
pub async fn list_backups(state: tauri::State<'_, EngineState>) -> Result<Vec<backup::BackupFile>, String> {
    Ok(backup::list_backups(&state.storage.database_path()))
}

/// Unmap files from their anime (returns them to the Unmapped pool). Used by the
/// detail page to remove wrongly-mapped episode files.
#[tauri::command]
pub async fn unmap_known_files(
    file_paths: Vec<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<usize, String> {
    let count = file_paths.len();
    state
        .storage
        .unmap_file_indexes(&file_paths)
        .await
        .map_err(command_error)?;
    Ok(count)
}

/// Ask where to save a JSON export, then write it. Returns the saved path, or
/// None when the user cancels the dialog.
#[tauri::command]
pub async fn export_database_to_file(
    app: tauri::AppHandle,
    state: tauri::State<'_, EngineState>,
) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let default_name = format!("anivault-export-{}.json", chrono::Local::now().format("%Y-%m-%d"));
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter("AniVault export", &["json"])
        .set_file_name(&default_name)
        .save_file(move |res| {
            let _ = tx.send(res);
        });
    let Some(path) = rx
        .await
        .map_err(|e| e.to_string())?
        .and_then(|fp| fp.into_path().ok())
    else {
        return Ok(None);
    };
    backup::export_database_to_path(&state.storage, &path)
        .await
        .map_err(command_error)?;
    Ok(Some(path.to_string_lossy().to_string()))
}

/// Ask for a JSON export to import, then import it. Returns the report, or
/// None when the user cancels the dialog.
#[tauri::command]
pub async fn import_database_from_file(
    app: tauri::AppHandle,
    state: tauri::State<'_, EngineState>,
) -> Result<Option<MigrationReport>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .add_filter("AniVault export", &["json"])
        .pick_file(move |res| {
            let _ = tx.send(res);
        });
    let Some(path) = rx
        .await
        .map_err(|e| e.to_string())?
        .and_then(|fp| fp.into_path().ok())
    else {
        return Ok(None);
    };
    backup::import_database_from_path(&state.storage, &path)
        .await
        .map(Some)
        .map_err(command_error)
}

/// Show a native folder-picker dialog; returns the chosen path (or None if cancelled).
#[tauri::command]
pub async fn pick_folder(app: tauri::AppHandle) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog().file().pick_folder(move |res| {
        let _ = tx.send(res);
    });
    let picked = rx.await.map_err(|e| e.to_string())?;
    Ok(picked
        .and_then(|fp| fp.into_path().ok())
        .map(|p| p.to_string_lossy().to_string()))
}

/// Map every video file inside `folder` (recursively) to `anime_id` at full
/// confidence, with the episode number parsed from each filename. Used by the
/// detail page's "Map folder" so a series/season folder tracks to that anime.
/// What Map folder did: the files mapped, and the subfolders it couldn't
/// read (whose files were not mapped), so a partial result isn't reported
/// as complete.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MapFolderReport {
    pub mapped: usize,
    pub unreadable: Vec<String>,
}

pub async fn map_folder_to_anime_inner(
    folder: &str,
    anime_id: i64,
    state: &EngineState,
) -> anyhow::Result<MapFolderReport> {
    let path = std::path::Path::new(folder);
    if !path.is_dir() {
        anyhow::bail!("Folder does not exist: {folder}");
    }
    if path.parent().is_none() {
        anyhow::bail!("Refusing to scan a filesystem root: {folder}");
    }

    let mut files: Vec<std::path::PathBuf> = Vec::new();
    let mut errs: Vec<String> = Vec::new();
    library_scanner::find_video_files(path, &mut files, &mut errs);

    let mappings: Vec<(String, i64, i32)> = files
        .iter()
        .map(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let episode = crate::engine::parser::parse_filename(name, None)
                .map(|pf| pf.episode_number)
                .filter(|e| *e > 0)
                .unwrap_or(0);
            (p.to_string_lossy().to_string(), anime_id, episode)
        })
        .collect();

    let now = unix_now_inner()?;
    state
        .storage
        .upsert_file_mappings(&mappings, MappingSource::Manual, now)
        .await?;
    Ok(MapFolderReport { mapped: mappings.len(), unreadable: errs })
}

#[tauri::command]
pub async fn map_folder_to_anime(
    folder: String,
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<MapFolderReport, String> {
    map_folder_to_anime_inner(&folder, anime_id, &state)
        .await
        .map_err(command_error)
}

pub async fn import_anilist_anime_inner(
    state: &EngineState,
    anime_id: i64,
    status: Option<&str>,
) -> anyhow::Result<bool> {
    import_anime_from_anilist(state, anime_id).await?;
    add_to_list(state, anime_id, status).await
}

/// Put a show that is already stored on the list, and on AniList too when a
/// status was asked for; without one it is just "watching" here. Returns
/// whether it was added: a show already listed keeps its status and progress.
pub async fn add_to_list(state: &EngineState, anime_id: i64, status: Option<&str>) -> anyhow::Result<bool> {
    if state.storage.get_list_entry(anime_id).await?.is_some() {
        return Ok(false);
    }
    state
        .storage
        .upsert_list_entry_progress(anime_id, status.unwrap_or("watching"), 0, unix_now_inner()?)
        .await?;
    if status.is_some() {
        crate::engine::sync_worker::enqueue_anilist_sync(state, anime_id).await;
    }
    Ok(true)
}

/// Import an anime from AniList by id (used when the file manager's "search
/// AniList" flow maps a file to a show not yet in the local library) and add it
/// to the library as `status`, "watching" unless told otherwise.
#[tauri::command]
pub async fn import_anilist_anime(
    anime_id: i64,
    status: Option<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<bool, String> {
    import_anilist_anime_inner(&state, anime_id, status.as_deref())
        .await
        .map_err(command_error)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DeepMatchReport {
    pub groups_total: usize,
    pub groups_matched: usize,
    pub files_mapped: usize,
    pub unmatched: Vec<String>,
}

/// Does a token look like a `SxxExx` season/episode marker (e.g. `S01E02`,
/// `S01E01-02-03`)? Used to split a series name off a Sonarr-style filename.
fn is_season_episode_token(tok: &str) -> bool {
    let b = tok.trim().as_bytes();
    let mut i = 0;
    if i >= b.len() || !(b[i] == b'S' || b[i] == b's') {
        return false;
    }
    i += 1;
    let s_digits = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == s_digits {
        return false;
    }
    if i >= b.len() || !(b[i] == b'E' || b[i] == b'e') {
        return false;
    }
    i += 1;
    let e_digits = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    i != e_digits
}

/// The show and season a file belongs to, for bulk matching: the filename
/// before its `SxxExx` marker, else the nearest folder that isn't just
/// "Season 2" or "Specials", else the bare filename. Season 0 is specials;
/// `None` means nothing named one. `roots` are the library folders, whose own
/// names say nothing about a show.
fn deep_match_group(path: &str, roots: &[String]) -> (String, Option<i32>) {
    let path = std::path::Path::new(path);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    let mut season = None;
    let mut title_parts: Vec<&str> = Vec::new();
    for part in stem.split(" - ") {
        if is_season_episode_token(part) {
            season = part.trim()[1..].split(['E', 'e']).next().and_then(|s| s.parse().ok());
            break;
        }
        title_parts.push(part);
    }
    let title = title_parts.join(" - ").trim().to_string();
    if !title.is_empty() && season.is_some() {
        return (title, season);
    }
    for dir in path.ancestors().skip(1) {
        if roots.iter().any(|r| std::path::Path::new(r) == dir) {
            break;
        }
        let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
            break;
        };
        let marker = match name.to_lowercase().as_str() {
            "specials" | "special" => Some(0),
            _ => library_scanner::season_marker(name),
        };
        match marker {
            Some(n) => season = season.or(Some(n)),
            None => return (name.to_string(), season),
        }
    }
    (stem.to_string(), season)
}

/// What to search AniList for to find a group's entry.
fn deep_match_query(title: &str, season: Option<i32>) -> String {
    match season {
        Some(n) if n > 1 => format!("{title} Season {n}"),
        _ => title.to_string(),
    }
}

/// The search result that confidently is `title`'s given season. AniList has a
/// separate entry per season, so an entry naming another season never matches,
/// and specials (season 0) are left for the user.
fn best_deep_match<'a>(
    title: &str,
    season: Option<i32>,
    results: &'a [crate::engine::anilist::client::SearchAnimeResult],
) -> Option<&'a crate::engine::anilist::client::SearchAnimeResult> {
    use crate::engine::matcher::score_titles_json;
    use crate::engine::parser::season_in_title;
    const AUTO_THRESHOLD: u8 = 80;

    // A folder may name the season itself ("Show 2nd Season").
    let wanted = season.or_else(|| season_in_title(title)).unwrap_or(1);
    if wanted == 0 {
        return None;
    }
    let mut best = None;
    let mut best_score = AUTO_THRESHOLD - 1;
    for r in results {
        let named = r
            .title
            .as_ref()
            .and_then(|t| [&t.english, &t.romaji].into_iter().flatten().find_map(|t| season_in_title(t)));
        let titles = titles_json_from_search(r);
        let score = if named.is_some_and(|n| n != wanted) {
            0
        } else if wanted == 1 || named == Some(wanted) {
            score_titles_json(title, &titles)
        } else {
            // Nothing in the main titles names the season; a synonym may.
            [format!("{title} Season {wanted}"), format!("{title} {wanted}")]
                .iter()
                .map(|q| score_titles_json(q, &titles))
                .max()
                .unwrap_or(0)
        };
        if score > best_score {
            best_score = score;
            best = Some(r);
        }
    }
    best
}

fn titles_json_from_search(r: &crate::engine::anilist::client::SearchAnimeResult) -> String {
    let t = r.title.as_ref();
    serde_json::json!({
        "romaji": t.and_then(|x| x.romaji.clone()).unwrap_or_default(),
        "english": t.and_then(|x| x.english.clone()),
        "japanese": t.and_then(|x| x.native.clone()),
        "synonyms": r.synonyms.clone().unwrap_or_default(),
    })
    .to_string()
}

/// Upsert an anime into the library directly from a search result — no extra
/// `Media(id)` round-trip — and add a "watching" list entry if it isn't already
/// tracked. Used by bulk deep-match so a matched series costs only the (batched)
/// search request, not a second per-series AniList call.
async fn import_search_result_as_watching(
    state: &EngineState,
    r: &crate::engine::anilist::client::SearchAnimeResult,
    now: i64,
) -> anyhow::Result<()> {
    let titles_json = titles_json_from_search(r);
    let image = r.cover_image.as_ref().and_then(|c| c.large.as_deref());
    state
        .storage
        .upsert_anime_full(
            r.id,
            &titles_json,
            r.episodes.unwrap_or(0),
            image,
            None,
            Some("ANIME"),
            r.status.as_deref(),
            now,
        )
        .await?;
    if state.storage.get_list_entry(r.id).await?.is_none() {
        state
            .storage
            .upsert_list_entry_progress(r.id, "watching", 0, now)
            .await?;
    }
    Ok(())
}

async fn search_multi_with_retry(
    client: &AniListClient,
    chunk: &[String],
) -> anyhow::Result<Vec<Vec<crate::engine::anilist::client::SearchAnimeResult>>> {
    let mut attempt = 0u8;
    loop {
        match client.search_anime_multi(chunk).await {
            Ok(v) => return Ok(v),
            Err(e) => {
                if e.to_string().contains("429") && attempt < 3 {
                    attempt += 1;
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    continue;
                }
                return Err(e);
            }
        }
    }
}

pub async fn deep_match_via_anilist_inner(state: &EngineState) -> anyhow::Result<DeepMatchReport> {
    let token = auth::load_token(&state.storage)
        .await?
        .ok_or_else(|| anyhow::anyhow!("not connected to AniList"))?;
    let client = AniListClient::new(token);
    let now = unix_now_inner()?;

    // Group unmapped, non-ignored files by series.
    let files = state.storage.list_file_index(100_000, 0).await?;
    let roots = library_scanner::get_library_folders(&state.storage).await?;
    let mut groups: std::collections::HashMap<(String, Option<i32>), Vec<(String, Option<i32>)>> =
        std::collections::HashMap::new();
    for f in &files {
        if f.ignored || f.anime_id.is_some() {
            continue;
        }
        let episode = f.episode.filter(|e| *e > 0).or_else(|| {
            let name = std::path::Path::new(&f.file_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&f.file_path);
            crate::engine::parser::parse_filename(name, None)
                .map(|p| p.episode_number)
                .filter(|e| *e > 0)
        });
        let key = deep_match_group(&f.file_path, &roots);
        groups
            .entry(key)
            .or_default()
            .push((f.file_path.clone(), episode));
    }

    let groups_total = groups.len();
    let mut groups_matched = 0usize;
    let mut files_mapped = 0usize;
    let mut unmatched: Vec<String> = Vec::new();

    const BATCH: usize = 8;

    let keys: Vec<(String, Option<i32>)> = groups.keys().cloned().collect();
    let total_chunks = keys.len().div_ceil(BATCH);
    for (chunk_i, chunk) in keys.chunks(BATCH).enumerate() {
        let queries: Vec<String> = chunk.iter().map(|(t, s)| deep_match_query(t, *s)).collect();
        let results = search_multi_with_retry(&client, &queries).await?;
        for (ki, key) in chunk.iter().enumerate() {
            let best = results.get(ki).and_then(|found| best_deep_match(&key.0, key.1, found));
            match best {
                Some(r) => {
                    // Import straight from the search result — no extra Media(id)
                    // AniList call — then map the whole series locally.
                    import_search_result_as_watching(state, r, now).await?;
                    if let Some(group_files) = groups.get(key) {
                        let mappings: Vec<(String, i64, i32)> = group_files
                            .iter()
                            // An unknown episode stays unknown (0), except in a
                            // movie, where there is only one it can be.
                            .map(|(p, ep)| {
                                (p.clone(), r.id, ep.unwrap_or(i32::from(r.episodes == Some(1))))
                            })
                            .collect();
                        state
                            .storage
                            .upsert_file_mappings(&mappings, MappingSource::Automatic, now)
                            .await?;
                        groups_matched += 1;
                        files_mapped += group_files.len();
                    }
                }
                None => unmatched.push(match key.1 {
                    Some(0) => format!("{} (specials)", key.0),
                    _ => deep_match_query(&key.0, key.1),
                }),
            }
        }

        // Throttle between batches to stay under AniList's ~30 req/min limit
        // (~24/min here). `query()` additionally honors 429 Retry-After as a
        // backstop if we still get limited.
        if chunk_i + 1 < total_chunks {
            tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
        }
    }

    unmatched.sort();
    Ok(DeepMatchReport {
        groups_total,
        groups_matched,
        files_mapped,
        unmatched,
    })
}

/// Bulk auto-match every unmapped file against AniList search: group by series,
/// import strong matches into the library ("watching") and map all their files.
#[tauri::command]
pub async fn deep_match_via_anilist(
    state: tauri::State<'_, EngineState>,
) -> Result<DeepMatchReport, String> {
    deep_match_via_anilist_inner(&state)
        .await
        .map_err(command_error)
}

// ── AniList command wrappers ────────────────────────────────────────────────

#[tauri::command]
pub async fn connect_anilist_oauth(
    client_id: String,
    client_secret: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    connect_anilist_oauth_inner(client_id, client_secret, &state)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn store_anilist_token(
    state: tauri::State<'_, EngineState>,
    token: String,
) -> Result<(), String> {
    store_anilist_token_inner(&token, &state)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn disconnect_anilist(state: tauri::State<'_, EngineState>) -> Result<(), String> {
    disconnect_anilist_inner(&state)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn import_anilist_library(
    state: tauri::State<'_, EngineState>,
) -> Result<ImportReport, String> {
    import_anilist_library_inner(&state)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_anilist_connection_status(
    state: tauri::State<'_, EngineState>,
) -> Result<bool, String> {
    get_anilist_connection_status_inner(&state)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_anilist_token_invalid(state: tauri::State<'_, EngineState>) -> Result<bool, String> {
    get_anilist_token_invalid_inner(&state)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn retry_blocked_sync(state: tauri::State<'_, EngineState>) -> Result<u64, String> {
    retry_blocked_sync_inner(&state)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn get_sync_status(state: tauri::State<'_, EngineState>) -> Result<SyncStatus, String> {
    get_sync_status_inner(&state)
        .await
        .map_err(|e| e.to_string())
}

pub async fn trigger_sync_inner(state: &EngineState) -> anyhow::Result<SyncResult> {
    let (pending_before, _, _) = state.storage.sync_status_counts("anilist").await?;
    crate::engine::sync_worker::drain_and_report(state).await?;
    let (pending_after, failed, _) = state.storage.sync_status_counts("anilist").await?;
    Ok(SyncResult {
        processed: (pending_before as usize).saturating_sub(pending_after as usize),
        failed: failed as usize,
    })
}

#[tauri::command]
pub async fn trigger_sync(state: tauri::State<'_, EngineState>) -> Result<SyncResult, String> {
    trigger_sync_inner(&state).await.map_err(command_error)
}

// ── Library command wrappers ───────────────────────────────────────────────

#[tauri::command]
pub async fn search_library(
    query: String,
    status_filter: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<LibraryRow>, String> {
    search_library_inner(
        query,
        status_filter,
        limit.unwrap_or(50),
        offset.unwrap_or(0),
        &state,
    )
    .await
    .map_err(command_error)
}

#[tauri::command]
pub async fn get_library_stats(
    state: tauri::State<'_, EngineState>,
) -> Result<LibraryStats, String> {
    get_library_stats_inner(&state).await.map_err(command_error)
}

#[tauri::command]
pub async fn get_library_ids(state: tauri::State<'_, EngineState>) -> Result<Vec<i64>, String> {
    get_library_ids_inner(&state).await.map_err(command_error)
}

#[tauri::command]
pub async fn fetch_anime_detail(
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<AnimeDetailResponse, String> {
    fetch_anime_detail_inner(anime_id, &state)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn update_list_entry(
    anime_id: i64,
    status: Option<String>,
    watched_episodes: Option<i32>,
    score: Option<i32>,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    update_list_entry_inner(anime_id, status, watched_episodes, score, &state)
        .await
        .map_err(command_error)
}

// ── Library scanner command wrappers ────────────────────────────────────────

#[tauri::command]
pub async fn get_library_folders(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<String>, String> {
    get_library_folders_inner(&state)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn set_library_folders(
    folders: Vec<String>,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    set_library_folders_inner(&state, folders)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn scan_library_folders(
    state: tauri::State<'_, EngineState>,
) -> Result<library_scanner::LibraryScanReport, String> {
    scan_library_folders_inner(&state)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn rescan_anime_files(
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<library_scanner::LibraryScanReport, String> {
    rescan_anime_files_inner(&state, anime_id)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn repair_anime_file_mappings(
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<FileMappingRepairReport, String> {
    repair_anime_file_mappings_inner(&state, anime_id)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn get_episode_files_bulk(
    anime_ids: Vec<i64>,
    state: tauri::State<'_, EngineState>,
) -> Result<std::collections::HashMap<i64, Vec<FileIndexRow>>, String> {
    get_episode_files_bulk_inner(&state, anime_ids)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn get_episode_files(
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<FileIndexRow>, String> {
    get_episode_files_inner(&state, anime_id)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn open_episode_file(path: String) -> Result<(), String> {
    open_episode_file_inner(path).await.map_err(command_error)
}

#[tauri::command]
pub async fn open_containing_folder(path: String) -> Result<(), String> {
    library_scanner::open_containing_folder(&path).map_err(command_error)
}

// ── Sonarr command wrappers ─────────────────────────────────────────────────

#[tauri::command]
pub async fn list_sonarr_series(
    state: tauri::State<'_, EngineState>,
) -> Result<Vec<crate::engine::storage::SonarrSeriesListRow>, String> {
    state
        .storage
        .list_sonarr_series()
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn connect_sonarr(
    url: String,
    api_key: String,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    connect_sonarr_inner(&url, &api_key, &state)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn disconnect_sonarr(state: tauri::State<'_, EngineState>) -> Result<(), String> {
    disconnect_sonarr_inner(&state).await.map_err(command_error)
}

#[tauri::command]
pub async fn get_sonarr_status(
    state: tauri::State<'_, EngineState>,
) -> Result<SonarrStatus, String> {
    get_sonarr_status_inner(&state).await.map_err(command_error)
}

#[tauri::command]
pub async fn import_sonarr_series(
    state: tauri::State<'_, EngineState>,
) -> Result<crate::engine::sonarr::import::ImportReport, String> {
    import_sonarr_series_inner(&state)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn get_sonarr_availability(
    anime_id: i64,
    state: tauri::State<'_, EngineState>,
) -> Result<Option<SonarrAvailabilityResponse>, String> {
    get_sonarr_availability_inner(anime_id, &state)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn remap_sonarr(
    sonarr_id: i64,
    anime_id: Option<i64>,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    remap_sonarr_inner(sonarr_id, anime_id, &state)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn test_sonarr_connection(url: String, api_key: String) -> Result<(), String> {
    test_sonarr_connection_inner(&url, &api_key)
        .await
        .map_err(command_error)
}

// ── Session commands ────────────────────────────────────────────────────────

#[tauri::command]
pub async fn get_session_state(
    state: tauri::State<'_, EngineState>,
) -> Result<SessionState, String> {
    get_session_state_inner(&state).await.map_err(command_error)
}

#[tauri::command]
pub async fn toggle_pause_tracking(
    app: tauri::AppHandle,
    state: tauri::State<'_, EngineState>,
) -> Result<SessionState, String> {
    let session = toggle_pause_tracking_inner(&state)
        .await
        .map_err(command_error)?;
    // Keep the tray menu's pause label in sync when toggled from the UI.
    crate::update_tray_pause_label(&app, session.paused);
    Ok(session)
}

#[tauri::command]
pub async fn get_launch_on_startup(state: tauri::State<'_, EngineState>) -> Result<bool, String> {
    get_launch_on_startup_inner(&state)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn set_launch_on_startup(
    enabled: bool,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    set_launch_on_startup_inner(enabled, &state)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn get_start_in_tray(state: tauri::State<'_, EngineState>) -> Result<bool, String> {
    get_start_in_tray_inner(&state).await.map_err(command_error)
}

#[tauri::command]
pub async fn set_start_in_tray(
    enabled: bool,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    set_start_in_tray_inner(enabled, &state)
        .await
        .map_err(command_error)
}

/// First downloaded, non-ignored episode strictly greater than `watched`.
pub fn up_next_from(
    anime_id: i64,
    title: String,
    image_url: Option<String>,
    watched: i32,
    files: &[FileIndexRow],
) -> Option<UpNext> {
    let mut cands: Vec<(i32, &str)> = files
        .iter()
        .filter(|f| !f.ignored)
        .filter_map(|f| f.episode.map(|e| (e, f.file_path.as_str())))
        .collect();
    cands.sort_by_key(|(e, _)| *e);
    cands
        .into_iter()
        .find(|(e, _)| *e > watched)
        .map(|(episode, path)| UpNext {
            anime_id,
            title,
            image_url,
            episode,
            file_path: path.to_string(),
        })
}

pub async fn get_up_next_inner(
    state: &EngineState,
    anime_id: i64,
    after: Option<i32>,
) -> anyhow::Result<Option<UpNext>> {
    let Some((title, image_url, watched)) = state.storage.up_next_meta(anime_id).await? else {
        return Ok(None);
    };
    let files = state.storage.file_index_by_anime(anime_id).await?;
    // `after` is the episode that just finished playing. Without it, fall back to
    // recorded progress — which is also what keeps rewatches from returning None.
    Ok(up_next_from(
        anime_id,
        title,
        image_url,
        after.unwrap_or(watched),
        &files,
    ))
}

#[tauri::command]
pub async fn get_up_next(
    anime_id: i64,
    after: Option<i32>,
    state: tauri::State<'_, EngineState>,
) -> Result<Option<UpNext>, String> {
    get_up_next_inner(&state, anime_id, after)
        .await
        .map_err(command_error)
}

#[tauri::command]
pub async fn notify_up_next(
    title: String,
    episode: i32,
    state: tauri::State<'_, EngineState>,
) -> Result<(), String> {
    if let Some(ref handle) = state.app_handle {
        handle
            .notification()
            .builder()
            .title("Up Next")
            .body(format!("{title} — Episode {episode} is ready to play"))
            .show()
            .map_err(|e| format!("Windows couldn't show the notification: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calendar_entry(anime_id: i64, next_episode: Option<i32>) -> CalendarEntry {
        CalendarEntry {
            anime_id,
            title: "Test".to_string(),
            image_url: None,
            episode_count: None,
            progress: None,
            next_episode,
            airing_at: None,
            time_until_airing: None,
            has_file: false,
            watched: false,
        }
    }

    fn watching_row(anime_id: i64, title: &str, watched: i32, last_watched_at: i64) -> ContinueWatchingRow {
        ContinueWatchingRow {
            anime_id,
            anime_title: title.to_string(),
            image_url: None,
            watched_episodes: watched,
            episode_count: None,
            last_watched_at,
        }
    }

    fn lib_row(anime_id: i64, title: &str, watched: i32, episode_count: Option<i32>) -> LibraryRow {
        LibraryRow {
            anime_id,
            title: title.to_string(),
            status: "watching".to_string(),
            watched_episodes: watched,
            episode_count,
            score: None,
            image_url: None,
            season: None,
            season_year: None,
            airing_status: None,
        }
    }

    fn file_row(anime_id: i64, episode: Option<i32>, indexed_at: i64, ignored: bool) -> FileIndexRow {
        FileIndexRow {
            file_path: format!("C:/lib/a{anime_id}/e{}.mkv", episode.unwrap_or(0)),
            anime_id: Some(anime_id),
            episode,
            confidence: 100,
            mapping_source: MappingSource::from_db("manual"),
            indexed_at,
            ignored,
        }
    }

    #[test]
    fn collection_entry_summarizes_downloaded_episodes() {
        let row = lib_row(1, "Frieren", 2, Some(4));
        let files = vec![
            file_row(1, Some(1), 100, false),
            file_row(1, Some(2), 200, false),
            file_row(1, Some(3), 300, false),
            file_row(1, Some(4), 400, false),
        ];
        let e = collection_entry(&row, &files).expect("has files");
        assert_eq!(e.downloaded_count, 4);
        assert_eq!(e.max_downloaded_episode, 4);
        assert_eq!(e.next_unwatched_episode, Some(3));
        assert_eq!(e.new_count, 2);
        assert_eq!(e.last_indexed_at, 400);
        let path = e.next_episode_path.expect("has a next episode file");
        assert!(path.contains("e3"), "path should point at episode 3's file: {path}");
    }

    #[test]
    fn collection_entry_skips_anime_with_no_usable_files() {
        let row = lib_row(2, "No Files", 0, Some(12));
        assert!(collection_entry(&row, &[]).is_none());
        // ignored / episode-less files don't count
        let junk = vec![file_row(2, None, 50, false), file_row(2, Some(1), 60, true)];
        assert!(collection_entry(&row, &junk).is_none());
    }

    #[test]
    fn collection_entry_has_no_next_episode_path_when_fully_watched() {
        let row = lib_row(4, "Caught Up", 2, Some(2));
        let files = vec![
            file_row(4, Some(1), 10, false),
            file_row(4, Some(2), 20, false),
        ];
        let e = collection_entry(&row, &files).expect("has files");
        assert_eq!(e.next_unwatched_episode, None);
        assert_eq!(e.next_episode_path, None);
    }

    #[test]
    fn collection_entry_dedupes_and_handles_unknown_total() {
        let row = lib_row(3, "Dupes", 0, None);
        let files = vec![
            file_row(3, Some(1), 10, false),
            file_row(3, Some(1), 20, false), // duplicate episode number
            file_row(3, Some(2), 30, false),
        ];
        let e = collection_entry(&row, &files).expect("has files");
        assert_eq!(e.downloaded_count, 2, "duplicate episode counted once");
        assert_eq!(e.next_unwatched_episode, Some(1));
    }

    #[test]
    fn ready_to_watch_lists_shows_whose_next_unwatched_episode_has_a_file() {
        let watching = vec![
            watching_row(1, "Next Ready", 2, 300),   // eps 3,4 on disk → ready, count 2
            watching_row(2, "Gap Only", 5, 200),     // only ep 8 on disk → next (6) not ready
            watching_row(3, "Nothing New", 4, 100),  // only watched eps on disk
        ];
        let mut files: std::collections::HashMap<i64, std::collections::HashSet<i32>> =
            std::collections::HashMap::new();
        files.insert(1, [3, 4].into_iter().collect());
        files.insert(2, [8].into_iter().collect());
        files.insert(3, [1, 2, 3, 4].into_iter().collect());

        let ready = ready_to_watch_entries(watching, &files);

        assert_eq!(ready.len(), 1, "only the show with its next episode on disk is ready");
        assert_eq!(ready[0].anime_id, 1);
        assert_eq!(ready[0].next_episode, 3);
        assert_eq!(ready[0].ready_count, 2, "counts all unwatched episodes on disk");
    }

    #[test]
    fn ready_to_watch_orders_by_most_recently_watched() {
        let watching = vec![
            watching_row(1, "Older", 1, 100),
            watching_row(2, "Newer", 1, 900),
        ];
        let mut files: std::collections::HashMap<i64, std::collections::HashSet<i32>> =
            std::collections::HashMap::new();
        files.insert(1, [2].into_iter().collect());
        files.insert(2, [2].into_iter().collect());

        let ready = ready_to_watch_entries(watching, &files);

        let ids: Vec<i64> = ready.iter().map(|r| r.anime_id).collect();
        assert_eq!(ids, vec![2, 1]);
    }

    #[test]
    fn newer_version_compares_numerically_and_tolerates_junk() {
        assert!(is_newer_version("1.0.7", "v1.0.8"));
        assert!(is_newer_version("1.0.7", "1.0.8"), "leading v is optional");
        assert!(is_newer_version("1.0.9", "v1.0.10"), "numeric, not lexicographic");
        assert!(is_newer_version("1.0.7", "v2.0.0"));
        assert!(is_newer_version("1.0.7", "v1.1.0"));

        assert!(!is_newer_version("1.0.7", "v1.0.7"));
        assert!(!is_newer_version("1.1.0", "v1.0.9"));
        assert!(!is_newer_version("1.0.7", "not-a-version"));
        assert!(!is_newer_version("1.0.7", ""));
    }

    #[test]
    fn future_page_keeps_only_shows_beyond_the_browsable_window() {
        // Current season: Summer 2026 (absolute index 2026*4 + 2).
        let current = season_abs_index("SUMMER", 2026).unwrap();

        // Inside the browsable window (current .. current+4): excluded.
        assert!(!is_future_page_entry(Some("SUMMER"), Some(2026), current));
        assert!(!is_future_page_entry(Some("FALL"), Some(2026), current));
        assert!(!is_future_page_entry(Some("SUMMER"), Some(2027), current));

        // Beyond the window: included.
        assert!(is_future_page_entry(Some("FALL"), Some(2027), current));
        assert!(is_future_page_entry(Some("WINTER"), Some(2029), current));

        // No season assigned (TBA), or unknown season string: included.
        assert!(is_future_page_entry(None, None, current));
        assert!(is_future_page_entry(Some("WINTER"), None, current));
        assert!(is_future_page_entry(None, Some(2028), current));

        // Unreleased but tagged with a past season (delayed show): included.
        assert!(is_future_page_entry(Some("SPRING"), Some(2025), current));
    }

    #[test]
    fn apply_has_file_marks_only_indexed_episodes() {
        let mut entries = vec![
            calendar_entry(10, Some(3)),
            calendar_entry(10, Some(4)),
            calendar_entry(20, Some(3)),
            calendar_entry(30, None),
        ];
        let files: std::collections::HashSet<(i64, i32)> = [(10, 3)].into_iter().collect();

        apply_has_file(&mut entries, &files);

        assert!(entries[0].has_file, "anime 10 ep 3 is in the file index");
        assert!(!entries[1].has_file, "anime 10 ep 4 has no file");
        assert!(!entries[2].has_file, "ep 3 of a different anime has no file");
        assert!(!entries[3].has_file, "entry without an episode number");
    }

    #[test]
    fn apply_watched_marks_history_hits_and_episodes_within_progress() {
        let mut entries = vec![
            calendar_entry(10, Some(3)), // 0: play record exists
            calendar_entry(10, Some(4)), // 1: no play record, no list progress
            calendar_entry(20, Some(5)), // 2: exactly at list progress
            calendar_entry(20, Some(6)), // 3: beyond list progress
            calendar_entry(30, Some(1)), // 4: no history and no list entry
            calendar_entry(40, None),    // 5: no episode number to judge
        ];
        let history: std::collections::HashSet<(i64, i32)> = [(10, 3)].into_iter().collect();
        let progress: std::collections::HashMap<i64, i32> = [(20, 5)].into_iter().collect();

        apply_watched(&mut entries, &history, &progress);

        assert!(entries[0].watched, "anime 10 ep 3 has a play record");
        assert!(!entries[1].watched, "anime 10 ep 4 was never played");
        assert!(entries[2].watched, "ep 5 with progress 5 is watched");
        assert!(!entries[3].watched, "ep 6 is past progress 5");
        assert!(!entries[4].watched, "anime 30 has neither history nor a list entry");
        assert!(!entries[5].watched, "entry without an episode number");
    }

    #[test]
    fn apply_watched_does_not_mark_episode_zero_from_progress_alone() {
        // next_episode: Some(0) (e.g. a Sonarr fallback special numbered 0)
        // must not be considered "watched" just because the show has some
        // nonzero list progress; ep <= p is trivially true at ep == 0.
        let mut entries = vec![calendar_entry(50, Some(0))];
        let history: std::collections::HashSet<(i64, i32)> = std::collections::HashSet::new();
        let progress: std::collections::HashMap<i64, i32> = [(50, 5)].into_iter().collect();

        apply_watched(&mut entries, &history, &progress);

        assert!(
            !entries[0].watched,
            "episode 0 must not be marked watched purely from nonzero progress"
        );
    }

    #[test]
    fn apply_watched_still_honors_exact_history_hit_for_episode_zero() {
        // The history-set branch requires an exact (anime_id, 0) match, i.e. a
        // genuine play record for episode 0 — that case is legitimately watched.
        let mut entries = vec![calendar_entry(60, Some(0))];
        let history: std::collections::HashSet<(i64, i32)> = [(60, 0)].into_iter().collect();
        let progress: std::collections::HashMap<i64, i32> = std::collections::HashMap::new();

        apply_watched(&mut entries, &history, &progress);

        assert!(
            entries[0].watched,
            "an exact play record for episode 0 is a genuine watch"
        );
    }

    #[test]
    fn calendar_entry_deserializes_a_cache_written_before_the_watched_field() {
        let json = r#"{"anime_id":1,"title":"T","image_url":null,"episode_count":null,
            "progress":null,"next_episode":3,"airing_at":null,"time_until_airing":null,
            "has_file":false}"#;
        let e: CalendarEntry =
            serde_json::from_str(json).expect("pre-existing calendar.cache must still parse");
        assert!(!e.watched, "missing field defaults to not watched");
    }

    #[test]
    fn sum_file_sizes_totals_existing_files_and_ignores_missing() {
        let dir = std::env::temp_dir().join(format!("av_size_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = dir.join("a.bin");
        let b = dir.join("b.bin");
        std::fs::write(&a, vec![0u8; 1000]).unwrap();
        std::fs::write(&b, vec![0u8; 2500]).unwrap();
        let missing = dir.join("gone.bin").to_string_lossy().to_string();

        let paths = vec![
            a.to_string_lossy().to_string(),
            b.to_string_lossy().to_string(),
            missing,
        ];
        assert_eq!(sum_file_sizes(&paths), 3500);
        std::fs::remove_dir_all(&dir).ok();
    }

    fn coverage_cand(id: i64, romaji: &str, status: &str) -> crate::engine::storage::CoverageCandidateRow {
        crate::engine::storage::CoverageCandidateRow {
            anime_id: id,
            titles_json: format!(r#"{{"romaji":"{romaji}"}}"#),
            format: None,
            image_url: None,
            list_status: status.into(),
        }
    }

    fn sonarr_series(id: i64, title: &str, monitored: bool) -> crate::engine::sonarr::client::SonarrSeriesRaw {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": title, "monitored": monitored, "tags": []
        }))
        .unwrap()
    }

    #[test]
    fn sonarr_standings_resolve_links_and_name_shows_sharing_the_series() {
        use crate::engine::storage::CoverageLinkDb;
        let series = vec![sonarr_series(10, "Big Show", false)];
        // 1 is the dropped sequel, linked to the shared series; 2 still watches it.
        let targets = vec![
            coverage_cand(1, "Big Show Part 2", "dropped"),
            coverage_cand(3, "Not In Sonarr", "dropped"),
            coverage_cand(4, "Ignored Show", "dropped"),
        ];
        let active = vec![coverage_cand(2, "Big Show", "watching")];
        let links = vec![
            CoverageLinkDb { anime_id: 1, sonarr_id: Some(10), ignored: false },
            CoverageLinkDb { anime_id: 4, sonarr_id: None, ignored: true },
        ];
        let standings = sonarr_standings(&targets, &active, &series, &[], &links);
        assert_eq!(
            standings[&1],
            SonarrStanding::Series(CleanupSonarrSeries {
                sonarr_id: 10,
                title: "Big Show".into(),
                monitored: false,
                shared_with: vec!["Big Show".into()],
                also_covers: vec!["Big Show".into()],
            })
        );
        assert_eq!(standings[&3], SonarrStanding::Missing);
        assert_eq!(standings[&4], SonarrStanding::Untracked);
    }

    #[test]
    fn sonarr_standings_name_finished_shows_whose_files_the_series_holds() {
        let series = vec![sonarr_series(10, "Big Show", true)];
        let dropped = coverage_cand(2, "Big Show 2nd Season", "dropped");
        let library = vec![coverage_cand(1, "Big Show", "completed"), dropped.clone()];
        let links = vec![crate::engine::storage::CoverageLinkDb { anime_id: 2, sonarr_id: Some(10), ignored: false }];
        let standings = sonarr_standings(&[dropped], &library, &series, &[(1, 10)], &links);
        match &standings[&2] {
            SonarrStanding::Series(s) => {
                assert_eq!(s.also_covers, ["Big Show"]);
                assert!(s.shared_with.is_empty(), "nobody is still watching a completed show");
            }
            other => panic!("expected a series, got {other:?}"),
        }
    }

    #[test]
    fn sonarr_standings_do_not_list_the_show_itself_as_sharing() {
        let series = vec![sonarr_series(10, "Big Show", true)];
        let me = coverage_cand(2, "Big Show", "watching");
        let standings = sonarr_standings(&[me.clone()], &[me], &series, &[(2, 10)], &[]);
        match &standings[&2] {
            SonarrStanding::Series(s) => assert!(s.shared_with.is_empty()),
            other => panic!("expected a series, got {other:?}"),
        }
    }

    #[test]
    fn remove_files_with_counts_missing_as_deleted_and_reports_failures() {
        let dir = std::env::temp_dir().join(format!("av_rm_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ok = dir.join("ok.mkv");
        let locked = dir.join("locked.mkv");
        std::fs::write(&ok, vec![0u8; 700]).unwrap();
        std::fs::write(&locked, vec![0u8; 50]).unwrap();
        let ok = ok.to_string_lossy().to_string();
        let locked = locked.to_string_lossy().to_string();
        let missing = dir.join("gone.mkv").to_string_lossy().to_string();

        let report = remove_files_with(&[ok.clone(), locked.clone(), missing.clone()], |p| {
            if p == locked { Err("in use".into()) } else { std::fs::remove_file(p).map_err(|e| e.to_string()) }
        });
        assert_eq!(report.deleted, vec![ok.clone(), missing]);
        assert_eq!(report.freed_bytes, 700);
        assert_eq!(report.failed, vec![format!("{locked}: in use")]);
        assert!(!std::path::Path::new(&ok).exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_parent_dirs_skips_library_roots_and_non_empty_folders() {
        let root = std::env::temp_dir().join(format!("av_empty_{}", std::process::id()));
        let empty = root.join("Show A");
        let full = root.join("Show B");
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(&full).unwrap();
        std::fs::write(full.join("ep2.mkv"), b"x").unwrap();
        let s = |p: std::path::PathBuf| p.to_string_lossy().to_string();
        let deleted = vec![
            s(empty.join("ep1.mkv")),
            s(full.join("ep1.mkv")),
            s(root.join("loose.mkv")),
        ];
        let dirs = empty_parent_dirs(&deleted, &[s(root.clone())]);
        assert_eq!(dirs, vec![empty]);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn up_next_picks_first_downloaded_episode_after_watched() {
        let files = vec![
            file_row(1, Some(11), 10, false),
            file_row(1, Some(12), 20, false),
            file_row(1, Some(13), 30, false),
            file_row(1, Some(14), 40, true), // ignored — skip
        ];
        let un = up_next_from(1, "Show".into(), None, 12, &files).expect("has next");
        assert_eq!(un.episode, 13);
        assert!(un.file_path.contains("e13"));
    }

    #[test]
    fn up_next_none_when_no_unwatched_file() {
        let files = vec![file_row(1, Some(1), 10, false), file_row(1, Some(2), 20, false)];
        assert!(up_next_from(1, "Show".into(), None, 5, &files).is_none());
    }

    #[test]
    fn up_next_after_the_played_episode_offers_the_following_file() {
        // A completed show (progress 12) where the user just replayed episode 3:
        // the threshold is the played episode, not the recorded progress.
        let files = vec![
            file_row(1, Some(1), 10, false),
            file_row(1, Some(2), 20, false),
            file_row(1, Some(3), 30, false),
            file_row(1, Some(4), 40, false),
        ];
        let un = up_next_from(1, "Show".into(), None, 3, &files).expect("has next");
        assert_eq!(un.episode, 4);
        assert!(un.file_path.contains("e4"));
    }

    #[test]
    fn deep_match_groups_split_seasons_and_look_past_season_folders() {
        let roots = vec!["Y:\\Anime".to_string()];
        let group = |p: &str| deep_match_group(p, &roots);
        assert_eq!(group("Y:\\Anime\\Show\\Show - S01E05 - x.mkv"), ("Show".into(), Some(1)));
        assert_eq!(group("Y:\\Anime\\Show\\Show - S02E05 - x.mkv"), ("Show".into(), Some(2)));
        assert_eq!(group("Y:\\Anime\\Show\\Season 2\\05.mkv"), ("Show".into(), Some(2)));
        assert_eq!(group("Y:\\Anime\\Show\\Specials\\01.mkv"), ("Show".into(), Some(0)));
        // The library folder's own name says nothing about the show.
        assert_eq!(group("Y:\\Anime\\Season 2\\05.mkv").0, "05");
    }

    #[test]
    fn deep_match_picks_the_entry_for_the_season() {
        let result = |id: i64, romaji: &str| -> crate::engine::anilist::client::SearchAnimeResult {
            serde_json::from_value(serde_json::json!({ "id": id, "title": { "romaji": romaji } })).unwrap()
        };
        let results = [result(1, "Show Name"), result(2, "Show Name 2nd Season"), result(3, "Show Name 3rd Season")];
        let pick = |season, results: &[_]| best_deep_match("Show Name", season, results).map(|r| r.id);
        assert_eq!(pick(None, &results), Some(1));
        assert_eq!(pick(Some(1), &results), Some(1));
        assert_eq!(pick(Some(2), &results), Some(2));
        assert_eq!(pick(Some(4), &results), None, "no entry for that season");
        assert_eq!(pick(Some(0), &results), None, "specials are left for the user");
        assert_eq!(pick(Some(1), &results[1..]), None, "a sequel is not season 1");
    }

    #[tokio::test]
    async fn slow_background_work_stops_being_waited_for_but_still_finishes() {
        let done = std::sync::Arc::new(tokio::sync::Notify::new());
        let signal = done.clone();
        let started = std::time::Instant::now();
        let out = within(std::time::Duration::from_millis(50), async move {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            signal.notify_one();
        })
        .await;
        assert!(out.is_none());
        assert!(started.elapsed() < std::time::Duration::from_millis(350));
        tokio::time::timeout(std::time::Duration::from_secs(5), done.notified()).await.unwrap();
    }
}

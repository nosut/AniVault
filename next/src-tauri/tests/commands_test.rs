use anivault_core::commands::{
    delete_setting_inner, drain_engine_events_inner, get_calendar_inner, get_engine_status_inner,
    get_setting_inner, get_ui_prefs_inner, import_ui_prefs_inner, set_setting_inner,
    set_ui_pref_inner,
};
use anivault_core::engine::events::EngineEvent;
use anivault_core::engine::runtime::initialize_engine_at;

async fn test_state(name: &str) -> anivault_core::engine::runtime::EngineState {
    let root = std::env::temp_dir().join(format!("anivault-command-test-{}-{name}", std::process::id()));
    if root.exists() {
        std::fs::remove_dir_all(&root).unwrap();
    }
    initialize_engine_at(root.join("anivault.db"), None).await.unwrap()
}

fn calendar_cache_json(fetched_at: i64, airing_at: i64) -> String {
    serde_json::json!({
        "fetched_at": fetched_at,
        "entries": [{
            "anime_id": 5, "title": "Cached Show", "image_url": null, "episode_count": 12,
            "progress": null, "next_episode": 3, "airing_at": airing_at,
            "time_until_airing": 0, "has_file": false
        }]
    })
    .to_string()
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[tokio::test]
async fn calendar_serves_fresh_cache_and_marks_downloads_live() {
    let state = test_state("calfresh").await;
    let now = unix_now();

    // A fresh cache (1 min old) with one aired episode; the file for it exists
    // locally, so has_file must be recomputed fresh even on the cache path.
    state
        .storage
        .set_setting("calendar.cache", &calendar_cache_json(now - 60, now - 3600), now)
        .await
        .unwrap();
    state.storage.insert_minimal_anime(5, "Cached Show").await.unwrap();
    state
        .storage
        .upsert_file_index(
            "Y:/Anime/Cached Show/ep3.mkv",
            Some(5),
            3,
            100,
            anivault_core::engine::storage::MappingSource::Manual,
            now,
        )
        .await
        .unwrap();

    let entries = get_calendar_inner(&state).await.unwrap();

    assert_eq!(entries.len(), 1, "the cached calendar should be served");
    assert_eq!(entries[0].title, "Cached Show");
    assert!(entries[0].has_file, "download status is computed fresh, not cached");
}

#[tokio::test]
async fn calendar_falls_back_to_stale_cache_when_remote_is_empty() {
    let state = test_state("calstale").await;
    let now = unix_now();

    // Cache is a day old (expired); with no AniList token and no Sonarr the
    // remote fetch yields nothing — stale data beats an empty calendar.
    state
        .storage
        .set_setting("calendar.cache", &calendar_cache_json(now - 86_400, now + 3600), now)
        .await
        .unwrap();

    let entries = get_calendar_inner(&state).await.unwrap();

    assert_eq!(entries.len(), 1, "stale cache should be served when remote sources return nothing");
    assert_eq!(entries[0].title, "Cached Show");
}

#[tokio::test]
async fn engine_status_uses_runtime_state() {
    let state = test_state("status").await;
    let status = get_engine_status_inner(&state).await.unwrap();

    assert!(status.ok);
    assert_eq!(status.database, "ready");
    assert!(status.database_path.ends_with("anivault.db"));
    assert!(status.migration_count >= 1);
}

#[tokio::test]
async fn settings_commands_roundtrip_json() {
    let state = test_state("settings").await;

    assert_eq!(get_setting_inner("tracking.enabled", &state).await.unwrap(), None);

    set_setting_inner("tracking.enabled", serde_json::json!(true), &state)
        .await
        .unwrap();
    assert_eq!(
        get_setting_inner("tracking.enabled", &state).await.unwrap(),
        Some(serde_json::json!(true))
    );

    assert!(delete_setting_inner("tracking.enabled", &state).await.unwrap());
    assert_eq!(get_setting_inner("tracking.enabled", &state).await.unwrap(), None);
}

#[tokio::test]
async fn ui_prefs_start_empty_and_not_imported() {
    let state = test_state("ui-prefs-empty").await;

    let prefs = get_ui_prefs_inner(&state).await.unwrap();
    assert!(prefs.prefs.is_empty());
    assert!(!prefs.imported);
}

#[tokio::test]
async fn ui_prefs_set_and_remove_roundtrip() {
    let state = test_state("ui-prefs-roundtrip").await;

    set_ui_pref_inner("anivault-library-filter", Some("watching".to_string()), &state)
        .await
        .unwrap();
    set_ui_pref_inner("anivault-rail-collapsed", Some("true".to_string()), &state)
        .await
        .unwrap();
    set_ui_pref_inner("anivault-rail-collapsed", None, &state).await.unwrap();

    let prefs = get_ui_prefs_inner(&state).await.unwrap();
    assert_eq!(
        prefs.prefs,
        std::collections::HashMap::from([(
            "anivault-library-filter".to_string(),
            "watching".to_string()
        )])
    );
    // Prefs are namespaced, so they never collide with engine settings.
    assert_eq!(
        get_setting_inner("ui.anivault-library-filter", &state).await.unwrap(),
        Some(serde_json::json!("watching"))
    );
}

#[tokio::test]
async fn ui_prefs_import_marks_imported_and_keeps_existing_values() {
    let state = test_state("ui-prefs-import").await;
    set_ui_pref_inner("anivault-start-page", Some("library".to_string()), &state)
        .await
        .unwrap();

    import_ui_prefs_inner(
        std::collections::HashMap::from([
            ("anivault-start-page".to_string(), "dashboard".to_string()),
            ("anivault-library-filter".to_string(), "completed".to_string()),
        ]),
        &state,
    )
    .await
    .unwrap();

    let prefs = get_ui_prefs_inner(&state).await.unwrap();
    assert!(prefs.imported);
    assert_eq!(prefs.prefs.get("anivault-start-page").map(String::as_str), Some("library"));
    assert_eq!(prefs.prefs.get("anivault-library-filter").map(String::as_str), Some("completed"));
    assert_eq!(prefs.prefs.len(), 2);
}

#[tokio::test]
async fn drain_engine_events_returns_and_clears_events() {
    let state = test_state("events").await;
    state.events.publish(EngineEvent::SyncQueued {
        service: "anilist".to_string(),
        anime_id: 42,
    });

    let events = drain_engine_events_inner(&state).await.unwrap();
    assert_eq!(events.len(), 1);
    assert!(drain_engine_events_inner(&state).await.unwrap().is_empty());
}

#[tokio::test]
async fn an_empty_calendar_is_cached_when_no_source_failed() {
    let state = test_state("calnegative").await;

    let entries = get_calendar_inner(&state).await.unwrap();
    assert!(entries.is_empty());

    assert!(
        state.storage.get_setting("calendar.cache").await.unwrap().is_some(),
        "an empty result is cached so the next open does not hit the network again"
    );
}

#[tokio::test]
async fn a_fresh_empty_cache_still_falls_back_to_the_watching_list() {
    let state = test_state("calemptyfresh").await;
    let now = unix_now();
    state
        .storage
        .set_setting(
            "calendar.cache",
            &serde_json::json!({ "fetched_at": now - 60, "entries": [] }).to_string(),
            now,
        )
        .await
        .unwrap();
    state.storage.insert_minimal_anime(7, "Local Show").await.unwrap();
    state
        .storage
        .upsert_list_entry_progress(7, "watching", 2, now)
        .await
        .unwrap();

    let entries = get_calendar_inner(&state).await.unwrap();
    assert_eq!(entries.iter().map(|e| e.anime_id).collect::<Vec<_>>(), vec![7]);
}

#[tokio::test]
async fn backup_and_restore_round_trip_a_live_database() {
    let state = test_state("backup").await;
    state.storage.insert_minimal_anime(1, "Before Backup").await.unwrap();

    let backup_path = anivault_core::commands::backup_database_inner(&state).await.unwrap();
    assert!(std::path::Path::new(&backup_path).exists(), "backup at {backup_path}");

    // The backup is a complete, openable database.
    let backup = anivault_core::engine::storage::Storage::connect(
        &anivault_core::engine::runtime::sqlite_url_for_path(std::path::Path::new(&backup_path)),
    )
    .await
    .unwrap();
    assert!(backup.fetch_anime(1).await.unwrap().is_some());
    backup.close().await;

    state.storage.insert_minimal_anime(2, "After Backup").await.unwrap();
    anivault_core::commands::restore_database_inner(&state, backup_path.clone())
        .await
        .unwrap();

    let db_path = state.database_path.clone();
    let restored = anivault_core::engine::storage::Storage::connect(
        &anivault_core::engine::runtime::sqlite_url_for_path(&db_path),
    )
    .await
    .unwrap();
    assert!(restored.fetch_anime(1).await.unwrap().is_some());
    assert!(restored.fetch_anime(2).await.unwrap().is_none(), "restored to the backup");
    restored.close().await;
}

#[tokio::test]
async fn a_show_not_stored_locally_reports_why_it_couldnt_be_fetched() {
    let state = test_state("detail-not-stored").await;
    let err = anivault_core::commands::fetch_anime_detail_inner(999, &state).await.unwrap_err();
    assert_eq!(err.to_string(), "not connected to AniList");
}

#[tokio::test]
async fn retrying_the_calendar_rebuilds_it_instead_of_serving_the_cache() {
    let state = test_state("calendar-refresh").await;
    let now = unix_now();
    state
        .storage
        .set_setting("calendar.cache", &calendar_cache_json(now - 60, now + 3600), now)
        .await
        .unwrap();
    state.problems.report("calendar", "Airing times couldn't be updated, so the calendar may be missing episodes.", "Sonarr: down");

    // A normal read serves the fresh cache and doesn't re-check the sources.
    anivault_core::commands::get_calendar_inner(&state).await.unwrap();
    assert_eq!(state.problems.current().len(), 1);

    // The retry rebuilds; with no source failing, the problem clears.
    anivault_core::commands::refresh_calendar_inner(&state).await.unwrap();
    assert!(state.problems.current().is_empty());
}

#[test]
fn backups_are_listed_newest_first_with_the_copies_made_before_a_restore() {
    use anivault_core::engine::migration::backup::list_backups;
    let dir = std::env::temp_dir().join(format!("anivault-list-backups-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["a.db", "a.db-wal", "a.db.backup.100", "a.db.pre-restore.300", "a.db.backup.200", "a.db.backup.mine", "b.db.backup.400"] {
        std::fs::write(dir.join(name), b"12345").unwrap();
    }
    let found = list_backups(dir.join("a.db").to_str().unwrap());
    let summary: Vec<_> = found.iter().map(|b| (b.taken_at, b.before_restore, b.size_bytes)).collect();
    assert_eq!(summary, [(300, true, 5), (200, false, 5), (100, false, 5)]);
    assert!(found[1].path.ends_with("a.db.backup.200"));
    std::fs::remove_dir_all(&dir).unwrap();
}

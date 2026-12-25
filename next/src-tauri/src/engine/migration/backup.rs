//! Database backup, restore, export, and import.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::engine::storage::Storage;

// ── Backup / Restore ─────────────────────────────────────────────────────────

/// Snapshot the current database to a timestamped backup file.
/// Returns the backup file path.
pub async fn backup_database(storage: &Storage) -> anyhow::Result<String> {
    let db_path = storage.database_path().to_owned();
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let backup_path = format!("{}.backup.{}", db_path, timestamp);

    // VACUUM INTO writes a transactionally consistent copy through SQLite
    // itself, so writes landing mid-backup (the tracker, the sync worker) can't
    // produce a torn file the way copying a live WAL database can.
    storage.vacuum_into(&backup_path).await?;

    Ok(backup_path)
}

/// Restore the database from a backup file.
/// This will close the current pool, replace the DB file, and requires app restart.
/// Returns the backup path that was restored.
pub async fn restore_database(
    storage: &Storage,
    backup_path: &str,
) -> anyhow::Result<String> {
    let db_path = storage.database_path().to_owned();

    // Verify backup exists and is actually a SQLite database before touching
    // the live DB — a wrong or corrupt path must not destroy working data.
    if !std::path::Path::new(backup_path).exists() {
        anyhow::bail!("Backup file not found: {}", backup_path);
    }
    verify_sqlite_file(backup_path)?;

    // Safety net: back up the *current* (pre-restore) database so a restore
    // from the wrong backup, or a change of mind, is itself reversible.
    let pre_restore_timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let pre_restore_path = format!("{}.pre-restore.{}", db_path, pre_restore_timestamp);
    storage.vacuum_into(&pre_restore_path).await?;

    // Stage the backup next to the live file while the pool is still open: if
    // this copy fails (disk full, permissions) the app keeps working.
    let staged_path = format!("{db_path}.restoring");
    std::fs::copy(backup_path, &staged_path)?;

    // Close the pool, then swap the staged file in. `close` returns while the
    // connections' worker threads are still releasing their file handles; a
    // connection that finishes closing after the swap would checkpoint its WAL
    // into the restored file, and a stale `-wal` left beside it would be
    // replayed on the next open. So wait until the sidecars can be removed and
    // the rename goes through.
    storage.close().await;
    let wal_path = format!("{db_path}-wal");
    let shm_path = format!("{db_path}-shm");
    let mut attempts = 0;
    loop {
        let _ = std::fs::remove_file(&wal_path);
        let _ = std::fs::remove_file(&shm_path);
        let released = !std::path::Path::new(&wal_path).exists();
        if released && std::fs::rename(&staged_path, &db_path).is_ok() {
            break;
        }
        attempts += 1;
        if attempts >= 200 {
            anyhow::bail!(
                "The database is still in use, so it was not replaced. The backup was staged at {}. Restart AniVault and restore again.",
                staged_path
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }

    Ok(format!(
        "Database restored from {}. Previous database saved to {}. Restart required.",
        backup_path, pre_restore_path
    ))
}

/// Check the file starts with SQLite's 16-byte magic header, rejecting
/// anything that clearly isn't a SQLite database before we copy it over the
/// live DB.
fn verify_sqlite_file(path: &str) -> anyhow::Result<()> {
    const SQLITE_HEADER: &[u8] = b"SQLite format 3\0";
    let mut file = std::fs::File::open(path)?;
    let mut header = [0u8; 16];
    use std::io::Read;
    file.read_exact(&mut header)
        .map_err(|_| anyhow::anyhow!("{} is too small to be a SQLite database", path))?;
    if header != SQLITE_HEADER {
        anyhow::bail!("{} does not look like a SQLite database file", path);
    }
    Ok(())
}

// ── Export / Import ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DatabaseExport {
    pub exported_at: i64,
    pub version: String,
    pub anime: Vec<AnimeExport>,
    pub list_entries: Vec<ListEntryExport>,
    pub watch_history: Vec<WatchHistoryExport>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AnimeExport {
    pub id: i64,
    pub titles_json: String,
    pub anime_type: Option<String>,
    pub status: Option<String>,
    pub episode_count: Option<i32>,
    pub image_url: Option<String>,
    pub synopsis: Option<String>,
    pub last_modified: i64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ListEntryExport {
    pub anime_id: i64,
    pub status: String,
    pub watched_episodes: i32,
    pub score: Option<i32>,
    pub notes: Option<String>,
    pub date_started: Option<String>,
    pub date_completed: Option<String>,
    pub local_updated: i64,
    pub remote_updated: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WatchHistoryExport {
    pub anime_id: i64,
    pub episode: i32,
    pub file_path: Option<String>,
    pub player: Option<String>,
    pub watched_at: i64,
    pub source: String,
}

/// Export all database contents as JSON string.
pub async fn export_database(storage: &Storage) -> anyhow::Result<String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    let anime = storage.export_all_anime().await?;
    let list_entries = storage.export_all_list_entries().await?;
    let watch_history = storage.export_all_watch_history().await?;

    let export = DatabaseExport {
        exported_at: now,
        version: "1.0".into(),
        anime,
        list_entries,
        watch_history,
    };

    Ok(serde_json::to_string_pretty(&export)?)
}

/// Export the database as JSON to `path`.
pub async fn export_database_to_path(storage: &Storage, path: &std::path::Path) -> anyhow::Result<()> {
    let json = export_database(storage).await?;
    tokio::fs::write(path, json).await?;
    Ok(())
}

/// Import a JSON export previously written by [`export_database_to_path`].
pub async fn import_database_from_path(
    storage: &Storage,
    path: &std::path::Path,
) -> anyhow::Result<super::importer::MigrationReport> {
    let json = tokio::fs::read_to_string(path).await?;
    import_database(storage, &json).await
}

/// Import a database export JSON string into the current DB, all or nothing.
/// List entries changed here since the export was made are kept, and history
/// already present is not added again, so importing a file twice is harmless.
pub async fn import_database(
    storage: &Storage,
    json: &str,
) -> anyhow::Result<super::importer::MigrationReport> {
    let export: DatabaseExport = serde_json::from_str(json)?;
    storage.import_export(&export).await
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::storage::Tests;

    #[tokio::test]
    async fn export_empty_database() {
        let storage = Tests::new_in_memory().await;
        let json = export_database(&storage).await.unwrap();
        let export: DatabaseExport = serde_json::from_str(&json).unwrap();
        assert!(export.anime.is_empty());
        assert_eq!(export.version, "1.0");
    }

    #[tokio::test]
    async fn export_then_import_roundtrip() {
        let storage = Tests::new_in_memory().await;

        // Insert test data
        let titles = serde_json::json!({"romaji": "Test", "english": null, "japanese": null, "synonyms": []}).to_string();
        storage.upsert_anime(1, &titles, 12, None, 1000).await.unwrap();
        storage.upsert_list_entry_full(1, "watching", 5, Some(80), "", 2000, 0).await.unwrap();
        storage.append_watch_history(1, 1, None, Some("test"), "manual", 3000).await.unwrap();

        // Export
        let json = export_database(&storage).await.unwrap();

        // Fresh DB
        let storage2 = Tests::new_in_memory().await;

        // Import
        let report = import_database(&storage2, &json).await.unwrap();
        assert_eq!(report.imported_anime, 1);
        assert_eq!(report.imported_entries, 1);
        assert_eq!(report.imported_history, 1);

        // Verify
        let anime = storage2.fetch_anime(1).await.unwrap();
        assert!(anime.is_some());

        let entry = storage2.get_list_entry_full(1).await.unwrap();
        assert!(entry.is_some());
        assert_eq!(entry.unwrap().status, "watching");

        let history = storage2.list_recent_watch_history(10).await.unwrap();
        assert_eq!(history.len(), 1);
    }

    #[tokio::test]
    async fn export_to_a_file_and_import_it_keeps_every_anime_field() {
        let storage = Tests::new_in_memory().await;
        let titles = serde_json::json!({"romaji": "Test", "english": null, "japanese": null, "synonyms": []}).to_string();
        storage
            .upsert_anime_full(1, &titles, 12, Some("img"), Some("A synopsis."), Some("TV"), Some("FINISHED"), 1000)
            .await
            .unwrap();
        storage.upsert_list_entry_full(1, "completed", 12, Some(90), "", 2000, 0).await.unwrap();

        let path = std::env::temp_dir().join(format!(
            "anivault-test-export-{}.json",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        export_database_to_path(&storage, &path).await.unwrap();

        let storage2 = Tests::new_in_memory().await;
        let report = import_database_from_path(&storage2, &path).await.unwrap();
        std::fs::remove_file(&path).ok();

        assert_eq!(report.imported_anime, 1);
        let exported = export_database(&storage2).await.unwrap();
        let export: DatabaseExport = serde_json::from_str(&exported).unwrap();
        let anime = &export.anime[0];
        assert_eq!(anime.synopsis.as_deref(), Some("A synopsis."));
        assert_eq!(anime.anime_type.as_deref(), Some("TV"));
        assert_eq!(anime.status.as_deref(), Some("FINISHED"));
        assert_eq!(anime.image_url.as_deref(), Some("img"));
    }

    #[tokio::test]
    async fn restore_rejects_non_sqlite_file() {
        let storage = Tests::new_in_memory().await;
        let bogus_path = std::env::temp_dir().join(format!(
            "anivault-test-bogus-{}.db",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::write(&bogus_path, b"not a sqlite database").unwrap();

        let result = restore_database(&storage, bogus_path.to_str().unwrap()).await;

        std::fs::remove_file(&bogus_path).ok();
        assert!(result.is_err(), "restoring a non-SQLite file must be rejected");
    }

    #[tokio::test]
    async fn restore_takes_a_safety_backup_of_the_current_db_first() {
        // Use a real file-backed database (not :memory:) so backup/restore's
        // file-copy logic has an actual file to operate on.
        let db_path = std::env::temp_dir().join(format!(
            "anivault-test-restore-{}.db",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        let db_url = format!("sqlite:{}", db_path.to_str().unwrap());
        let storage = Storage::connect(&db_url).await.unwrap();
        storage.migrate().await.unwrap();
        storage.insert_minimal_anime(1, "Original DB").await.unwrap();

        // Make a valid backup file to restore *from*.
        let good_backup_path = backup_database(&storage).await.unwrap();

        // Mutate the live DB so we can tell a safety backup captured the
        // pre-restore state.
        storage.insert_minimal_anime(2, "Changed before restore").await.unwrap();

        restore_database(&storage, &good_backup_path).await.unwrap();

        // A safety backup of the pre-restore state must exist on disk,
        // distinct from the backup we restored from.
        let db_dir = db_path.parent().unwrap();
        let stem = db_path.file_name().unwrap().to_str().unwrap();
        let safety_backups: Vec<_> = std::fs::read_dir(db_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.starts_with(stem) && name.contains(".pre-restore.")
            })
            .collect();
        assert!(
            !safety_backups.is_empty(),
            "expected a .pre-restore. safety backup file next to {}",
            db_path.display()
        );

        // Cleanup
        std::fs::remove_file(&db_path).ok();
        std::fs::remove_file(&good_backup_path).ok();
        for f in safety_backups {
            std::fs::remove_file(f.path()).ok();
        }
    }

    async fn storage_with_progress(episodes: i32, local_updated: i64) -> Storage {
        let storage = Tests::new_in_memory().await;
        storage.upsert_anime(1, r#"{"romaji":"Test"}"#, 12, None, 1000).await.unwrap();
        storage.upsert_list_entry_full(1, "watching", episodes, None, "", local_updated, 0).await.unwrap();
        storage
    }

    #[tokio::test]
    async fn importing_the_same_export_twice_does_not_duplicate_history() {
        let storage = storage_with_progress(5, 2000).await;
        storage.append_watch_history(1, 5, None, Some("mpv.exe"), "auto-detect", 2000).await.unwrap();
        let json = export_database(&storage).await.unwrap();
        let report = import_database(&storage, &json).await.unwrap();
        assert_eq!(report.imported_history, 0);
        assert_eq!(storage.list_recent_watch_history(10).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn importing_an_older_export_keeps_newer_progress() {
        let old = export_database(&storage_with_progress(3, 2000).await).await.unwrap();
        let storage = storage_with_progress(8, 3000).await;
        let report = import_database(&storage, &old).await.unwrap();
        assert_eq!(storage.get_list_entry(1).await.unwrap().unwrap().watched_episodes, 8);
        assert_eq!(report.skipped_entries, 1);
    }

    #[tokio::test]
    async fn importing_a_newer_export_updates_progress() {
        let newer = export_database(&storage_with_progress(8, 3000).await).await.unwrap();
        let storage = storage_with_progress(3, 2000).await;
        import_database(&storage, &newer).await.unwrap();
        let entry = storage.get_list_entry_full(1).await.unwrap().unwrap();
        assert_eq!((entry.watched_episodes, entry.local_updated), (8, 3000));
    }

    #[tokio::test]
    async fn a_failed_import_leaves_nothing_behind() {
        let json = export_database(&storage_with_progress(3, 2000).await).await.unwrap();
        let mut export: DatabaseExport = serde_json::from_str(&json).unwrap();
        // History for a show the file doesn't contain breaks the import part way.
        export.watch_history.push(WatchHistoryExport {
            anime_id: 999, episode: 1, file_path: None, player: None, watched_at: 1, source: "x".into(),
        });
        let storage = Tests::new_in_memory().await;
        assert!(import_database(&storage, &serde_json::to_string(&export).unwrap()).await.is_err());
        assert!(storage.fetch_anime(1).await.unwrap().is_none());
    }
}

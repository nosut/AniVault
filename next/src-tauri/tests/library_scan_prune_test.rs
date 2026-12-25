use anivault_core::engine::library_scanner::{
    find_video_files, rescan_anime_dirs, scan_library_folders, set_library_folders,
};
use anivault_core::engine::storage::{MappingSource, Tests};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Create a unique empty temp directory for a test and return its path.
fn unique_temp_dir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("anivault_scan_{tag}_{nanos}"));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[tokio::test]
async fn case_only_rename_repaths_the_row_instead_of_duplicating() {
    let storage = Tests::new_in_memory().await;
    storage.insert_minimal_anime(42, "Black Torch").await.unwrap();
    let dir = unique_temp_dir("caserename");
    let old_path = dir.join("Black Torch - S01E01.mkv");
    fs::write(&old_path, b"x").unwrap();

    set_library_folders(&storage, vec![dir.to_string_lossy().to_string()])
        .await
        .unwrap();

    // The file is indexed and mapped (as if the user mapped it manually).
    storage
        .upsert_file_index(
            &old_path.to_string_lossy(),
            Some(42),
            1,
            100,
            MappingSource::Manual,
            now(),
        )
        .await
        .unwrap();

    // Rename in place changing only the casing (same file on Windows).
    let new_path = dir.join("BLACK TORCH - S01E01.mkv");
    fs::rename(&old_path, &new_path).unwrap();

    let report = scan_library_folders(&storage).await.unwrap();

    let rows = storage.file_index_by_anime(42).await.unwrap();
    assert_eq!(rows.len(), 1, "the renamed file must not appear as a duplicate");
    assert_eq!(
        rows[0].file_path,
        new_path.to_string_lossy(),
        "the row should follow the on-disk casing"
    );
    assert_eq!(rows[0].mapping_source, MappingSource::Manual, "the mapping survives the rename");
    assert_eq!(report.removed, 0, "nothing was deleted from disk");

    fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn scan_prunes_files_deleted_from_disk() {
    let storage = Tests::new_in_memory().await;
    let dir = unique_temp_dir("prune");
    let keep = dir.join("Show - 01.mkv");
    let gone = dir.join("Show - 02.mkv");
    fs::write(&keep, b"x").unwrap();
    fs::write(&gone, b"x").unwrap();

    set_library_folders(&storage, vec![dir.to_string_lossy().to_string()])
        .await
        .unwrap();

    // First scan indexes both files.
    let r1 = scan_library_folders(&storage).await.unwrap();
    assert_eq!(r1.found, 2);
    assert_eq!(r1.removed, 0);

    // Delete one file, then rescan — its row must be pruned, the other kept.
    fs::remove_file(&gone).unwrap();
    let r2 = scan_library_folders(&storage).await.unwrap();
    assert_eq!(r2.removed, 1, "the deleted file's row should be pruned");
    assert!(
        storage
            .get_file_index(&gone.to_string_lossy())
            .await
            .unwrap()
            .is_none(),
        "deleted file's index row should be gone"
    );
    assert!(
        storage
            .get_file_index(&keep.to_string_lossy())
            .await
            .unwrap()
            .is_some(),
        "surviving file's index row should remain"
    );

    fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn offline_folder_does_not_prune_its_files() {
    let storage = Tests::new_in_memory().await;

    // A folder that does not exist on disk (simulates an offline network drive).
    let offline = unique_temp_dir("offline");
    let ghost_file = offline.join("Show - 01.mkv").to_string_lossy().to_string();
    // Index a row for a file under it, then remove the folder so it's "offline".
    storage.insert_minimal_anime(1, "Show").await.unwrap();
    storage
        .upsert_file_index(&ghost_file, Some(1), 1, 90, MappingSource::Manual, now())
        .await
        .unwrap();
    fs::remove_dir_all(&offline).unwrap();

    set_library_folders(&storage, vec![offline.to_string_lossy().to_string()])
        .await
        .unwrap();

    let report = scan_library_folders(&storage).await.unwrap();
    assert_eq!(report.removed, 0, "offline folder must never prune");
    assert!(
        storage.get_file_index(&ghost_file).await.unwrap().is_some(),
        "row under an offline folder must survive"
    );
}

#[tokio::test]
async fn rescan_anime_dirs_prunes_only_that_shows_folder() {
    let storage = Tests::new_in_memory().await;
    let dir = unique_temp_dir("rescan");
    let file = dir.join("Show - 01.mkv");
    fs::write(&file, b"x").unwrap();

    // Map the file to anime 1 directly.
    storage.insert_minimal_anime(1, "Show").await.unwrap();
    storage
        .upsert_file_index(
            &file.to_string_lossy(),
            Some(1),
            1,
            90,
            MappingSource::Manual,
            now(),
        )
        .await
        .unwrap();

    // Delete the file; a targeted rescan of anime 1 should prune it.
    fs::remove_file(&file).unwrap();
    let report = rescan_anime_dirs(&storage, 1).await.unwrap();
    assert_eq!(report.removed, 1);
    assert!(
        storage.file_index_by_anime(1).await.unwrap().is_empty(),
        "anime's deleted file should be pruned by targeted rescan"
    );

    fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn rescan_prunes_when_whole_show_folder_is_deleted() {
    // Regression: deleting the entire season folder (not just files inside it)
    // must still clear the show's episodes on a targeted rescan. The offline
    // guard keys off the library root, which stays online.
    let storage = Tests::new_in_memory().await;
    let lib_root = unique_temp_dir("wholedel_root");
    let season = lib_root.join("Show").join("Season 1");
    fs::create_dir_all(&season).unwrap();
    let ep1 = season.join("Show - S01E01.mkv");
    let ep2 = season.join("Show - S01E02.mkv");
    fs::write(&ep1, b"x").unwrap();
    fs::write(&ep2, b"x").unwrap();

    // Configure the library root (stays present) and map both files to anime 1.
    set_library_folders(&storage, vec![lib_root.to_string_lossy().to_string()])
        .await
        .unwrap();
    storage.insert_minimal_anime(1, "Show").await.unwrap();
    for (i, f) in [&ep1, &ep2].iter().enumerate() {
        storage
            .upsert_file_index(
                &f.to_string_lossy(),
                Some(1),
                i as i32 + 1,
                90,
                MappingSource::Manual,
                now(),
            )
            .await
            .unwrap();
    }

    // Delete the ENTIRE season (and show) folder, leaving the library root intact.
    fs::remove_dir_all(lib_root.join("Show")).unwrap();

    let report = rescan_anime_dirs(&storage, 1).await.unwrap();
    assert_eq!(report.removed, 2, "both episodes should be pruned");
    assert!(
        storage.file_index_by_anime(1).await.unwrap().is_empty(),
        "deleting the whole folder must clear the show's files"
    );

    fs::remove_dir_all(&lib_root).ok();
}

#[tokio::test]
async fn rescan_does_not_prune_when_library_root_is_offline() {
    // If the whole library root is gone (e.g. an unmounted network drive), a
    // targeted rescan must NOT wipe the show's files.
    let storage = Tests::new_in_memory().await;
    let lib_root = unique_temp_dir("offline_root");
    let file = lib_root.join("Show").join("Show - S01E01.mkv");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"x").unwrap();

    set_library_folders(&storage, vec![lib_root.to_string_lossy().to_string()])
        .await
        .unwrap();
    storage.insert_minimal_anime(1, "Show").await.unwrap();
    storage
        .upsert_file_index(
            &file.to_string_lossy(),
            Some(1),
            1,
            90,
            MappingSource::Manual,
            now(),
        )
        .await
        .unwrap();

    // Take the whole library root offline.
    fs::remove_dir_all(&lib_root).unwrap();

    let report = rescan_anime_dirs(&storage, 1).await.unwrap();
    assert_eq!(report.removed, 0, "offline library root must not prune");
    assert_eq!(
        storage.file_index_by_anime(1).await.unwrap().len(),
        1,
        "files must survive when their library root is offline"
    );
}

#[tokio::test]
async fn rescan_anime_with_no_files_falls_back_to_full_scan() {
    let storage = Tests::new_in_memory().await;
    let dir = unique_temp_dir("fallback");
    fs::write(dir.join("Show - 01.mkv"), b"x").unwrap();

    set_library_folders(&storage, vec![dir.to_string_lossy().to_string()])
        .await
        .unwrap();

    // Anime 99 has no indexed files, so there's no folder to derive — the rescan
    // falls back to a full library scan and indexes the file it finds.
    let report = rescan_anime_dirs(&storage, 99).await.unwrap();
    assert_eq!(
        report.found, 1,
        "fallback full scan should walk library folders"
    );

    fs::remove_dir_all(&dir).ok();
}

#[test]
fn find_video_files_still_finds_nested_files_after_cycle_guard() {
    let base = unique_temp_dir("cycle_guard");
    let nested = base.join("Season 1").join("Sub");
    fs::create_dir_all(&nested).unwrap();
    fs::write(nested.join("01.mkv"), b"").unwrap();
    fs::write(base.join("00.mkv"), b"").unwrap();

    let mut files = Vec::new();
    let mut errors = Vec::new();
    find_video_files(&base, &mut files, &mut errors);

    fs::remove_dir_all(&base).ok();

    assert_eq!(
        files.len(),
        2,
        "expected both nested and top-level video files, got {:?}",
        files
    );
    assert!(errors.is_empty());
}

/// Folder links are followed, a link back up the tree doesn't loop, and a
/// file reached only through a link is not pruned.
#[tokio::test]
async fn folder_links_are_followed_once() {
    let base = std::env::temp_dir().join(format!("anivault-links-{}", std::process::id()));
    let (lib, elsewhere) = (base.join("lib"), base.join("elsewhere"));
    std::fs::create_dir_all(lib.join("Show")).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(lib.join("Show").join("Show - 01.mkv"), b"x").unwrap();
    std::fs::write(elsewhere.join("Other - 01.mkv"), b"x").unwrap();
    let link = |at: &std::path::Path, to: &std::path::Path| {
        assert!(std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(to).output().unwrap().status.success());
    };
    link(&lib.join("Linked"), &elsewhere);
    link(&lib.join("Show").join("up"), &lib);

    let storage = anivault_core::engine::storage::Tests::new_in_memory().await;
    let dirs = [lib.to_string_lossy().to_string()];
    for _ in 0..2 {
        let report = anivault_core::engine::library_scanner::scan_specific_dirs(&storage, &dirs).await.unwrap();
        assert_eq!((report.found, report.removed), (2, 0), "{:?}", report.errors);
    }
    // Links first, so the tree they point into isn't touched.
    std::fs::remove_dir(lib.join("Linked")).unwrap();
    std::fs::remove_dir(lib.join("Show").join("up")).unwrap();
    std::fs::remove_dir_all(&base).unwrap();
}

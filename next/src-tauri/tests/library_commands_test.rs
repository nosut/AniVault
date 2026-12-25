use anivault_core::engine::runtime::fresh_test_state;

#[tokio::test]
async fn search_library_returns_matches() {
    let state = fresh_test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Cowboy Bebop")
        .await
        .unwrap();
    state
        .storage
        .upsert_list_entry_full(1, "watching", 5, None, "", 0, 0)
        .await
        .unwrap();
    let result =
        anivault_core::commands::search_library_inner("bebop".into(), None, 10, 0, &state)
            .await
            .unwrap();
    assert_eq!(result.len(), 1);
}

#[tokio::test]
async fn get_library_stats_returns_counts() {
    let state = fresh_test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "A")
        .await
        .unwrap();
    state
        .storage
        .upsert_list_entry_full(1, "watching", 3, None, "", 0, 0)
        .await
        .unwrap();
    let stats = anivault_core::commands::get_library_stats_inner(&state)
        .await
        .unwrap();
    assert!(stats.watching >= 1);
}

#[tokio::test]
async fn fetch_anime_detail_returns_data() {
    let state = fresh_test_state().await;
    state
        .storage
        .upsert_anime(1, r#"{"romaji":"Test"}"#, 12, None, 0)
        .await
        .unwrap();
    state
        .storage
        .upsert_list_entry_full(1, "completed", 12, Some(8), "", 0, 0)
        .await
        .unwrap();
    let detail = anivault_core::commands::fetch_anime_detail_inner(1, &state)
        .await
        .unwrap();
    assert_eq!(detail.list_status, Some("completed".to_string()));
    assert_eq!(detail.score, Some(8));
}

#[tokio::test]
async fn update_list_entry_edits_progress() {
    let state = fresh_test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Test")
        .await
        .unwrap();
    state
        .storage
        .upsert_list_entry_full(1, "watching", 3, None, "", 0, 0)
        .await
        .unwrap();
    anivault_core::commands::update_list_entry_inner(1, None, Some(7), None, &state)
        .await
        .unwrap();
    let entry = state.storage.get_list_entry(1).await.unwrap().unwrap();
    assert_eq!(entry.watched_episodes, 7);
}

#[tokio::test]
async fn map_folder_to_anime_rejects_nonexistent_folder() {
    let state = fresh_test_state().await;
    state.storage.insert_minimal_anime(1, "Test Anime").await.unwrap();

    let result = anivault_core::commands::map_folder_to_anime_inner(
        "D:/this/path/does/not/exist",
        1,
        &state,
    )
    .await;

    assert!(result.is_err(), "mapping a nonexistent folder must fail");
}

#[tokio::test]
async fn map_folder_to_anime_rejects_filesystem_root() {
    let state = fresh_test_state().await;
    state.storage.insert_minimal_anime(1, "Test Anime").await.unwrap();

    // Whichever root exists on this machine — on Windows this is a drive
    // root, on Unix it's "/". Either way it has no parent.
    let root = std::path::Path::new(".")
        .canonicalize()
        .unwrap()
        .ancestors()
        .last()
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();

    let result = anivault_core::commands::map_folder_to_anime_inner(&root, 1, &state).await;

    assert!(result.is_err(), "mapping a filesystem root must be refused");
}

#[tokio::test]
async fn manual_progress_increase_is_recorded_in_watch_history() {
    let state = fresh_test_state().await;
    state.storage.insert_minimal_anime(1, "Test").await.unwrap();
    state
        .storage
        .upsert_list_entry_full(1, "watching", 3, None, "", 0, 0)
        .await
        .unwrap();

    anivault_core::commands::update_list_entry_inner(1, None, Some(4), None, &state)
        .await
        .unwrap();
    assert_eq!(state.storage.watch_history_count(1, 4).await.unwrap(), 1);

    // Unchanged or lowered progress, or a status-only edit, writes nothing.
    anivault_core::commands::update_list_entry_inner(1, None, Some(4), None, &state)
        .await
        .unwrap();
    anivault_core::commands::update_list_entry_inner(1, None, Some(2), None, &state)
        .await
        .unwrap();
    anivault_core::commands::update_list_entry_inner(1, Some("on_hold".into()), None, None, &state)
        .await
        .unwrap();
    assert_eq!(state.storage.watch_history_total_count().await.unwrap(), 1);
}

#[tokio::test]
async fn ready_to_watch_includes_an_imported_show_never_played_here() {
    let state = fresh_test_state().await;
    state.storage.insert_minimal_anime(1, "Imported").await.unwrap();
    state
        .storage
        .upsert_list_entry_full(1, "watching", 3, None, "", 1000, 1000)
        .await
        .unwrap();
    state
        .storage
        .upsert_file_index(
            "D:/Anime/Imported - 04.mkv",
            Some(1),
            4,
            100,
            anivault_core::engine::storage::MappingSource::Manual,
            1000,
        )
        .await
        .unwrap();

    let ready = anivault_core::commands::get_ready_to_watch_inner(&state).await.unwrap();
    assert_eq!(ready.len(), 1);
    assert_eq!((ready[0].anime_id, ready[0].next_episode), (1, 4));
}

#[tokio::test]
async fn episode_files_in_bulk_are_keyed_by_anime() {
    let state = fresh_test_state().await;
    for (id, title) in [(1, "One"), (2, "Two")] {
        state.storage.insert_minimal_anime(id, title).await.unwrap();
    }
    for (path, id, ep) in [("D:/a/One - 01.mkv", 1, 1), ("D:/a/One - 02.mkv", 1, 2), ("D:/a/Two - 01.mkv", 2, 1)] {
        state
            .storage
            .upsert_file_index(path, Some(id), ep, 100, anivault_core::engine::storage::MappingSource::Manual, 1)
            .await
            .unwrap();
    }

    let files = anivault_core::commands::get_episode_files_bulk_inner(&state, vec![1, 2, 3])
        .await
        .unwrap();
    assert_eq!(files[&1].len(), 2);
    assert_eq!(files[&2].len(), 1);
    assert!(!files.contains_key(&3));
}

async fn completed_show(watched: i32) -> anivault_core::engine::runtime::EngineState {
    let state = fresh_test_state().await;
    state.storage.upsert_anime(1, r#"{"romaji":"Test"}"#, 12, None, 0).await.unwrap();
    state.storage.upsert_list_entry_full(1, "completed", watched, None, "", 0, 0).await.unwrap();
    state
}

async fn status_after(state: &anivault_core::engine::runtime::EngineState, status: Option<&str>, progress: i32) -> String {
    anivault_core::commands::update_list_entry_inner(1, status.map(Into::into), Some(progress), None, state)
        .await
        .unwrap();
    state.storage.get_list_entry(1).await.unwrap().unwrap().status
}

#[tokio::test]
async fn lowering_a_completed_shows_progress_moves_it_back_to_watching() {
    assert_eq!(status_after(&completed_show(12).await, None, 11).await, "watching");
}

#[tokio::test]
async fn a_completed_show_stays_completed_otherwise() {
    // Still at the full count, raised, or told its status outright.
    assert_eq!(status_after(&completed_show(13).await, None, 12).await, "completed");
    assert_eq!(status_after(&completed_show(5).await, None, 6).await, "completed");
    assert_eq!(status_after(&completed_show(12).await, Some("completed"), 3).await, "completed");
}

#[tokio::test]
async fn adding_a_show_syncs_it_once_and_leaves_one_already_listed_alone() {
    use anivault_core::commands::add_to_list;
    let state = fresh_test_state().await;
    anivault_core::engine::anilist::auth::store_token(&state.storage, "t").await.unwrap();
    for id in [1, 2] {
        state.storage.insert_minimal_anime(id, "Test").await.unwrap();
    }
    state.storage.upsert_list_entry_full(2, "watching", 5, None, "", 0, 0).await.unwrap();

    assert!(add_to_list(&state, 1, Some("plan_to_watch")).await.unwrap());
    assert!(!add_to_list(&state, 2, Some("plan_to_watch")).await.unwrap());
    assert_eq!(state.storage.get_list_entry(1).await.unwrap().unwrap().status, "plan_to_watch");
    assert_eq!(state.storage.get_list_entry(2).await.unwrap().unwrap().status, "watching");
    let queued = state.storage.fetch_pending_sync_rows("anilist", 50).await.unwrap();
    assert_eq!(queued.iter().map(|r| r.anime_id).collect::<Vec<_>>(), [1]);
}

#[tokio::test]
async fn undoing_an_unmap_restores_each_mapping_as_it_was() {
    use anivault_core::commands::{restore_unmapped_files_inner, UnmappedFile};
    use anivault_core::engine::storage::MappingSource;
    let state = fresh_test_state().await;
    for id in [1, 2] {
        state.storage.insert_minimal_anime(id, "Test").await.unwrap();
    }
    let paths: Vec<String> = ["D:/A/1.mkv", "D:/A/2.mkv"].map(String::from).into();
    state.storage.upsert_file_index(&paths[0], Some(1), 3, 85, MappingSource::Inherited, 1).await.unwrap();
    state.storage.upsert_file_index(&paths[1], Some(1), 4, 100, MappingSource::Manual, 1).await.unwrap();
    state.storage.unmap_file_indexes(&paths).await.unwrap();
    // Mapped elsewhere since: the undo must not take it back.
    state.storage.upsert_file_index(&paths[1], Some(2), 9, 100, MappingSource::Manual, 2).await.unwrap();

    let old = |path: &str, episode, confidence, mapping_source| UnmappedFile {
        file_path: path.into(), anime_id: 1, episode, confidence, mapping_source,
    };
    let restored = restore_unmapped_files_inner(
        vec![old(&paths[0], 3, 85, MappingSource::Inherited), old(&paths[1], 4, 100, MappingSource::Manual)],
        &state,
    ).await.unwrap();
    assert_eq!(restored, 1);
    let row = state.storage.get_file_index(&paths[0]).await.unwrap().unwrap();
    assert_eq!((row.anime_id, row.episode, row.confidence, row.mapping_source), (Some(1), Some(3), 85, MappingSource::Inherited));
    assert_eq!(state.storage.get_file_index(&paths[1]).await.unwrap().unwrap().anime_id, Some(2));
}

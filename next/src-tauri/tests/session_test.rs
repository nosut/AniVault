use anivault_core::engine::events::EngineEvent;
use anivault_core::engine::runtime::{fresh_test_state, EngineState};
use anivault_core::engine::scanner::ScanResult;
use anivault_core::engine::session::process_scan_result;

fn make_scan_result(player: &str, file: &str, title: &str) -> ScanResult {
    ScanResult {
        player_name: player.to_string(),
        file_path: Some(file.to_string()),
        window_title: Some(title.to_string()),
        detected_at_unix: 1_782_769_000,
    }
}

async fn make_state() -> EngineState {
    fresh_test_state().await
}

#[tokio::test]
async fn process_scan_result_emits_playback_detected_event() {
    let state = make_state().await;
    let result = make_scan_result("mpv.exe", "D:/Anime/Show - 01.mkv", "Show - 01");

    process_scan_result(&state, result, |_| true).await.unwrap();

    let events = state.events.drain();
    assert_eq!(events.len(), 1);
    assert!(matches!(
        events[0],
        anivault_core::engine::events::EngineEvent::PlaybackDetected { .. }
    ));
}

#[tokio::test]
async fn process_scan_result_auto_confirms_high_confidence() {
    let state = make_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Cowboy Bebop")
        .await
        .unwrap();

    // "Cowboy Bebop - 01" will be parsed to title "Cowboy Bebop" (100% match) + episode 1
    let result = make_scan_result(
        "mpv.exe",
        "D:/Anime/Cowboy Bebop - 01.mkv",
        "Cowboy Bebop - 01",
    );

    process_scan_result(&state, result, |_| true).await.unwrap();

    // Events: AnimeIdentified (auto-confirm) + StatusChanged (the new list
    // entry starts as watching) + ProgressAdvanced (history recording, since
    // 7fc141c8) + PlaybackDetected
    let events = state.events.drain();
    assert_eq!(
        events.len(),
        4,
        "should emit AnimeIdentified, StatusChanged, ProgressAdvanced and PlaybackDetected"
    );
    assert!(events.iter().any(|e| matches!(
        e,
        EngineEvent::StatusChanged { anime_id: 1, from: None, to, .. } if to == "watching"
    )));

    let has_progress = events.iter().any(|e| {
        matches!(
            e,
            EngineEvent::ProgressAdvanced { anime_id: 1, new_episode: 1, .. }
        )
    });
    assert!(has_progress, "should emit ProgressAdvanced for the auto-recorded episode");

    let has_identified = events.iter().any(|e| {
        matches!(
            e,
            EngineEvent::AnimeIdentified(ev)
                if ev.anime_id == 1 && ev.episode == 1
        )
    });
    assert!(has_identified, "should emit AnimeIdentified for auto-confirm");

    let has_playback = events.iter().any(|e| {
        matches!(e, EngineEvent::PlaybackDetected { .. })
    });
    assert!(has_playback, "should also emit PlaybackDetected");

    // File index should be written by auto-confirm
    let idx = state
        .storage
        .get_file_index("D:/Anime/Cowboy Bebop - 01.mkv")
        .await
        .unwrap()
        .expect("file index should be written by auto-confirm");
    assert_eq!(idx.anime_id, Some(1));
    assert_eq!(idx.episode, Some(1));
    assert_eq!(idx.confidence, 100);
}

#[tokio::test]
async fn process_scan_result_records_watch_history_on_advance() {
    let state = make_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Cowboy Bebop")
        .await
        .unwrap();

    let result = make_scan_result("mpv.exe", "D:/Anime/Cowboy Bebop - 01.mkv", "Cowboy Bebop - 01");
    process_scan_result(&state, result, |_| true).await.unwrap();

    let history = state.storage.list_recent_watch_history(10).await.unwrap();
    assert_eq!(history.len(), 1, "auto-detected playback should record a watch-history row");
    assert_eq!(history[0].anime_id, 1);
    assert_eq!(history[0].episode, 1);
    assert_eq!(history[0].player.as_deref(), Some("mpv.exe"));

    // Re-detecting the same episode (a later scan tick of the same file) must not
    // create a duplicate row — history advances once per newly-watched episode.
    let again = make_scan_result("mpv.exe", "D:/Anime/Cowboy Bebop - 01.mkv", "Cowboy Bebop - 01");
    process_scan_result(&state, again, |_| true).await.unwrap();
    let history = state.storage.list_recent_watch_history(10).await.unwrap();
    assert_eq!(history.len(), 1, "re-detecting the same episode must not duplicate history");
}

#[tokio::test]
async fn process_scan_result_returns_a_session_key_for_identified_playback() {
    let state = make_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Cowboy Bebop")
        .await
        .unwrap();

    let result = make_scan_result(
        "mpv.exe",
        "D:/Anime/Cowboy Bebop - 01.mkv",
        "Cowboy Bebop - 01",
    );

    let key = process_scan_result(&state, result, |_| true)
        .await
        .unwrap()
        .expect("identified playback opens a session");
    assert_eq!(key.anime_id, 1);
    assert_eq!(key.episode, 1);
    assert_eq!(key.file_key, "D:/Anime/Cowboy Bebop - 01.mkv");
}

#[tokio::test]
async fn process_scan_result_returns_no_session_key_for_unknown_playback() {
    let state = make_state().await;
    let result = make_scan_result(
        "mpv.exe",
        "D:/Anime/Nothing In The Library - 01.mkv",
        "Nothing In The Library - 01",
    );

    assert!(
        process_scan_result(&state, result, |_| true).await.unwrap().is_none(),
        "playback with no confident library match must not open a session"
    );
}

#[tokio::test]
async fn process_scan_result_falls_back_to_the_window_title_as_the_session_key() {
    let state = make_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Cowboy Bebop")
        .await
        .unwrap();

    // mpv/VLC report no file path — only a window title.
    let result = ScanResult {
        player_name: "vlc.exe".to_string(),
        file_path: None,
        window_title: Some("Cowboy Bebop - 01".to_string()),
        detected_at_unix: 1_782_769_000,
    };

    let key = process_scan_result(&state, result, |_| true)
        .await
        .unwrap()
        .expect("title-only playback still opens a session");
    assert_eq!(key.file_key, "Cowboy Bebop - 01");
}

#[tokio::test]
async fn process_scan_result_records_a_rewatched_episode_once() {
    let state = make_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Cowboy Bebop")
        .await
        .unwrap();
    for ep in 1..=3 {
        let name = format!("Cowboy Bebop - 0{ep}");
        let r = make_scan_result("mpv.exe", &format!("D:/Anime/{name}.mkv"), &name);
        process_scan_result(&state, r, |_| true).await.unwrap();
    }
    state.events.drain();

    // Rewatching episode 2, below progress 3: the history must show it as the
    // latest watch, so "up next" after playback is episode 3, not episode 1.
    let r = make_scan_result("mpv.exe", "D:/Anime/Cowboy Bebop - 02.mkv", "Cowboy Bebop - 02");
    process_scan_result(&state, r, |_| true).await.unwrap();
    let history = state.storage.list_recent_watch_history_for_anime(1, 10).await.unwrap();
    assert_eq!(history.len(), 4, "a rewatch adds a history row");
    assert_eq!(history[0].episode, 2, "the rewatch is the newest row");

    // Later ticks of the same rewatch must not add more rows.
    let r = make_scan_result("mpv.exe", "D:/Anime/Cowboy Bebop - 02.mkv", "Cowboy Bebop - 02");
    process_scan_result(&state, r, |_| true).await.unwrap();
    let history = state.storage.list_recent_watch_history_for_anime(1, 10).await.unwrap();
    assert_eq!(history.len(), 4, "repeated ticks of a rewatch write once");

    // Progress stays put and nothing claims it advanced.
    let entry = state.storage.get_list_entry(1).await.unwrap().unwrap();
    assert_eq!(entry.watched_episodes, 3);
    let events = state.events.drain();
    assert!(!events.iter().any(|e| matches!(e, EngineEvent::ProgressAdvanced { .. })));
}

#[tokio::test]
async fn a_longer_title_does_not_record_progress_on_the_shorter_show() {
    let state = make_state().await;
    state.storage.insert_minimal_anime(1, "Naruto").await.unwrap();
    let r = make_scan_result("mpv.exe", "D:/Anime/Naruto Shippuuden - 05.mkv", "Naruto Shippuuden - 05");
    assert!(process_scan_result(&state, r, |_| true).await.unwrap().is_none());
    assert!(state.storage.get_list_entry(1).await.unwrap().is_none());
}

#[tokio::test]
async fn a_mapped_movie_is_tracked_as_its_only_episode() {
    use anivault_core::engine::storage::MappingSource;
    let state = make_state().await;
    state.storage.upsert_anime(1, r#"{"romaji":"Kimi no Na wa."}"#, 1, None, 1).await.unwrap();
    let path = "D:/Anime/Kimi no Na wa.mkv";
    state.storage.upsert_file_index(path, Some(1), 0, 100, MappingSource::Manual, 1).await.unwrap();
    let r = make_scan_result("mpv.exe", path, "Kimi no Na wa");
    let key = process_scan_result(&state, r, |_| true).await.unwrap().expect("identified");
    assert_eq!(key.episode, 1);
}

#[tokio::test]
async fn the_player_showing_a_library_episode_is_picked_over_an_idle_one() {
    use anivault_core::engine::session::{pick_player, ActivePlayback, SessionKey};
    let state = make_state().await;
    state.storage.insert_minimal_anime(1, "Cowboy Bebop").await.unwrap();
    let players = [
        make_scan_result("vlc.exe", "VLC media player", "VLC media player"),
        make_scan_result("mpv.exe", "D:/Anime/Cowboy Bebop - 03.mkv", "Cowboy Bebop - 03"),
        make_scan_result("kodi.exe", "D:/Anime/Cowboy Bebop - 04.mkv", "Cowboy Bebop - 04"),
    ];
    assert_eq!(pick_player(&state, &players, None).await, 1);
    // With two playing, stay on the one already being followed.
    let session = ActivePlayback {
        key: SessionKey { anime_id: 1, episode: 4, file_key: String::new() },
        started_at: 0,
        last_seen_at: 0,
        missed_ticks: 0,
    };
    assert_eq!(pick_player(&state, &players, Some(&session)).await, 2);
    assert_eq!(pick_player(&state, &players[..1], None).await, 0);
}

#[tokio::test]
async fn a_file_is_mapped_only_once_it_counts_as_watched() {
    let state = make_state().await;
    state.storage.insert_minimal_anime(1, "Cowboy Bebop").await.unwrap();
    let path = "D:/Anime/Cowboy Bebop - 01.mkv";
    process_scan_result(&state, make_scan_result("mpv.exe", path, "Cowboy Bebop - 01"), |_| false).await.unwrap();
    assert!(state.storage.get_file_index(path).await.unwrap().is_none());
}

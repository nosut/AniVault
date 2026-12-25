use anivault_core::commands::{delete_anime_inner, set_setting_inner};
use anivault_core::engine::anilist::auth::store_token;
use anivault_core::engine::anilist::client::AniListClient;
use anivault_core::engine::anilist::import::{import_library_except, Unlisted};
use anivault_core::engine::new_episodes::{announcement, newly_ready, ReadyEpisode};
use anivault_core::engine::now_tracking::*;
use anivault_core::engine::runtime::{fresh_test_state, EngineState};
use anivault_core::engine::scanner::ScanResult;
use anivault_core::engine::session::process_scan_result;
use anivault_core::engine::storage::MappingSource;

const FILE: &str = "D:/Anime/Cowboy Bebop - 05.mkv";

fn playing(file: &str) -> ScanResult {
    ScanResult { player_name: "mpv.exe".into(), file_path: Some(file.into()), window_title: None, detected_at_unix: 1 }
}

/// Show 1 "Cowboy Bebop" (played by mistake) and show 2 "Other Show".
async fn two_shows() -> EngineState {
    let state = fresh_test_state().await;
    state.storage.insert_minimal_anime(1, "Cowboy Bebop").await.unwrap();
    state.storage.insert_minimal_anime(2, "Other Show").await.unwrap();
    state
}

async fn progress(state: &EngineState, id: i64) -> Option<(String, i32)> {
    state.storage.get_list_entry(id).await.unwrap().map(|e| (e.status, e.watched_episodes))
}

/// An AniList that answers every request with `body`.
async fn anilist(body: &'static str) -> AniListClient {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 8192];
            let _ = socket.read(&mut buf).await.unwrap();
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    AniListClient::with_endpoint("t".into(), url)
}

#[tokio::test]
async fn correcting_the_show_moves_the_recorded_episode() {
    let state = two_shows().await;
    state.storage.upsert_list_entry_full(1, "plan_to_watch", 2, Some(70), "", 1, 0).await.unwrap();
    process_scan_result(&state, playing(FILE), |_| true).await.unwrap();
    assert_eq!(progress(&state, 1).await, Some(("watching".into(), 5)));

    let report = track_as(&state, TrackAs { file: FILE, anime_id: 2, episode: 5, instead_of: Some(1), watched: false }).await.unwrap();
    assert_eq!(report, TrackAsReport { took_back: Some(5), still_on_anilist: false });
    assert_eq!(progress(&state, 1).await, Some(("plan_to_watch".into(), 2)));
    assert_eq!(state.storage.watch_history_count(1, 5).await.unwrap(), 0);
    assert_eq!(progress(&state, 2).await, Some(("watching".into(), 5)));
    assert_eq!(state.storage.watch_history_count(2, 5).await.unwrap(), 1);
    let row = state.storage.get_file_index(FILE).await.unwrap().unwrap();
    assert_eq!((row.anime_id, row.episode, row.mapping_source), (Some(2), Some(5), MappingSource::Manual));
}

#[tokio::test]
async fn correcting_before_anything_was_recorded_only_maps_the_file() {
    let state = two_shows().await;
    state.storage.upsert_list_entry_full(1, "watching", 4, None, "", 1, 0).await.unwrap();
    process_scan_result(&state, playing(FILE), |_| false).await.unwrap();
    let report = track_as(&state, TrackAs { file: FILE, anime_id: 2, episode: 3, instead_of: Some(1), watched: false }).await.unwrap();
    assert_eq!(report.took_back, None);
    assert_eq!(progress(&state, 1).await, Some(("watching".into(), 4)));
    assert_eq!(progress(&state, 2).await, Some(("watching".into(), 0)), "listed, nothing watched yet");
}

#[tokio::test]
async fn progress_changed_since_is_not_taken_back() {
    let state = two_shows().await;
    process_scan_result(&state, playing(FILE), |_| true).await.unwrap();
    state.storage.upsert_list_entry_full(1, "watching", 9, None, "", 2, 0).await.unwrap();
    track_as(&state, TrackAs { file: FILE, anime_id: 2, episode: 5, instead_of: Some(1), watched: false }).await.unwrap();
    assert_eq!(progress(&state, 1).await, Some(("watching".into(), 9)));
}

#[tokio::test]
async fn a_show_added_only_by_the_mistake_leaves_the_list_again() {
    let state = two_shows().await;
    process_scan_result(&state, playing(FILE), |_| true).await.unwrap();
    track_as(&state, TrackAs { file: FILE, anime_id: 2, episode: 5, instead_of: Some(1), watched: false }).await.unwrap();
    assert_eq!(progress(&state, 1).await, None);
}

#[tokio::test]
async fn a_correction_holds_for_a_player_that_only_shows_a_title() {
    let state = two_shows().await;
    let title = "Cowboy Bebop - 05";
    track_as(&state, TrackAs { file: title, anime_id: 2, episode: 7, instead_of: Some(1), watched: false }).await.unwrap();
    let key = process_scan_result(&state, playing(title), |_| false).await.unwrap().unwrap();
    assert_eq!((key.anime_id, key.episode), (2, 7));
    assert!(state.storage.get_file_index(title).await.unwrap().is_none());
}

#[tokio::test]
async fn an_unlisted_show_is_asked_about_unless_that_is_off_or_dismissed() {
    let state = two_shows().await;
    assert!(must_ask_first(&state, 1).await);
    let found = find_unlisted(&state, None, FILE, None).await.unwrap().unwrap();
    assert_eq!((found.anime_id, found.title.as_str(), found.episode), (1, "Cowboy Bebop", 5));

    dismiss(&state, 1).await.unwrap();
    assert_eq!(find_unlisted(&state, None, FILE, None).await.unwrap(), None);
    assert!(must_ask_first(&state, 1).await, "dismissed: still never added");

    set_setting_inner("ask_to_add_enabled", serde_json::json!(false), &state).await.unwrap();
    assert!(!must_ask_first(&state, 1).await);
    set_setting_inner("ask_to_add_enabled", serde_json::json!(true), &state).await.unwrap();
    state.storage.upsert_list_entry_full(1, "watching", 0, None, "", 1, 0).await.unwrap();
    assert!(!must_ask_first(&state, 1).await, "on the list");
}

const SEARCH: &str = r#"{"data":{"Page":{"media":[{"id":7,"title":{"romaji":"Shoujo Shuumatsu Ryokou","english":"Girls' Last Tour"},"synonyms":[],"coverImage":{"large":"c.jpg"}}]}}}"#;

#[tokio::test]
async fn a_show_not_stored_yet_is_looked_up_on_anilist() {
    let state = fresh_test_state().await;
    let client = anilist(SEARCH).await;
    let found = find_unlisted(&state, Some(&client), "D:/x/Girls Last Tour - 03.mkv", None).await.unwrap().unwrap();
    assert_eq!((found.anime_id, found.episode, found.image_url.as_deref()), (7, 3, Some("c.jpg")));
    // Only part of the title: a guess, so not asked about unless the name is a
    // release group's.
    assert_eq!(find_unlisted(&state, Some(&client), "D:/x/Girls - 03.mkv", None).await.unwrap(), None);
    assert!(find_unlisted(&state, Some(&client), "D:/x/[Group] Girls - 03.mkv", None).await.unwrap().is_some());
    assert_eq!(find_unlisted(&state, Some(&client), "D:/x/home video.mkv", None).await.unwrap(), None);
}

#[tokio::test]
async fn accepting_after_watching_records_the_episode() {
    let state = two_shows().await;
    track_as(&state, TrackAs { file: FILE, anime_id: 1, episode: 5, instead_of: None, watched: true }).await.unwrap();
    assert_eq!(progress(&state, 1).await, Some(("watching".into(), 5)));
}

const LIST: &str = r#"{"data":{"Viewer":{"id":1,"name":"x"},"MediaListCollection":{"lists":[{"entries":[
 {"status":"CURRENT","progress":3,"updatedAt":100,"media":{"id":1,"title":{"romaji":"One"},"episodes":12,"status":"RELEASING"}},
 {"status":"CURRENT","progress":4,"updatedAt":100,"media":{"id":2,"title":{"romaji":"Two"},"episodes":12,"status":"RELEASING"}}]}]}}}"#;

#[tokio::test]
async fn the_automatic_check_does_not_bring_back_a_removed_show() {
    let state = two_shows().await;
    store_token(&state.storage, "t").await.unwrap();
    delete_anime_inner(1, &state).await.unwrap();
    let removed = anivault_core::commands::removed_shows(&state).await.unwrap();
    assert_eq!(removed, [1].into());
    let client = anilist(LIST).await;
    import_library_except(&client, &state.storage, Unlisted::AddUnlessRemoved).await.unwrap();
    assert!(state.storage.fetch_anime(1).await.unwrap().is_none());
    assert_eq!(progress(&state, 2).await, Some(("watching".into(), 4)));
    // In the library again: kept up to date like any other.
    state.storage.insert_minimal_anime(1, "One").await.unwrap();
    state.storage.upsert_list_entry_full(1, "watching", 0, None, "", 1, 0).await.unwrap();
    import_library_except(&client, &state.storage, Unlisted::AddUnlessRemoved).await.unwrap();
    assert_eq!(progress(&state, 1).await, Some(("watching".into(), 3)));
}

#[tokio::test]
async fn only_the_next_episode_of_a_watched_show_is_announced_once() {
    let state = two_shows().await;
    state.storage.upsert_list_entry_full(1, "watching", 4, None, "", 1, 0).await.unwrap();
    state.storage.upsert_list_entry_full(2, "plan_to_watch", 0, None, "", 1, 0).await.unwrap();
    let files: Vec<String> = ["b5", "b6", "o1"].iter().map(|n| format!("D:/A/{n}.mkv")).collect();
    for (file, (id, ep)) in files.iter().zip([(1, 5), (1, 6), (2, 1)]) {
        state.storage.upsert_file_index(file, Some(id), ep, 100, MappingSource::Automatic, 1).await.unwrap();
    }
    let ready = newly_ready(&state, &files).await.unwrap();
    assert_eq!(ready, [ReadyEpisode { anime_id: 1, title: "Cowboy Bebop".into(), episode: 5 }]);
    assert_eq!(newly_ready(&state, &files).await.unwrap(), [], "a replaced file is not news");
}

#[test]
fn several_new_episodes_make_one_notification() {
    let ep = |title: &str, episode| ReadyEpisode { anime_id: 1, title: title.into(), episode };
    assert_eq!(announcement(&[]), None);
    assert_eq!(announcement(&[ep("A", 5)]).unwrap(), ("New episode ready".into(), "A, episode 5".into()));
    let (heading, body) = announcement(&[ep("A", 5), ep("B", 2), ep("C", 1), ep("D", 9), ep("E", 3)]).unwrap();
    assert_eq!((heading.as_str(), body.as_str()), ("5 new episodes ready", "A, B, C and 2 more"));
}

#[tokio::test]
async fn an_earlier_episode_of_the_same_show_is_not_taken_back() {
    let state = two_shows().await;
    process_scan_result(&state, playing(FILE), |_| true).await.unwrap();
    // The next file is wrongly taken for the same show and corrected at once.
    let next = "D:/Anime/Cowboy Bebop - 06.mkv";
    process_scan_result(&state, playing(next), |_| false).await.unwrap();
    let report = track_as(&state, TrackAs { file: next, anime_id: 2, episode: 1, instead_of: Some(1), watched: false }).await.unwrap();
    assert_eq!(report.took_back, None);
    assert_eq!(progress(&state, 1).await, Some(("watching".into(), 5)));
    assert_eq!(state.storage.watch_history_count(1, 5).await.unwrap(), 1);
}

/// Shows removed before AniVault kept track of removals can't be told from
/// ones added on the website, so the first check adds neither.
#[tokio::test]
async fn the_first_automatic_check_adds_nothing_to_an_existing_library() {
    let state = two_shows().await;
    state.storage.upsert_list_entry_full(2, "watching", 0, None, "", 1, 0).await.unwrap();
    let client = anilist(LIST).await;
    anivault_core::commands::pull_with(&state, &client).await.unwrap();
    assert_eq!(progress(&state, 1).await, None);
    assert_eq!(progress(&state, 2).await, Some(("watching".into(), 4)));
    assert_eq!(anivault_core::commands::removed_shows(&state).await.unwrap(), [1].into());

    // From then on, a show that is new on AniList is added.
    const MORE: &str = r#"{"data":{"Viewer":{"id":1,"name":"x"},"MediaListCollection":{"lists":[{"entries":[
     {"status":"CURRENT","progress":2,"updatedAt":100,"media":{"id":3,"title":{"romaji":"Three"},"episodes":12,"status":"RELEASING"}}]}]}}}"#;
    let client = anilist(MORE).await;
    anivault_core::commands::pull_with(&state, &client).await.unwrap();
    assert_eq!(progress(&state, 3).await, Some(("watching".into(), 2)));
}

#[tokio::test]
async fn an_empty_library_is_filled_by_the_first_automatic_check() {
    let state = fresh_test_state().await;
    let client = anilist(LIST).await;
    anivault_core::commands::pull_with(&state, &client).await.unwrap();
    assert_eq!(progress(&state, 1).await, Some(("watching".into(), 3)));
}

#[tokio::test]
async fn an_episode_recorded_by_a_yes_can_be_corrected_too() {
    let state = two_shows().await;
    state.storage.insert_minimal_anime(3, "Third Show").await.unwrap();
    track_as(&state, TrackAs { file: FILE, anime_id: 1, episode: 5, instead_of: None, watched: true }).await.unwrap();
    let report = track_as(&state, TrackAs { file: FILE, anime_id: 2, episode: 5, instead_of: Some(1), watched: false }).await.unwrap();
    assert_eq!(report.took_back, Some(5));
    assert_eq!(progress(&state, 1).await, None);
    // And once more, to a third show.
    track_as(&state, TrackAs { file: FILE, anime_id: 3, episode: 5, instead_of: Some(2), watched: false }).await.unwrap();
    assert_eq!(progress(&state, 2).await, None);
    assert_eq!(progress(&state, 3).await, Some(("watching".into(), 5)));
}

#[tokio::test]
async fn a_correction_keeps_the_score_and_status_set_since() {
    let state = two_shows().await;
    state.storage.upsert_list_entry_full(1, "watching", 4, None, "", 1, 0).await.unwrap();
    process_scan_result(&state, playing(FILE), |_| true).await.unwrap();
    state.storage.upsert_list_entry_full(1, "on_hold", 5, Some(80), "", 2, 0).await.unwrap();
    track_as(&state, TrackAs { file: FILE, anime_id: 2, episode: 5, instead_of: Some(1), watched: false }).await.unwrap();
    assert_eq!(progress(&state, 1).await, Some(("on_hold".into(), 4)));
    assert_eq!(state.storage.get_list_entry_full(1).await.unwrap().unwrap().score, Some(80));
}

#[tokio::test]
async fn a_scored_show_stays_on_the_list_when_its_episode_is_taken_back() {
    let state = two_shows().await;
    process_scan_result(&state, playing(FILE), |_| true).await.unwrap();
    state.storage.upsert_list_entry_full(1, "watching", 5, Some(80), "", 2, 0).await.unwrap();
    track_as(&state, TrackAs { file: FILE, anime_id: 2, episode: 5, instead_of: Some(1), watched: false }).await.unwrap();
    assert_eq!(progress(&state, 1).await, Some(("watching".into(), 0)));
}

/// The list is requested before the removal and answered after it.
#[tokio::test]
async fn a_show_removed_during_a_check_stays_removed() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let state = two_shows().await;
    for id in [1, 2] {
        state.storage.upsert_list_entry_full(id, "watching", 0, None, "", 1, 0).await.unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    state.storage.set_setting("anilist.first_check_done", "true", 1).await.unwrap();
    let during = state.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 8192];
            let _ = socket.read(&mut buf).await.unwrap();
            if during.storage.fetch_anime(1).await.unwrap().is_some() {
                delete_anime_inner(1, &during).await.unwrap();
            }
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{LIST}", LIST.len());
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let client = AniListClient::with_endpoint("t".into(), url);
    for _ in 0..2 {
        anivault_core::commands::pull_with(&state, &client).await.unwrap();
        assert_eq!(progress(&state, 1).await, None);
        assert_eq!(anivault_core::commands::removed_shows(&state).await.unwrap(), [1].into());
    }
}

#[tokio::test]
async fn a_file_taken_off_a_show_is_not_tracked_from_its_name_alone() {
    let state = two_shows().await;
    state.storage.upsert_file_index(FILE, Some(1), 5, 100, MappingSource::Automatic, 1).await.unwrap();
    state.storage.unmap_file_indexes(&[FILE.to_string()]).await.unwrap();
    let title = "Cowboy Bebop - 05.mkv - mpv";
    assert!(process_scan_result(&state, playing(title), |_| true).await.unwrap().is_none());
    assert_eq!(progress(&state, 1).await, None);
}

#[tokio::test]
async fn un_ignoring_a_file_lets_scans_match_it_again() {
    let state = two_shows().await;
    for batch in [false, true] {
        state.storage.upsert_file_index(FILE, Some(1), 5, 100, MappingSource::Manual, 1).await.unwrap();
        for ignored in [true, false] {
            if batch {
                state.storage.set_file_indexes_ignored(&[FILE.to_string()], ignored).await.unwrap();
            } else {
                state.storage.set_file_index_ignored(FILE, ignored).await.unwrap();
            }
        }
        assert!(!state.storage.get_file_index(FILE).await.unwrap().unwrap().is_hands_off(), "batch: {batch}");
    }
}

#[test]
fn a_failed_check_is_tried_again_within_minutes() {
    use anivault_core::engine::anilist_pull_worker::next_check_at;
    assert_eq!(next_check_at(1440, 1000, true), 1000 + 86_400);
    assert_eq!(next_check_at(1440, 1000, false), 1000 + 300);
    assert_eq!(next_check_at(2, 1000, false), 1000 + 120);
}

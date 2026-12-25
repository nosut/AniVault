//! Progress on AniList and in AniVault that haven't met yet: neither may
//! overwrite the other's higher count.
use anivault_core::commands::{add_to_list, finish_anilist_connect};
use anivault_core::engine::anilist::client::AniListClient;
use anivault_core::engine::anilist::import::merge_entry;
use anivault_core::engine::runtime::{fresh_test_state, EngineState};
use anivault_core::engine::sync_worker::{drain_queue_with, enqueue_anilist_sync};
use std::sync::{Arc, Mutex};

/// An AniList holding `entry` (JSON) for every show. Returns the pushes it got.
async fn anilist(entry: &'static str) -> (AniListClient, Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let pushes = Arc::new(Mutex::new(Vec::new()));
    let seen = pushes.clone();
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = String::new();
            let mut buf = [0u8; 8192];
            while !(request.contains("SaveMediaListEntry") || request.contains("mediaListEntry")) || !request.ends_with('}') {
                let n = socket.read(&mut buf).await.unwrap();
                assert!(n > 0, "request ended early: {request}");
                request.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
            let body = if request.contains("SaveMediaListEntry") {
                seen.lock().unwrap().push(request);
                r#"{"data":{}}"#.to_string()
            } else {
                format!(r#"{{"data":{{"Media":{{"mediaListEntry":{entry}}}}}}}"#)
            };
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (AniListClient::with_endpoint("t".into(), url), pushes)
}

async fn connected() -> EngineState {
    let state = fresh_test_state().await;
    finish_anilist_connect(&state, "t").await.unwrap();
    state.storage.upsert_anime(1, r#"{"romaji":"Show"}"#, 24, None, 1).await.unwrap();
    state
}

async fn entry(state: &EngineState) -> (String, i32, Option<i32>) {
    let e = state.storage.get_list_entry_full(1).await.unwrap().unwrap();
    (e.status, e.watched_episodes, e.score)
}

const COMPLETED: &str = r#"{"status":"COMPLETED","progress":24,"score":90,"updatedAt":50,"notes":"great"}"#;

#[tokio::test]
async fn adding_a_show_anilist_already_has_keeps_its_progress() {
    let state = connected().await;
    let (client, pushes) = anilist(COMPLETED).await;
    add_to_list(&state, 1, Some("watching")).await.unwrap();
    state.storage.upsert_list_entry_progress(1, "watching", 3, 100).await.unwrap();
    drain_queue_with(&state, &client).await.unwrap();
    assert_eq!(entry(&state).await, ("completed".into(), 24, Some(90)));
    assert!(pushes.lock().unwrap().is_empty(), "nothing to send");
    assert_eq!(state.storage.pending_sync_count("anilist").await.unwrap(), 0);

    // Compared once; a deliberate change afterwards is sent as it is.
    state.storage.upsert_list_entry_full(1, "watching", 3, Some(90), "", 200, 50).await.unwrap();
    enqueue_anilist_sync(&state, 1).await;
    drain_queue_with(&state, &client).await.unwrap();
    assert!(pushes.lock().unwrap()[0].contains(r#""progress":3"#));
}

#[tokio::test]
async fn adding_a_show_that_is_further_along_here_is_sent() {
    let state = connected().await;
    let (client, pushes) = anilist(r#"{"status":"PLANNING","progress":0,"score":70,"updatedAt":50,"notes":null}"#).await;
    add_to_list(&state, 1, Some("watching")).await.unwrap();
    state.storage.upsert_list_entry_progress(1, "watching", 3, 100).await.unwrap();
    drain_queue_with(&state, &client).await.unwrap();
    assert_eq!(entry(&state).await, ("watching".into(), 3, Some(70)));
    let pushes = pushes.lock().unwrap();
    assert_eq!(pushes.len(), 1);
    assert!(pushes[0].contains(r#""progress":3"#) && pushes[0].contains("CURRENT"));
}

#[tokio::test]
async fn adding_a_show_that_is_new_to_anilist_is_sent() {
    let state = connected().await;
    let (client, pushes) = anilist("null").await;
    add_to_list(&state, 1, Some("plan_to_watch")).await.unwrap();
    drain_queue_with(&state, &client).await.unwrap();
    assert!(pushes.lock().unwrap()[0].contains("PLANNING"));
}

#[tokio::test]
async fn progress_made_while_disconnected_is_not_lowered_after_connecting() {
    let state = fresh_test_state().await;
    state.storage.upsert_anime(1, r#"{"romaji":"Show"}"#, 24, None, 1).await.unwrap();
    // Synced long ago, then watched up to 8 without an account.
    state.storage.upsert_list_entry_full(1, "watching", 8, None, "", 100, 50).await.unwrap();
    finish_anilist_connect(&state, "t").await.unwrap();
    assert!(!merge_entry(&state.storage, 1, "watching", Some(5), Some(80), "", 500).await.unwrap());
    assert_eq!(entry(&state).await.1, 8);
    // Further along there: AniList's count is taken, and from then on its
    // later edits count as usual.
    assert!(merge_entry(&state.storage, 1, "watching", Some(9), Some(80), "", 600).await.unwrap());
    assert!(merge_entry(&state.storage, 1, "watching", Some(7), Some(80), "", 700).await.unwrap());
    assert_eq!(entry(&state).await.1, 7);
}

#[tokio::test]
async fn reconnecting_an_expired_login_compares_nothing_again() {
    let state = connected().await;
    state.storage.upsert_list_entry_full(1, "watching", 8, None, "", 100, 50).await.unwrap();
    finish_anilist_connect(&state, "t2").await.unwrap();
    assert!(merge_entry(&state.storage, 1, "watching", Some(5), None, "", 500).await.unwrap());
}

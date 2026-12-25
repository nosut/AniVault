use anivault_core::commands::{
    get_sonarr_status_inner, disconnect_sonarr_inner, remap_sonarr_inner,
};
use anivault_core::engine::runtime::fresh_test_state;

#[tokio::test]
async fn sonarr_status_not_connected_when_no_key() {
    let state = fresh_test_state().await;
    let status = get_sonarr_status_inner(&state).await.unwrap();
    assert!(!status.connected);
    assert_eq!(status.series_count, 0);
    assert_eq!(status.mapped_count, 0);
}

#[tokio::test]
async fn disconnect_sonarr_cleans_up() {
    let state = fresh_test_state().await;

    // Set fake connection settings
    state.storage.set_setting("sonarr.url", r#""http://localhost:8989""#, 1)
        .await
        .unwrap();

    let _ = disconnect_sonarr_inner(&state).await;
    let status = get_sonarr_status_inner(&state).await.unwrap();
    assert!(!status.connected);
}

#[tokio::test]
async fn remap_sonarr_updates_mapping() {
    let state = fresh_test_state().await;

    // Insert a series + unmapped mapping
    let series = anivault_core::engine::storage::SonarrSeriesDb {
        sonarr_id: 42,
        title: "Test Series".into(),
        season_count: 1,
        episode_count: 12,
        episode_file_count: 0,
        monitored: true,
        next_airing: None,
        path: None,
        poster_url: None,
        overview: None,
        network: None,
        status: None,
        added: 1,
        last_synced: 1,
    };
    state.storage.sonarr_series_upsert(&series).await.unwrap();

    let mapping = anivault_core::engine::storage::SonarrMappingDb {
        id: None,
        sonarr_id: 42,
        anime_id: None,
        title_match: "Test".into(),
        confidence: 20,
        mapped_at: 1,
        user_confirmed: false,
    };
    state.storage.sonarr_mapping_upsert(&mapping).await.unwrap();

    // Insert a test anime
    state.storage.insert_minimal_anime(99, "Test Anime").await.unwrap();

    // Remap
    remap_sonarr_inner(42, Some(99), &state).await.unwrap();

    let updated = state.storage.sonarr_mapping_by_anime(99).await.unwrap();
    assert!(updated.is_some());
    let updated = updated.unwrap();
    assert_eq!(updated.sonarr_id, 42);
    assert!(updated.user_confirmed);
    // The Sonarr title is what the unmapped list sorts and displays by.
    assert_eq!(updated.title_match, "Test");
}

#[tokio::test]
async fn a_connection_whose_first_import_fails_is_not_saved() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let (status, body) = if request.contains("/system/status") {
                ("200 OK", r#"{"version":"4.0.0"}"#)
            } else {
                ("500 Internal Server Error", "{}")
            };
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let state = anivault_core::engine::runtime::fresh_test_state().await;
    let err = anivault_core::commands::connect_sonarr_inner(&url, "key", &state).await.unwrap_err();
    assert!(err.to_string().contains("500"), "{err}");
    assert!(!anivault_core::commands::get_sonarr_status_inner(&state).await.unwrap().connected);
}

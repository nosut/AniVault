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

/// A Sonarr that answers each request with `route(path)`.
async fn stub_sonarr(route: impl Fn(&str) -> String + Send + 'static) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let body = route(request.split_whitespace().nth(1).unwrap_or(""));
            let reply = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    url
}

async fn import_from(url: &str, state: &anivault_core::engine::runtime::EngineState) -> anyhow::Result<()> {
    let client = anivault_core::engine::sonarr::client::SonarrClient::new(url.into(), "key".into());
    anivault_core::engine::sonarr::import::import_sonarr_series(&client, &state.storage).await?;
    Ok(())
}

/// Two series: 1 tagged "mine", 2 untagged.
fn tagged_library(path: &str) -> String {
    if path.contains("/tag") {
        return r#"[{"id":7,"label":"mine"}]"#.into();
    }
    r#"[{"id":1,"title":"Tagged","monitored":true,"tags":[7]},{"id":2,"title":"Untagged","monitored":true,"tags":[]}]"#.into()
}

async fn series_ids(state: &anivault_core::engine::runtime::EngineState) -> Vec<i64> {
    let mut ids: Vec<i64> =
        state.storage.list_sonarr_series().await.unwrap().iter().map(|s| s.sonarr_id).collect();
    ids.sort();
    ids
}

#[tokio::test]
async fn without_a_saved_tag_filter_every_series_is_imported() {
    let url = stub_sonarr(tagged_library).await;
    let state = fresh_test_state().await;
    import_from(&url, &state).await.unwrap();
    assert_eq!(series_ids(&state).await, vec![1, 2]);
}

#[tokio::test]
async fn an_unreadable_tag_filter_stops_the_import() {
    let url = stub_sonarr(tagged_library).await;
    let state = fresh_test_state().await;
    state.storage.set_setting("sonarr.wanted_tags", "not json", 1).await.unwrap();
    assert!(import_from(&url, &state).await.is_err());
    assert!(series_ids(&state).await.is_empty());
}

#[tokio::test]
async fn a_hand_made_mapping_outlives_the_series_losing_its_tag() {
    let url = stub_sonarr(tagged_library).await;
    let state = fresh_test_state().await;
    state.storage.insert_minimal_anime(99, "Something Else").await.unwrap();
    import_from(&url, &state).await.unwrap();
    remap_sonarr_inner(2, Some(99), &state).await.unwrap();

    state.storage.set_setting("sonarr.wanted_tags", r#"["mine"]"#, 1).await.unwrap();
    import_from(&url, &state).await.unwrap();
    let kept = state.storage.sonarr_mapping_by_anime(99).await.unwrap().expect("mapping kept");
    assert_eq!(kept.sonarr_id, 2);
}

#[tokio::test]
async fn series_without_a_hand_made_mapping_or_gone_from_sonarr_are_dropped() {
    let url = stub_sonarr(tagged_library).await;
    let state = fresh_test_state().await;
    state.storage.insert_minimal_anime(99, "Something Else").await.unwrap();
    import_from(&url, &state).await.unwrap();
    remap_sonarr_inner(1, Some(99), &state).await.unwrap();
    state.storage.set_setting("sonarr.wanted_tags", r#"["mine"]"#, 1).await.unwrap();
    import_from(&url, &state).await.unwrap();
    assert_eq!(series_ids(&state).await, vec![1]);

    let empty = stub_sonarr(|_| "[]".into()).await;
    import_from(&empty, &state).await.unwrap();
    assert!(series_ids(&state).await.is_empty());
}

/// The calendar for one followed show mapped to series 5, when Sonarr is the
/// only source: (show, episode number) per airing.
async fn sonarr_calendar(season: i32, number: i32) -> Vec<(i64, Option<i32>)> {
    let at = (chrono::Utc::now() + chrono::Duration::days(3)).format("%Y-%m-%dT%H:%M:%SZ");
    let airing = format!(
        r#"[{{"id":500,"seriesId":5,"seasonNumber":{season},"episodeNumber":{number},"airDateUtc":"{at}","series":{{"title":"Show"}}}}]"#
    );
    let url = stub_sonarr(move |path| if path.contains("/calendar") { airing.clone() } else { "[]".into() }).await;
    let state = fresh_test_state().await;
    let key = anivault_core::engine::secrets::protect_secret("k").unwrap();
    state.storage.set_setting("sonarr.url", &format!("\"{url}\""), 1).await.unwrap();
    state.storage.set_setting("sonarr.api_key", &key, 1).await.unwrap();
    for (id, title, year) in [(10, "Show", 2025), (11, "Show Part 2", 2026)] {
        let titles = serde_json::json!({ "romaji": title }).to_string();
        state.storage.upsert_anime(id, &titles, 12, None, 0).await.unwrap();
        state.storage.set_anime_season(id, Some("FALL"), Some(year)).await.unwrap();
        state.storage.set_anime_format(id, Some("TV")).await.unwrap();
        state.storage.upsert_list_entry_full(id, "watching", 0, None, "", 1, 1).await.unwrap();
    }
    state.storage.sonarr_series_upsert(&anivault_core::engine::storage::SonarrSeriesDb {
        sonarr_id: 5, title: "Show".into(), season_count: 2, episode_count: 24, episode_file_count: 0,
        monitored: true, next_airing: None, path: None, poster_url: None, overview: None, network: None,
        status: None, added: 1, last_synced: 1,
    }).await.unwrap();
    remap_sonarr_inner(5, Some(10), &state).await.unwrap();
    anivault_core::commands::get_calendar_inner(&state)
        .await
        .unwrap()
        .iter()
        .map(|e| (e.anime_id, e.next_episode))
        .collect()
}

#[tokio::test]
async fn sonarr_calendar_numbers_a_first_season_as_it_is() {
    assert_eq!(sonarr_calendar(1, 3).await, vec![(10, Some(3))]);
}

#[tokio::test]
async fn sonarr_calendar_sends_a_later_cour_to_its_own_entry() {
    assert_eq!(sonarr_calendar(1, 14).await, vec![(11, Some(2))]);
}

#[tokio::test]
async fn sonarr_calendar_leaves_out_an_episode_number_it_cant_tell() {
    assert_eq!(sonarr_calendar(2, 5).await, vec![(10, None)]);
}

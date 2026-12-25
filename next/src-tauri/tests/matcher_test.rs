use anivault_core::engine::matcher::{confirm_identification, recognize_file};
use anivault_core::engine::runtime::{fresh_test_state, EngineState};
use anivault_core::engine::storage::MappingSource;

async fn test_state() -> EngineState {
    fresh_test_state().await
}

#[tokio::test]
async fn recognize_known_file_skips_matching() {
    let state = test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Cowboy Bebop")
        .await
        .unwrap();
    state
        .storage
        .upsert_file_index(
            "D:/Anime/Cowboy Bebop - 01.mkv",
            Some(1),
            1,
            100,
            MappingSource::Manual,
            1_782_769_008,
        )
        .await
        .unwrap();

    let result = recognize_file("D:/Anime/Cowboy Bebop - 01.mkv", None, &state.storage)
        .await
        .unwrap();
    assert!(result.known_file);
    assert_eq!(result.candidates.len(), 1);
    assert_eq!(result.candidates[0].anime_id, 1);
    assert_eq!(result.candidates[0].confidence, 100);
}

#[tokio::test]
async fn recognize_new_file_parses_and_searches() {
    let state = test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Mushishi")
        .await
        .unwrap();

    // Use full path — strip_path in matcher handles directory stripping
    let result = recognize_file("D:/Anime/Mushishi - 07.mkv", None, &state.storage)
        .await
        .unwrap();
    assert!(!result.known_file);
    assert_eq!(result.parsed.as_ref().unwrap().episode_number, 7);
    assert!(
        result.candidates.iter().any(|c| c.anime_id == 1),
        "Should find candidate with anime_id 1, got candidates: {:?}",
        result.candidates
    );
}

#[tokio::test]
async fn confirm_identification_upserts_file_index() {
    let state = test_state().await;
    state
        .storage
        .insert_minimal_anime(42, "Test Anime")
        .await
        .unwrap();

    confirm_identification(&state, "D:/Anime/Test - 03.mkv", 42, 3)
        .await
        .unwrap();

    let idx = state
        .storage
        .get_file_index("D:/Anime/Test - 03.mkv")
        .await
        .unwrap()
        .expect("file index should exist");
    assert_eq!(idx.anime_id, Some(42));
    assert_eq!(idx.episode, Some(3));
    assert_eq!(idx.confidence, 100);
    assert_eq!(idx.mapping_source, MappingSource::Manual);

    let events = state.events.drain();
    assert!(events.iter().any(|e| matches!(
        e,
        anivault_core::engine::events::EngineEvent::AnimeIdentified(ev)
            if ev.anime_id == 42 && ev.episode == 3
    )));
}

/// The Now Playing Confirm button hands over whatever the scanner called a file
/// path, which for mpv/VLC is the window title. Indexing that would create a row
/// keyed by a string that is not a file — it can never be looked up by path, and
/// Up Next would offer it as something to play.
#[tokio::test]
async fn confirm_identification_does_not_index_a_window_title() {
    let state = test_state().await;
    state
        .storage
        .insert_minimal_anime(42, "Test Anime")
        .await
        .unwrap();

    let window_title = "Test Anime S01E03 An Episode Title - mpv";
    confirm_identification(&state, window_title, 42, 3)
        .await
        .unwrap();

    assert!(
        state
            .storage
            .get_file_index(window_title)
            .await
            .unwrap()
            .is_none(),
        "a window title must never become a file index key"
    );

    let events = state.events.drain();
    assert!(
        events.iter().any(|e| matches!(
            e,
            anivault_core::engine::events::EngineEvent::AnimeIdentified(ev)
                if ev.anime_id == 42 && ev.episode == 3
        )),
        "the identification itself is still worth publishing"
    );
}

#[tokio::test]
async fn recognize_file_ranks_candidates_by_score_including_synonyms() {
    let state = test_state().await;
    let titles = serde_json::json!({
        "romaji": "Koe no Katachi",
        "english": "A Silent Voice",
        "japanese": null,
        "synonyms": ["Silent Voice"]
    })
    .to_string();
    state
        .storage
        .upsert_anime(1, &titles, 1, None, 0)
        .await
        .unwrap();

    // Matches only via the synonym, not romaji/english — this exercises the
    // synonym branch that a naive port of the old inline scoring could drop.
    let result = recognize_file("D:/Anime/Silent Voice - 01.mkv", None, &state.storage)
        .await
        .unwrap();

    assert!(
        result
            .candidates
            .iter()
            .any(|c| c.anime_id == 1 && c.confidence >= 80),
        "expected a high-confidence synonym match, got {:?}",
        result.candidates
    );
}

/// mpv reports the mkv's *embedded* title, which carries no `.mkv` extension —
/// so neither the path lookup nor the filename fallback can fire, and the title
/// search sees only the base show name. That name is an exact (100) match on the
/// season-1 entry and only an 80 containment match on "… 2nd Season", so a
/// season-2 episode used to bind the session to season 1 — and Up Next then
/// offered S01E06 after S02E05.
#[tokio::test]
async fn embedded_title_with_a_season_marker_prefers_the_mapped_season_entry() {
    let state = test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Kusuriya no Hitorigoto")
        .await
        .unwrap();
    state
        .storage
        .insert_minimal_anime(2, "Kusuriya no Hitorigoto 2nd Season")
        .await
        .unwrap();
    for (path, anime_id) in [
        (
            "Y:/Anime/The Apothecary Diaries/Season 1/The Apothecary Diaries - S01E05 - Covert Operations.mkv",
            1,
        ),
        (
            "Y:/Anime/The Apothecary Diaries/Season 2/The Apothecary Diaries - S02E05 - The Moon Fairy.mkv",
            2,
        ),
    ] {
        state
            .storage
            .upsert_file_index(
                path,
                Some(anime_id),
                5,
                100,
                MappingSource::Manual,
                1_782_769_008,
            )
            .await
            .unwrap();
    }

    let title = "Kusuriya no Hitorigoto - S02E05 - The Moon Fairy - mpv";
    let result = recognize_file(title, Some(title), &state.storage)
        .await
        .unwrap();

    assert_eq!(result.parsed.as_ref().unwrap().season_number, Some(2));
    assert_eq!(
        result.candidates.first().map(|c| c.anime_id),
        Some(2),
        "season 2 should win, got: {:?}",
        result.candidates
    );
}

#[tokio::test]
async fn embedded_title_for_season_one_still_prefers_the_base_entry() {
    let state = test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Kusuriya no Hitorigoto")
        .await
        .unwrap();
    state
        .storage
        .insert_minimal_anime(2, "Kusuriya no Hitorigoto 2nd Season")
        .await
        .unwrap();
    for (path, anime_id) in [
        (
            "Y:/Anime/The Apothecary Diaries/Season 1/The Apothecary Diaries - S01E06 - The Garden Party.mkv",
            1,
        ),
        (
            "Y:/Anime/The Apothecary Diaries/Season 2/The Apothecary Diaries - S02E06 - The Crystal Pavilion.mkv",
            2,
        ),
    ] {
        state
            .storage
            .upsert_file_index(
                path,
                Some(anime_id),
                6,
                100,
                MappingSource::Manual,
                1_782_769_008,
            )
            .await
            .unwrap();
    }

    let title = "Kusuriya no Hitorigoto - S01E06 - The Garden Party - mpv";
    let result = recognize_file(title, Some(title), &state.storage)
        .await
        .unwrap();

    assert_eq!(
        result.candidates.first().map(|c| c.anime_id),
        Some(1),
        "season 1 should win, got: {:?}",
        result.candidates
    );
}

/// Nothing is mapped, so the season has to come from the candidates' own titles.
#[tokio::test]
async fn season_marker_falls_back_to_the_season_named_in_the_title() {
    let state = test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Kusuriya no Hitorigoto")
        .await
        .unwrap();
    state
        .storage
        .insert_minimal_anime(2, "Kusuriya no Hitorigoto 2nd Season")
        .await
        .unwrap();
    state
        .storage
        .insert_minimal_anime(3, "Kusuriya no Hitorigoto 3rd Season")
        .await
        .unwrap();

    let title = "Kusuriya no Hitorigoto - S02E05 - The Moon Fairy - mpv";
    let result = recognize_file(title, Some(title), &state.storage)
        .await
        .unwrap();

    assert_eq!(
        result.candidates.first().map(|c| c.anime_id),
        Some(2),
        "the 2nd Season entry should win, got: {:?}",
        result.candidates
    );
}

/// A filename with no season marker must rank exactly as it did before.
#[tokio::test]
async fn without_a_season_marker_ranking_is_unchanged() {
    let state = test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Mushishi")
        .await
        .unwrap();
    state
        .storage
        .insert_minimal_anime(2, "Mushishi 2nd Season")
        .await
        .unwrap();

    let result = recognize_file("D:/Anime/Mushishi - 07.mkv", None, &state.storage)
        .await
        .unwrap();

    assert_eq!(result.parsed.as_ref().unwrap().season_number, None);
    assert_eq!(
        result.candidates.first().map(|c| c.anime_id),
        Some(1),
        "got: {:?}",
        result.candidates
    );
}

/// A weak word-overlap match that happens to be some *other* show's second
/// season must not be floated over the real match — it would sink the real one
/// below the auto-confirm threshold and stop tracking altogether.
#[tokio::test]
async fn a_weak_match_is_not_promoted_by_the_season_in_its_title() {
    let state = test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Sword Art Online")
        .await
        .unwrap();
    state
        .storage
        .insert_minimal_anime(2, "Sword Art Alternative 2nd Season")
        .await
        .unwrap();

    let result = recognize_file("D:/Anime/Sword Art Online S02E04.mkv", None, &state.storage)
        .await
        .unwrap();

    assert_eq!(
        result.candidates.first().map(|c| c.anime_id),
        Some(1),
        "got: {:?}",
        result.candidates
    );
}

/// A split cour's "Part 2" is not season 2: the real second season wins.
#[tokio::test]
async fn a_split_cour_part_two_does_not_outrank_the_real_second_season() {
    let state = test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Mushoku Tensei: Isekai Ittara Honki Dasu Part 2")
        .await
        .unwrap();
    state
        .storage
        .insert_minimal_anime(2, "Mushoku Tensei II: Isekai Ittara Honki Dasu")
        .await
        .unwrap();

    let title = "Mushoku Tensei - S02E05 - mpv";
    let result = recognize_file(title, Some(title), &state.storage)
        .await
        .unwrap();

    assert_eq!(
        result.candidates.first().map(|c| c.anime_id),
        Some(2),
        "got: {:?}",
        result.candidates
    );
}

/// "Final Season Part 2" names no season number, so it must not be demoted for
/// an S04 file below an entry that explicitly says season 3.
#[tokio::test]
async fn final_season_part_two_is_not_demoted_for_a_season_four_file() {
    let state = test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Shingeki no Kyojin Season 3 Part 2")
        .await
        .unwrap();
    state
        .storage
        .insert_minimal_anime(2, "Shingeki no Kyojin: The Final Season Part 2")
        .await
        .unwrap();

    let title = "Shingeki no Kyojin - S04E20 - mpv";
    let result = recognize_file(title, Some(title), &state.storage)
        .await
        .unwrap();

    assert_eq!(
        result.candidates.first().map(|c| c.anime_id),
        Some(2),
        "got: {:?}",
        result.candidates
    );
}

/// A mapped file for the same season is strong evidence only for a candidate
/// that is plausibly the show at all; a weak word-overlap hit stays below.
#[tokio::test]
async fn an_indexed_file_does_not_float_a_weak_title_match_to_the_top() {
    let state = test_state().await;
    state
        .storage
        .insert_minimal_anime(1, "Vinland Saga")
        .await
        .unwrap();
    state
        .storage
        .insert_minimal_anime(2, "Zombieland Saga")
        .await
        .unwrap();
    state
        .storage
        .upsert_file_index(
            "Y:/Anime/Zombieland Saga/Season 2/Zombieland Saga - S02E05.mkv",
            Some(2),
            5,
            100,
            MappingSource::Manual,
            1_782_769_008,
        )
        .await
        .unwrap();

    let title = "Vinland Saga - S02E05 - mpv";
    let result = recognize_file(title, Some(title), &state.storage)
        .await
        .unwrap();

    assert_eq!(result.candidates.first().map(|c| c.anime_id), Some(1), "got: {:?}", result.candidates);
    assert_eq!(result.candidates[0].confidence, 100);
}

#[test]
fn score_titles_json_counts_the_derived_english_title() {
    use anivault_core::engine::matcher::score_titles_json;
    let titles = r#"{"romaji":"Sousou no Frieren 3rd Season","english":null,"english_derived":"Frieren Season 3","synonyms":[]}"#;
    assert_eq!(score_titles_json("Frieren Season 3", titles), 100);
}

/// The played name says more than the library title does, so it is most likely
/// a different show: "Naruto Shippuuden" is not "Naruto".
#[test]
fn a_library_title_inside_a_longer_played_title_is_not_a_confident_match() {
    use anivault_core::engine::matcher::score_titles_json;
    let naruto = r#"{"romaji":"Naruto","synonyms":[]}"#;
    assert!(score_titles_json("Naruto Shippuuden", naruto) < 40, "low enough that the library scan skips it too");
}

#[test]
fn a_shortened_title_or_an_added_year_is_still_a_confident_match() {
    use anivault_core::engine::matcher::score_titles_json;
    let frieren = r#"{"romaji":"Sousou no Frieren","english":"Frieren: Beyond Journey's End"}"#;
    assert_eq!(score_titles_json("Frieren", frieren), 80);
    let fruits = r#"{"romaji":"Fruits Basket"}"#;
    assert_eq!(score_titles_json("Fruits Basket (2019)", fruits), 80);
}

#[tokio::test]
async fn a_bare_filename_does_not_match_a_file_that_merely_ends_with_it() {
    let state = test_state().await;
    state.storage.insert_minimal_anime(1, "Show").await.unwrap();
    state
        .storage
        .upsert_file_index("Y:\\Anime\\Show\\Show - 01.mkv", Some(1), 1, 100, MappingSource::Manual, 1)
        .await
        .unwrap();
    assert!(state.storage.get_file_index_by_filename("01.mkv").await.unwrap().is_none());
    assert!(state.storage.get_file_index_by_filename("show - 01.MKV").await.unwrap().is_some());
}

#[tokio::test]
async fn confirming_a_movie_without_an_episode_number_records_it() {
    let state = test_state().await;
    state.storage.upsert_anime(1, r#"{"romaji":"Kimi no Na wa."}"#, 1, None, 1).await.unwrap();
    confirm_identification(&state, "Kimi no Na wa.mkv - mpv", 1, 0).await.unwrap();
    assert_eq!(state.storage.get_list_entry(1).await.unwrap().unwrap().watched_episodes, 1);
}

#[tokio::test]
async fn confirming_a_series_without_an_episode_number_says_why_it_cannot() {
    let state = test_state().await;
    state.storage.upsert_anime(1, r#"{"romaji":"Show"}"#, 12, None, 1).await.unwrap();
    let err = confirm_identification(&state, "Show.mkv - mpv", 1, 0).await.unwrap_err();
    assert!(err.to_string().contains("episode number"), "{err}");
}

#[test]
fn a_short_title_inside_another_word_or_mid_title_is_not_a_match() {
    use anivault_core::engine::matcher::score_titles_json;
    assert!(score_titles_json("Gate", r#"{"romaji":"Steins;Gate"}"#) < 40);
    assert!(score_titles_json("Another", r#"{"romaji":"Yet Another World"}"#) < 40);
    // Whole words still count, at the start or when there are several.
    assert_eq!(score_titles_json("Gate", r#"{"romaji":"Gate: Jieitai Kanochi nite"}"#), 80);
    assert_eq!(score_titles_json("no Hitorigoto", r#"{"romaji":"Kusuriya no Hitorigoto"}"#), 80);
}

#[tokio::test]
async fn a_file_the_user_unmapped_is_not_matched_again_by_playing_it() {
    let state = fresh_test_state().await;
    state.storage.insert_minimal_anime(1, "Vinland Saga").await.unwrap();
    let path = "D:/Anime/Vinland Saga - 05.mkv";
    state.storage.upsert_file_index(path, Some(1), 5, 100, MappingSource::Automatic, 1).await.unwrap();
    state.storage.unmap_file_indexes(&[path.to_string()]).await.unwrap();
    let result = recognize_file(path, None, &state.storage).await.unwrap();
    // Still offered as a guess, below what tracking acts on by itself.
    assert!(result.candidates[0].confidence < 60, "{:?}", result.candidates);
}

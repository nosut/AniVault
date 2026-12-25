use crate::engine::events::{EngineEvent, MatchCandidate};
use crate::engine::parser::{parse_filename, season_in_filename, season_in_title, ParsedFilename};
use crate::engine::runtime::EngineState;
use crate::engine::storage::{MappingSource, Storage};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RecognitionResult {
    pub known_file: bool,
    pub parsed: Option<ParsedFilename>,
    pub candidates: Vec<MatchCandidate>,
    /// The episode the file index records for a known file. It can differ
    /// from the filename's: S01E14 of a 2nd cour Sonarr keeps in season 1 is
    /// the cour's episode 1, and a manual mapping sets its own.
    #[serde(default)]
    pub known_episode: Option<i32>,
}

/// Score a query against every title variant stored in an anime row's `titles_json`
/// (romaji, english, the derived English display title, japanese, and synonyms).
/// Returns the best match score 0..=100.
/// Shared by the real-time recognizer and the library scanner so both rank identically.
pub fn score_titles_json(query: &str, titles_json: &str) -> u8 {
    let titles: serde_json::Value = serde_json::from_str(titles_json).unwrap_or_default();
    let mut best = 0u8;
    for key in ["romaji", "english", "english_derived", "japanese"] {
        if let Some(t) = titles[key].as_str() {
            best = best.max(score_title_match(query, t));
        }
    }
    if let Some(arr) = titles["synonyms"].as_array() {
        for v in arr {
            if let Some(s) = v.as_str() {
                best = best.max(score_title_match(query, s));
            }
        }
    }
    best
}

pub(crate) fn normalize_title(title: &str) -> String {
    title
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A word that tells releases of a show apart without naming another show.
fn is_title_noise(word: &str) -> bool {
    word == "tv"
        || (word.len() == 4 && word.parse::<u32>().is_ok_and(|y| (1950..2100).contains(&y)))
}

fn score_title_match(query: &str, candidate: &str) -> u8 {
    let q = normalize_title(query);
    let c = normalize_title(candidate);
    if q == c {
        return 100;
    }
    // Containment match — but guard against a very short title matching inside an
    // unrelated longer one (e.g. "K" or "Air" is a substring of countless titles).
    // Only award the containment score when the shorter (contained) string is
    // long enough to be a meaningful signal.
    //
    // A query that says *more* than the candidate is usually a different show
    // ("Naruto Shippuuden" is not "Naruto"), so then only a year or "TV" may be
    // left over. A query that says less is a shortened title, which is fine when
    // it is whole words ("Gate" is not "Steins;Gate") and is either the start of
    // the title or more than one word of it.
    let shortened = format!(" {c} ").contains(&format!(" {q} ")) && (c.starts_with(&q) || q.contains(' '));
    let only_noise_added = || q.contains(&c) && q.replacen(&c, " ", 1).split_whitespace().all(is_title_noise);
    if q.len().min(c.len()) >= 4 && (shortened || only_noise_added()) {
        return 80;
    }
    // Simple word-overlap score
    let q_words: std::collections::HashSet<&str> = q.split_whitespace().collect();
    let c_words: std::collections::HashSet<&str> = c.split_whitespace().collect();
    let overlap = q_words.intersection(&c_words).count();
    let total = q_words.len().max(c_words.len());
    if total == 0 {
        return 0;
    }
    ((overlap as f64 / total as f64) * 60.0) as u8
}

/// Does this string look like a real filesystem path (vs. a player's window
/// title)? Real paths contain a directory separator; mpv/VLC titles don't.
/// Used to avoid indexing/looking-up bogus window-title "paths".
pub fn looks_like_path(s: &str) -> bool {
    s.contains('\\') || s.contains('/')
}

/// Extract just the filename from a path for parsing.
/// Preserves the full path for file index lookups.
fn strip_path(file_path: &str) -> &str {
    std::path::Path::new(file_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(file_path)
}

/// Pull the video filename (up to and including its extension) out of a window
/// title / path. mpv/VLC put "<filename>.mkv - mpv" in the title, so the
/// substring ending at the last video extension is the filename we indexed.
pub(crate) fn extract_video_filename(text: &str) -> Option<String> {
    const EXTS: &[&str] = &["mkv", "mp4", "avi", "mov", "wmv", "flv", "webm", "m4v"];
    // Match on the original bytes, ASCII case-insensitively: offsets taken from
    // a lowercased copy drift wherever lowercasing changes a char's byte length
    // (e.g. "İ"). The patterns are ASCII, so a match always ends on a char boundary.
    let bytes = text.as_bytes();
    let mut best_end: Option<usize> = None;
    for ext in EXTS {
        let pat = format!(".{ext}");
        let pat = pat.as_bytes();
        if let Some(pos) = bytes
            .windows(pat.len())
            .rposition(|w| w.eq_ignore_ascii_case(pat))
        {
            let end = pos + pat.len();
            best_end = Some(best_end.map_or(end, |b| b.max(end)));
        }
    }
    best_end.map(|end| text[..end].trim().to_string())
}

/// Build a "known file" recognition result for an already-mapped anime id.
/// `Ok(None)` only when the mapped show no longer exists. A failed read is an
/// error: falling through to title matching could record progress against a
/// different show than the one the file is mapped to.
async fn known_result(
    storage: &Storage,
    anime_id: i64,
    confidence: i32,
    episode: Option<i32>,
) -> anyhow::Result<Option<RecognitionResult>> {
    let Some(anime) = storage.fetch_anime(anime_id).await? else { return Ok(None) };
    let titles: serde_json::Value = serde_json::from_str(&anime.titles_json).unwrap_or_default();
    let title = titles["romaji"].as_str().unwrap_or("Unknown").to_string();
    Ok(Some(RecognitionResult {
        known_file: true,
        parsed: None,
        candidates: vec![MatchCandidate {
            anime_id,
            title,
            confidence: confidence as u8,
            match_source: "file_index".to_string(),
        }],
        known_episode: episode.filter(|e| *e > 0),
    }))
}

/// The most a guess may score when tracking must not act on it by itself.
const SUGGESTION_ONLY: u8 = 59;

pub async fn recognize_file(
    file_path: &str,
    window_title: Option<&str>,
    storage: &Storage,
) -> anyhow::Result<RecognitionResult> {
    // 1. Exact full-path index lookup — only for real paths. Players like mpv put
    //    the window title in `file_path`, which must never be used as a file key.
    // The user took this file off a show (or ignored it): titles may still
    // suggest one, but never with enough confidence to track it unasked.
    let mut hands_off = false;
    if looks_like_path(file_path) {
        if let Some(existing) = storage.get_file_index(file_path).await? {
            hands_off |= existing.is_hands_off();
            if let Some(anime_id) = existing.anime_id {
                if let Some(res) = known_result(storage, anime_id, existing.confidence, existing.episode).await? {
                    return Ok(res);
                }
            }
        }
    }

    // 2. Filename fallback — mpv/VLC only expose the filename in the window title,
    //    not the absolute path, so match the mapped file by its basename. This is
    //    what lets a played S04E13 file resolve to the *Season 4* entry rather than
    //    falling through to a title match on the base-season entry.
    // A real path (read from the player's command line) beats the window title,
    // which may be an embedded title tag naming no show.
    let is_path = looks_like_path(file_path);
    let fname_source = if is_path { file_path } else { window_title.unwrap_or(file_path) };
    if let Some(fname) = extract_video_filename(fname_source) {
        match storage.get_file_index_by_filename(&fname).await? {
            Some(existing) => {
                if let Some(anime_id) = existing.anime_id {
                    if let Some(res) = known_result(storage, anime_id, existing.confidence, existing.episode).await? {
                        return Ok(res);
                    }
                }
            }
            None => hands_off |= storage.is_hands_off_filename(&fname).await?,
        }
    }

    // Parse the filename (use window title as-is, or strip directory from file path)
    let parse_source = if is_path { strip_path(file_path) } else { window_title.unwrap_or(file_path) };
    let parsed = match parse_filename(parse_source, None) {
        Some(p) => p,
        None => {
            return Ok(RecognitionResult {
                known_file: false,
                parsed: None,
                candidates: vec![],
                known_episode: None,
            })
        }
    };

    // Search local library with normalized title
    let matches = storage
        .search_anime_by_title(&parsed.cleaned_title, 10)
        .await?;

    let mut candidates: Vec<MatchCandidate> = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();

    for anime in &matches {
        if !seen_ids.insert(anime.id) {
            continue;
        }
        let titles: serde_json::Value =
            serde_json::from_str(&anime.titles_json).unwrap_or_default();
        let romaji = titles["romaji"].as_str().unwrap_or("");

        let mut confidence = score_titles_json(&parsed.cleaned_title, &anime.titles_json);
        if hands_off {
            confidence = confidence.min(SUGGESTION_ONLY);
        }

        if confidence >= 20 {
            candidates.push(MatchCandidate {
                anime_id: anime.id,
                title: romaji.to_string(),
                confidence,
                match_source: "title_match".to_string(),
            });
        }
    }

    candidates.sort_by(|a, b| b.confidence.cmp(&a.confidence));

    // A season marker in the played name is the only thing that separates a
    // sequel entry from its base season here. The show title on its own always
    // favours season 1 -- "Kusuriya no Hitorigoto" is an exact (100) hit on the
    // season-1 entry and only an 80 containment hit on "... 2nd Season" -- so
    // without this a season-2 episode binds the session to season 1, and Up Next
    // then offers S01E06 after S02E05.
    if let Some(season) = parsed.season_number {
        rank_by_season(&mut candidates, season, parsed.episode_number, storage).await?;
    }

    Ok(RecognitionResult {
        known_file: false,
        parsed: Some(parsed),
        candidates,
        known_episode: None,
    })
}

/// Only an exact or containment title hit (100 / 80, see `score_title_match`) may
/// be re-ordered on season evidence, whether a mapped file or its *title*. A weak
/// overlap match that happens to be some other show's "2nd Season" (or has its
/// own S02E05 on disk) is not evidence, and floating it to the top would drop the
/// real match below the auto-confirm threshold.
const TITLE_SEASON_MIN_CONFIDENCE: u8 = 80;

/// Re-order title candidates against the season being played. Evidence, strongest
/// first: a file the user has already mapped for this same episode (its own name
/// carries the season), then a season named in the candidate's own title.
///
/// Candidates are only re-ordered -- never dropped, never re-scored -- so with no
/// season evidence at all the order is exactly what confidence alone produced.
async fn rank_by_season(
    candidates: &mut [MatchCandidate],
    season: i32,
    episode: i32,
    storage: &Storage,
) -> anyhow::Result<()> {
    if candidates.len() < 2 {
        return Ok(());
    }

    let ids: Vec<i64> = candidates.iter().map(|c| c.anime_id).collect();
    let mut mapped_here: std::collections::HashSet<i64> = std::collections::HashSet::new();
    let mut mapped_elsewhere: std::collections::HashSet<i64> = std::collections::HashSet::new();
    for (anime_id, path) in storage.file_index_for_episode(&ids, episode).await? {
        match season_in_filename(strip_path(&path)) {
            Some(s) if s == season => {
                mapped_here.insert(anime_id);
            }
            Some(_) => {
                mapped_elsewhere.insert(anime_id);
            }
            None => {}
        }
    }

    let rank = |c: &MatchCandidate| -> i32 {
        if c.confidence < TITLE_SEASON_MIN_CONFIDENCE {
            0
        } else if mapped_here.contains(&c.anime_id) {
            2
        } else if mapped_elsewhere.contains(&c.anime_id) {
            -2
        } else {
            match season_in_title(&c.title) {
                Some(s) if s == season => 1,
                Some(_) => -1,
                // No season in the title: the base season, or a sequel named
                // without a number. Neither confirms nor contradicts.
                None => 0,
            }
        }
    };

    // Stable, so candidates on equal evidence keep their confidence order.
    candidates.sort_by_key(|c| std::cmp::Reverse(rank(c)));
    Ok(())
}

pub async fn confirm_identification(
    state: &EngineState,
    file_path: &str,
    anime_id: i64,
    episode: i32,
) -> anyhow::Result<()> {
    let now = crate::commands::unix_now_inner()?;
    let episode = if episode > 0 {
        episode
    } else {
        crate::engine::session::only_episode(state, anime_id).await?.ok_or_else(|| {
            anyhow::anyhow!("The file name has no episode number. Use \"Choose show and episode\" to enter it.")
        })?
    };

    // mpv and VLC expose only a window title, which the scanner reports as the
    // file path and the Now Playing Confirm button passes straight through here.
    // Indexing it would key a mapping to a string that is not a file: no path
    // lookup can ever hit it, and Up Next would offer it as an episode to play.
    // The automatic path guards the same way before writing (see session.rs).
    if looks_like_path(file_path) {
        state
            .storage
            .upsert_file_index(
                file_path,
                Some(anime_id),
                episode,
                100,
                MappingSource::Manual,
                now,
            )
            .await?;
    }

    state.events.publish(EngineEvent::AnimeIdentified(
        crate::engine::events::AnimeIdentified {
            anime_id,
            episode,
            confidence: 100,
            evidence: format!("user confirmed: {file_path}"),
        },
    ));

    // Confirming means "this is what I am watching": record it the way a
    // confident automatic match would. Without this a window-title confirm
    // (which writes no mapping) recorded nothing and the same low-confidence
    // candidates came straight back on the next tick.
    let path = looks_like_path(file_path).then_some(file_path);
    crate::engine::session::record_progress(state, anime_id, episode, None, path, "confirmed").await?;
    crate::engine::now_tracking::recorded_from(state, file_path);

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_video_filename_slices_on_char_boundaries_of_the_original() {
        // "İ" lowercases to two chars (3 bytes vs 2), so offsets found in the
        // lowercased string do not line up with the original.
        assert_eq!(
            extract_video_filename("İİ Show - 01.mkv - mpv").as_deref(),
            Some("İİ Show - 01.mkv")
        );
        assert_eq!(
            extract_video_filename("Show - 02.MKV - VLC media player").as_deref(),
            Some("Show - 02.MKV")
        );
        assert_eq!(extract_video_filename("no video here"), None);
    }

    #[test]
    fn extract_video_filename_does_not_panic_on_multibyte_case_changes() {
        // Kelvin sign lowercases from 3 bytes to 1: a lowercased offset can land
        // mid-character in the original and panic when slicing.
        let _ = extract_video_filename("\u{212A}\u{212A}\u{212A}\u{212A} x.mp4 \u{212A}");
        assert_eq!(
            extract_video_filename("\u{212A}ino - 03.mp4 - mpv").as_deref(),
            Some("\u{212A}ino - 03.mp4")
        );
    }
}

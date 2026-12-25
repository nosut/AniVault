use crate::engine::parser::parse_filename;
use crate::engine::storage::{FileIndexRow, MappingSource, SeriesPart, Storage};
use std::collections::{HashMap, HashSet};
use std::path::Path;

const LIBRARY_FOLDERS_KEY: &str = "library.folders";

/// Supported video file extensions
const VIDEO_EXTENSIONS: &[&str] = &["mkv", "mp4", "avi", "mov", "wmv", "flv", "webm", "m4v"];

/// Get configured library folders from settings
pub async fn get_library_folders(storage: &Storage) -> anyhow::Result<Vec<String>> {
    let raw = storage.get_setting(LIBRARY_FOLDERS_KEY).await?;
    match raw {
        // A damaged value is an error, not "no folders": an empty list makes
        // every scan a no-op and lifts the guard that keeps library roots
        // from being deleted as empty folders.
        Some(json) => serde_json::from_str(&json)
            .map_err(|e| anyhow::anyhow!("The saved library folder list is damaged: {e}")),
        None => Ok(vec![]),
    }
}

/// Save library folders to settings
pub async fn set_library_folders(storage: &Storage, folders: Vec<String>) -> anyhow::Result<()> {
    let json = serde_json::to_string(&folders)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    storage.set_setting(LIBRARY_FOLDERS_KEY, &json, now).await?;
    Ok(())
}

/// Minimum title-match score required to auto-attach a file to an anime.
/// Below this, the file is left unmatched (confidence 0) so it resurfaces for
/// manual mapping instead of asserting a bad guess.
const MATCH_THRESHOLD: u8 = 40;

/// Confidence recorded when a file inherits its anime from unanimous mapped
/// siblings in the same folder — below manual (100) so manual wins on display,
/// well above the title threshold so the scanner treats it as a real match.
const INHERITED_CONFIDENCE: i32 = 85;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMatch {
    pub anime_id: Option<i64>,
    pub confidence: i32,
    pub episode: Option<i32>,
    pub mapping_source: MappingSource,
}

/// Filename-derived episode/title plus the directory-name queries built from a
/// file's parent and grandparent folders. Shared by real-time matching and
/// conflict detection so both rank candidates identically.
struct FileQueries {
    episode: Option<i32>,
    /// Season from an `S02E05` marker, when the name has one.
    season: Option<i32>,
    filename_title: Option<String>,
    all: Vec<String>,
}

/// Returns true when `name` (after lowercasing) is a pure season-marker
/// folder name like "season 2" or "s01". These contribute no title signal
/// and cause false matches when used as search queries against anime titles.
fn is_season_marker(name: &str) -> bool {
    season_marker(name).is_some()
}

/// The season a pure season-marker folder name stands for.
pub(crate) fn season_marker(name: &str) -> Option<i32> {
    let lower = name.to_lowercase();
    // "season N" where N is one or more ASCII digits (e.g. "season 2", "season 12"),
    // or "sN" / "sNN" exactly (e.g. "s1", "s02", "S12").
    let digits = match lower.strip_prefix("season ") {
        Some(rest) => rest,
        None => lower.strip_prefix('s').filter(|d| d.len() <= 2)?,
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

fn file_queries(file_path: &Path) -> FileQueries {
    let file_path_str = file_path.to_string_lossy().to_string();
    let file_name = file_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&file_path_str);
    let parsed = parse_filename(file_name, None);
    let episode = parsed.as_ref().and_then(|p| {
        if p.episode_number > 0 {
            Some(p.episode_number)
        } else {
            None
        }
    });
    let season = parsed.as_ref().and_then(|p| p.season_number);
    let filename_title = parsed
        .as_ref()
        .map(|p| p.cleaned_title.trim().to_string())
        .filter(|t| !t.is_empty());

    let parent = file_path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str());
    let grandparent = file_path
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str());

    let mut all: Vec<String> = Vec::new();
    if let Some(title) = &filename_title {
        all.push(title.clone());
    }
    for dir_name in [grandparent, parent].into_iter().flatten() {
        let cleaned = dir_name
            .replace(['[', ']', '(', ')', '_'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !cleaned.is_empty() && !is_season_marker(&cleaned) {
            all.push(cleaned);
        }
    }

    FileQueries {
        episode,
        season,
        filename_title,
        all,
    }
}

/// Best title-match score of `queries` against `titles_json`.
fn score_queries(queries: &[String], titles_json: &str) -> u8 {
    queries
        .iter()
        .map(|q| crate::engine::matcher::score_titles_json(q, titles_json))
        .max()
        .unwrap_or(0)
}

/// Match a single file against the local library, scoring every candidate and
/// returning the best above [`MATCH_THRESHOLD`]. Shared by the library scanner
/// and the Re-match command so both rank identically and store real confidence
/// (never a hardcoded value or an unscored first-candidate pick).
pub async fn match_file(storage: &Storage, file_path: &Path) -> anyhow::Result<FileMatch> {
    let file_path_str = file_path.to_string_lossy().to_string();

    let fq = file_queries(file_path);
    let episode = fq.episode;
    let queries = fq.all;

    let folder_anime = if let (Some(_), Some(dir)) = (
        episode,
        file_path
            .parent()
            .and_then(|p| p.to_str())
            .filter(|d| !d.is_empty()),
    ) {
        let prefix = dir_prefix(dir);
        let mut rows = storage.mapped_files_under(&prefix).await?;
        rows.retain(|(p, _)| p != &file_path_str);
        match unanimous_dir_anime(&rows, &prefix) {
            Some(id) => Some(id),
            None => split_dir_anime(storage, &rows, &prefix).await?,
        }
    } else {
        None
    };

    // Gather candidates across all queries and rank them by real title-match score
    // (shared with the live recognizer) rather than blindly taking the first DB row.
    let mut best_id: Option<i64> = None;
    let mut best_score: u8 = 0;
    for query in &queries {
        let candidates = storage.search_anime_by_title(query, 10).await?;
        for c in &candidates {
            let score = crate::engine::matcher::score_titles_json(query, &c.titles_json);
            if score > best_score {
                best_score = score;
                best_id = Some(c.id);
            }
        }
    }

    // If all searches fail, try word-wildcard matching (handles punctuation differences)
    if best_id.is_none() {
        for query in &queries {
            let cleaned: String = query
                .chars()
                .filter(|c| c.is_alphanumeric() || c.is_whitespace())
                .collect();
            let words: Vec<&str> = cleaned
                .split_whitespace()
                .filter(|w| w.len() >= 3)
                .collect();
            if words.len() < 2 {
                continue;
            }
            if let Ok(candidates) = storage.search_anime_by_words(&words, 3).await {
                for c in &candidates {
                    let score = crate::engine::matcher::score_titles_json(query, &c.titles_json);
                    if score > best_score {
                        best_score = score;
                        best_id = Some(c.id);
                    }
                }
            }
        }
    }

    // Prefer direct-folder consensus when title search is weak, or when the
    // folder anime is also a plausible title match. This prevents sequel-season
    // folders from splitting to the base series while preserving exact matches
    // for unrelated files that happen to live in the same folder.
    let folder_score = match folder_anime {
        Some(id) => match storage.fetch_anime(id).await? {
            Some(anime) => queries
                .iter()
                .map(|q| crate::engine::matcher::score_titles_json(q, &anime.titles_json))
                .max()
                .unwrap_or(0),
            None => 0,
        },
        None => 0,
    };

    let (mut anime_id, confidence, mapping_source) = if let Some(id) =
        folder_anime.filter(|_| best_score < MATCH_THRESHOLD || folder_score >= MATCH_THRESHOLD)
    {
        (Some(id), INHERITED_CONFIDENCE, MappingSource::Inherited)
    } else if best_score >= MATCH_THRESHOLD {
        (best_id, best_score as i32, MappingSource::Automatic)
    } else {
        (None, 0, MappingSource::Automatic)
    };

    // Past the end of the matched entry: the episode belongs to the cour or
    // season that carries it on, numbered from there.
    let mut episode = episode;
    if let (Some(id), Some(ep)) = (anime_id, episode) {
        if let Some((next_id, next_ep)) = place_overflow(storage, id, ep).await? {
            anime_id = Some(next_id);
            episode = Some(next_ep);
        }
    }

    tracing::debug!(
        file = %file_path_str,
        episode = episode.unwrap_or(0),
        queries = ?queries,
        matched_anime_id = ?anime_id,
        score = best_score,
        "file match"
    );

    Ok(FileMatch {
        anime_id,
        confidence,
        episode,
        mapping_source,
    })
}

/// Formats that never carry on a TV run's episode numbering.
const NOT_A_CONTINUATION: &[&str] = &["MOVIE", "SPECIAL", "OVA", "MUSIC"];

/// When an entry started, as a sortable season count. `None` without both a
/// season and a year.
fn start_key(part: &SeriesPart) -> Option<i32> {
    let index = match part.season.as_deref()? {
        "WINTER" => 0,
        "SPRING" => 1,
        "SUMMER" => 2,
        "FALL" => 3,
        _ => return None,
    };
    Some(part.season_year? * 4 + index)
}

/// An entry's main titles (English, derived English, romaji).
fn main_titles(titles_json: &str) -> Vec<String> {
    let titles: serde_json::Value = serde_json::from_str(titles_json).unwrap_or_default();
    ["english", "english_derived", "romaji"]
        .iter()
        .filter_map(|k| titles[*k].as_str())
        .filter(|t| !t.trim().is_empty())
        .map(str::to_string)
        .collect()
}

/// The series name behind each main title: normalized, with season and cour
/// markers stripped, so "… 2nd Cour" and "… Part 2" give the first cour's name.
fn series_keys(titles_json: &str) -> HashSet<String> {
    main_titles(titles_json)
        .iter()
        .map(|t| {
            crate::engine::sonarr::coverage::strip_season_markers(
                &crate::engine::matcher::normalize_title(t),
            )
        })
        .filter(|k| !k.is_empty())
        .collect()
}

/// The entry that carries on `base`'s run: the earliest later TV or ONA
/// entry with the same series name once season markers are stripped. Only
/// the next one: further hops would compound a missing entry or a wrong
/// episode count.
pub async fn next_part(storage: &Storage, base: &SeriesPart) -> anyhow::Result<Option<SeriesPart>> {
    let Some(base_start) = start_key(base) else {
        return Ok(None);
    };
    let keys = series_keys(&base.titles_json);
    let mut seen = HashSet::new();
    let mut best: Option<(i32, SeriesPart)> = None;
    for title in main_titles(&base.titles_json) {
        for row in storage.search_anime_by_title(&title, 50).await? {
            if row.id == base.id || !seen.insert(row.id) {
                continue;
            }
            if series_keys(&row.titles_json).is_disjoint(&keys) {
                continue;
            }
            let Some(part) = storage.fetch_series_part(row.id).await? else {
                continue;
            };
            if part
                .format
                .as_deref()
                .is_some_and(|f| NOT_A_CONTINUATION.contains(&f))
                || part.status.as_deref() == Some("NOT_YET_RELEASED")
            {
                continue;
            }
            let Some(start) = start_key(&part).filter(|s| *s > base_start) else {
                continue;
            };
            if best.as_ref().is_none_or(|(b, _)| start < *b) {
                best = Some((start, part));
            }
        }
    }
    Ok(best.map(|(_, part)| part))
}

/// The entry `target` carries on from, if any: the inverse of [`next_part`].
pub async fn previous_part(
    storage: &Storage,
    target: &SeriesPart,
) -> anyhow::Result<Option<SeriesPart>> {
    let Some(target_start) = start_key(target) else {
        return Ok(None);
    };
    let mut seen = HashSet::new();
    for key in series_keys(&target.titles_json) {
        for row in storage.search_anime_by_title(&key, 50).await? {
            if row.id == target.id || !seen.insert(row.id) {
                continue;
            }
            if !series_keys(&row.titles_json).contains(&key) {
                continue;
            }
            let Some(part) = storage.fetch_series_part(row.id).await? else {
                continue;
            };
            if !start_key(&part).is_some_and(|s| s < target_start) {
                continue;
            }
            if next_part(storage, &part).await?.is_some_and(|n| n.id == target.id) {
                return Ok(Some(part));
            }
        }
    }
    Ok(None)
}

/// Where episode `episode` of `anime_id` belongs when it runs past the
/// entry's episode count: the next part, numbered from 1. Sonarr often keeps
/// a 2nd cour as episodes 14+ of season 1, where AniList lists the cour as
/// its own entry. `None` when the episode is within the entry, the count is
/// unknown, or the next part can't hold it.
pub async fn place_overflow(
    storage: &Storage,
    anime_id: i64,
    episode: i32,
) -> anyhow::Result<Option<(i64, i32)>> {
    let Some(base) = storage.fetch_series_part(anime_id).await? else {
        return Ok(None);
    };
    let Some(count) = base.episode_count.filter(|c| *c > 0) else {
        return Ok(None);
    };
    if episode <= count {
        return Ok(None);
    }
    let Some(next) = next_part(storage, &base).await? else {
        return Ok(None);
    };
    let remaining = episode - count;
    let fits = match next.episode_count.filter(|c| *c > 0) {
        Some(next_count) => remaining <= next_count,
        // Still airing, with no count yet.
        None => true,
    };
    Ok(fits.then_some((next.id, remaining)))
}

/// A folder split between an entry and the part that carries it on (episodes
/// 1-13 on the first cour, 14+ on the second) still holds one show, the
/// first: its files inherit it and [`place_overflow`] sends the later ones on.
async fn split_dir_anime(
    storage: &Storage,
    rows: &[(String, i64)],
    prefix: &str,
) -> anyhow::Result<Option<i64>> {
    let mut ids: Vec<i64> = Vec::new();
    for (path, anime_id) in rows {
        let Some(rest) = path.strip_prefix(prefix) else {
            continue;
        };
        if rest.contains(['\\', '/']) || ids.contains(anime_id) {
            continue;
        }
        ids.push(*anime_id);
        if ids.len() > 2 {
            return Ok(None);
        }
    }
    let [a, b] = ids[..] else {
        return Ok(None);
    };
    for (first, second) in [(a, b), (b, a)] {
        if let Some(part) = storage.fetch_series_part(first).await? {
            if next_part(storage, &part).await?.is_some_and(|n| n.id == second) {
                return Ok(Some(first));
            }
        }
    }
    Ok(None)
}

/// Distinct parent directories of a set of file paths, in first-seen order.
pub fn parent_dirs(paths: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    for p in paths {
        if let Some(d) = Path::new(p).parent().and_then(|d| d.to_str()) {
            if !d.is_empty() && !dirs.iter().any(|x| x == d) {
                dirs.push(d.to_string());
            }
        }
    }
    dirs
}

/// Re-run matching for the unmatched, non-ignored files under the given
/// directories. Called after a manual mapping so siblings of the newly mapped
/// file inherit it immediately (see `unanimous_dir_anime`) instead of waiting
/// for the next scan. Only rows that gain a match are written; returns how many.
pub async fn rematch_unmatched_in_dirs(
    storage: &Storage,
    dirs: &[String],
) -> anyhow::Result<usize> {
    let now = unix_now();
    let mut updated = 0usize;
    for dir in dirs {
        let prefix = dir_prefix(dir);
        for path in storage.unmatched_files_under(&prefix).await? {
            // Sweep only direct siblings — inheritance is per-directory, and a
            // recursive sweep from a library root could stall the save command.
            match path.strip_prefix(&prefix) {
                Some(rest) if !rest.contains(['\\', '/']) => {}
                _ => continue,
            }
            let matched = match_file(storage, Path::new(&path)).await?;
            if matched.anime_id.is_some() {
                storage
                    .upsert_file_index(
                        &path,
                        matched.anime_id,
                        matched.episode.unwrap_or(0),
                        matched.confidence,
                        matched.mapping_source,
                        now,
                    )
                    .await?;
                updated += 1;
            }
        }
    }
    Ok(updated)
}

/// Current Unix time in seconds.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

/// Scan configured library folders for video files.
/// Parses filenames via parser, stores matches in file_index, and prunes rows
/// whose file has been deleted from disk. Returns a per-scan report.
pub async fn scan_library_folders(storage: &Storage) -> anyhow::Result<LibraryScanReport> {
    let folders = get_library_folders(storage).await?;
    scan_dirs(storage, &folders, true).await
}

/// Scan a specific set of directories: index new/changed files and prune
/// deleted ones under each. Used by the filesystem watcher for targeted scans;
/// a directory that no longer exists is silently skipped (never pruned under).
pub async fn scan_specific_dirs(
    storage: &Storage,
    dirs: &[String],
) -> anyhow::Result<LibraryScanReport> {
    scan_dirs(storage, dirs, false).await
}

/// Rescan only the folders that contain a single anime's indexed files — the
/// fast path behind the detail-page "Rescan" button. Picks up episodes added to
/// the show's folders and prunes ones deleted from disk, without walking the
/// whole library. Falls back to a full library scan when the anime has no
/// indexed files yet (so there's no folder to derive).
pub async fn rescan_anime_dirs(
    storage: &Storage,
    anime_id: i64,
) -> anyhow::Result<LibraryScanReport> {
    let rows = storage.file_index_by_anime(anime_id).await?;

    // This anime's *real-path* files (ignore any legacy window-title
    // pseudo-paths that have no directory component).
    let files: Vec<String> = rows
        .iter()
        .filter(|r| crate::engine::matcher::looks_like_path(&r.file_path))
        .map(|r| r.file_path.clone())
        .collect();

    if files.is_empty() {
        return scan_library_folders(storage).await;
    }

    let lib_folders = get_library_folders(storage).await?;
    let now = unix_now();
    let mut report = LibraryScanReport::default();

    // 1. Index new episodes from any of the show's parent folders that still
    //    exist. A deleted folder simply has nothing to add.
    let mut seen_dirs: Vec<String> = Vec::new();
    for f in &files {
        if let Some(parent) = Path::new(f).parent().and_then(|p| p.to_str()) {
            let d = parent.to_string();
            if !d.is_empty() && !seen_dirs.contains(&d) {
                seen_dirs.push(d);
            }
        }
    }
    for dir in &seen_dirs {
        let path = Path::new(dir);
        if path.exists() {
            index_new_files_in_dir(storage, path, now, &mut report).await?;
        }
    }

    // 2. Prune the show's files that are gone from disk. Unlike step 1 this does
    //    NOT require the immediate parent folder to exist — deleting the whole
    //    `Season 1` folder must still clear its episodes. The guard against an
    //    offline drive wiping the index is applied at the *library-root* level:
    //    a file is only pruned when the library folder containing it (or its
    //    drive) is currently reachable.
    let missing: Vec<String> = files
        .into_iter()
        .filter(|p| confirmed_missing(p) && library_root_online(p, &lib_folders))
        .collect();
    if !missing.is_empty() {
        report.removed += missing.len() as i64;
        storage.delete_file_indexes(&missing).await?;
    }

    report.mapping_conflicts = detect_mapping_conflicts(storage, anime_id, &seen_dirs).await?;

    tracing::info!(
        anime_id,
        found = report.found,
        indexed = report.indexed,
        removed = report.removed,
        conflicts = report.mapping_conflicts.len(),
        "anime rescan complete"
    );

    Ok(report)
}

/// Distinct, currently-existing parent directories of an anime's real-path
/// mapped files. Shared by targeted rescan (to scope conflict detection) and
/// confirmed repair (to recompute candidates server-side before writing).
pub async fn anime_file_dirs(storage: &Storage, anime_id: i64) -> anyhow::Result<Vec<String>> {
    let rows = storage.file_index_by_anime(anime_id).await?;
    let mut dirs: Vec<String> = Vec::new();
    for row in rows
        .iter()
        .filter(|r| crate::engine::matcher::looks_like_path(&r.file_path))
    {
        if let Some(parent) = Path::new(&row.file_path)
            .parent()
            .and_then(|p| p.to_str())
        {
            let d = parent.to_string();
            if !d.is_empty() && !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }
    Ok(dirs)
}

/// A file mapped to a different anime than the one being rescanned, but which
/// plausibly belongs to it — reported for user confirmation, never mutated by
/// detection itself.
#[derive(Debug, Clone, serde::Serialize)]
pub struct FileMappingConflict {
    pub file_path: String,
    pub episode: Option<i32>,
    pub current_anime_id: i64,
    pub current_anime_title: String,
    pub mapping_source: MappingSource,
    pub target_confidence: i32,
    pub repairable: bool,
}

fn anime_display_title(titles_json: &str, id: i64) -> String {
    let titles: serde_json::Value = serde_json::from_str(titles_json).unwrap_or_default();
    titles["english"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| titles["english_derived"].as_str().filter(|s| !s.is_empty()))
        .or_else(|| titles["romaji"].as_str().filter(|s| !s.is_empty()))
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("#{id}"))
}

/// Read-only scan of the direct children of `dirs` for files mapped to a
/// *different* anime than `anime_id` whose filename (or, absent a usable
/// filename title, parent/grandparent directory names) plausibly belongs to
/// `anime_id` at the normal match threshold. Nested files are never
/// candidates merely because a parent directory was scanned. Never mutates
/// the index — callers decide whether and how to act on the result.
pub async fn detect_mapping_conflicts(
    storage: &Storage,
    anime_id: i64,
    dirs: &[String],
) -> anyhow::Result<Vec<FileMappingConflict>> {
    let Some(target) = storage.fetch_series_part(anime_id).await? else {
        return Ok(Vec::new());
    };
    // A later cour Sonarr keeps in its first cour's season shares that
    // cour's folder and title, so the first cour's own files look like
    // conflicts unless set apart by episode.
    let previous = previous_part(storage, &target).await?;

    let mut conflicts = Vec::new();
    let mut seen_paths = std::collections::HashSet::new();

    for dir in dirs {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() || !is_video_file(&path) {
                continue;
            }
            let path_str = path.to_string_lossy().to_string();
            if !seen_paths.insert(path_str.clone()) {
                continue;
            }

            let Some(row) = storage.get_file_index(&path_str).await? else {
                continue;
            };
            let Some(current_anime_id) = row.anime_id else {
                continue;
            };
            if row.ignored || current_anime_id == anime_id {
                continue;
            }

            let fq = file_queries(&path);
            let target_score = match &fq.filename_title {
                Some(title) => crate::engine::matcher::score_titles_json(title, &target.titles_json),
                None => score_queries(&fq.all, &target.titles_json),
            };
            if target_score < MATCH_THRESHOLD {
                continue;
            }

            // Past the target's end, on the part that carries it on.
            if let Some(ep) = fq.episode {
                if place_overflow(storage, anime_id, ep).await?.is_some() {
                    continue;
                }
            }
            // Numbered as one season with the part before the target: within
            // that part it belongs there, past it it's the target's, renumbered.
            let mut episode = fq.episode;
            if let (Some(prev), Some(ep)) = (&previous, fq.episode) {
                if fq.season.is_none_or(|s| s <= 1) {
                    match prev.episode_count.filter(|c| *c > 0) {
                        Some(count) if ep > count => episode = Some(ep - count),
                        _ if current_anime_id == prev.id => continue,
                        _ => {}
                    }
                }
            }

            let current_anime_title = match storage.fetch_anime(current_anime_id).await? {                Some(current) => anime_display_title(&current.titles_json, current_anime_id),
                None => format!("#{current_anime_id}"),
            };

            conflicts.push(FileMappingConflict {
                file_path: path_str,
                episode,
                current_anime_id,
                current_anime_title,
                mapping_source: row.mapping_source,
                target_confidence: target_score as i32,
                repairable: row.mapping_source.is_repairable(),
            });
        }
    }

    conflicts.sort_by(|a, b| a.episode.cmp(&b.episode).then_with(|| a.file_path.cmp(&b.file_path)));
    Ok(conflicts)
}

/// True only when Windows reports the file as not found. `Path::exists` is
/// false for *any* error, so a permission problem or a share that is briefly
/// unreachable would read as "deleted" and prune the row, manual mappings
/// included.
///
/// Windows also says "not found" for everything behind a folder link whose
/// drive or share is offline, so the nearest folder still there must be
/// reachable too.
pub(crate) fn confirmed_missing(path: &str) -> bool {
    let not_found = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    if !matches!(std::fs::metadata(path), Err(e) if not_found(&e)) {
        return false;
    }
    for dir in Path::new(path).ancestors().skip(1) {
        // `symlink_metadata` sees the link itself, `readable_dir` its target.
        match std::fs::symlink_metadata(dir) {
            Ok(_) => return readable_dir(dir),
            Err(e) if not_found(&e) => {}
            Err(_) => return false,
        }
    }
    false
}

/// A folder that can be listed right now. Stronger than `exists`, which is
/// true for a folder whose contents can't be read.
fn readable_dir(path: &Path) -> bool {
    std::fs::read_dir(path).is_ok()
}

/// Is the library storage holding `file_path` currently reachable? Prevents
/// pruning when a whole drive/library folder is offline (every file under it
/// would look "missing"). A file is prunable when the configured library folder
/// containing it exists; for files outside any library folder, when the path's
/// drive root is present.
fn library_root_online(file_path: &str, lib_folders: &[String]) -> bool {
    let mut under_a_library_folder = false;
    for folder in lib_folders {
        if file_path.starts_with(&dir_prefix(folder)) {
            under_a_library_folder = true;
            if readable_dir(Path::new(folder)) {
                return true;
            }
        }
    }
    if under_a_library_folder {
        // Under a known library folder, but that folder is offline → don't prune.
        return false;
    }
    // Outside any configured library folder (e.g. a manually-mapped path): fall
    // back to the filesystem/drive root.
    let path = Path::new(file_path);
    match path.components().next() {
        Some(std::path::Component::Prefix(prefix)) => {
            // Windows drive such as "Y:" → check that "Y:\" is mounted.
            let mut root = prefix.as_os_str().to_os_string();
            root.push(std::path::MAIN_SEPARATOR.to_string());
            readable_dir(Path::new(&root))
        }
        _ => path.ancestors().last().map(readable_dir).unwrap_or(false),
    }
}

/// Index the video files directly discoverable under `dir` (recursively) that
/// aren't already indexed with a confident match, accumulating into `report`.
/// Returns the lowercased paths of the files that are there.
async fn index_new_files_in_dir(
    storage: &Storage,
    dir: &Path,
    now: i64,
    report: &mut LibraryScanReport,
) -> anyhow::Result<std::collections::HashSet<String>> {
    // Off the async threads: on a network drive this takes seconds.
    let walk = dir.to_path_buf();
    let (video_files, mut unreadable) = tokio::task::spawn_blocking(move || {
        let (mut files, mut errors) = (Vec::new(), Vec::new());
        find_video_files(&walk, &mut files, &mut errors);
        (files, errors)
    })
    .await?;
    report.errors.append(&mut unreadable);

    // Load the rows under this directory once, keyed case-insensitively like
    // `get_file_index`, instead of one query per file on every hourly scan.
    let mut known: HashMap<String, Vec<FileIndexRow>> = HashMap::new();
    for row in storage
        .file_index_rows_under(&dir.to_string_lossy())
        .await?
    {
        known.entry(row.file_path.to_lowercase()).or_default().push(row);
    }
    // Episode counts of the entries rows here are mapped to, looked up once.
    let mut counts: HashMap<i64, Option<i32>> = HashMap::new();

    for file_path in &video_files {
        let file_path_str = file_path.to_string_lossy().to_string();
        report.found += 1;

        // Skip if already indexed with a valid match; re-evaluate if unmatched
        // (confidence 0). Ignored files are tombstoned — never re-index them.
        let existing = match known.get(&file_path_str.to_lowercase()) {
            // Exact spelling preferred, as in `get_file_index`.
            Some(rows) => rows
                .iter()
                .find(|r| r.file_path == file_path_str)
                .or_else(|| rows.first())
                .cloned(),
            // LIKE only folds ASCII case, so a prefix differing in non-ASCII
            // case lands here: fall back to the exact lookup.
            None => storage.get_file_index(&file_path_str).await?,
        };
        if let Some(ref ex) = existing {
            // The lookup is case-insensitive: a hit under a different spelling
            // is the same file after a case-only rename. Follow the on-disk
            // casing so the row (and its mapping) survives the rename.
            if ex.file_path != file_path_str {
                storage
                    .update_file_index_path(&ex.file_path, &file_path_str)
                    .await?;
            }
            let overflows = !ex.ignored
                && ex.confidence > 0
                && ex.mapping_source.is_repairable()
                && match (ex.anime_id, ex.episode) {
                    (Some(id), Some(ep)) => {
                        let count = match counts.get(&id) {
                            Some(c) => *c,
                            None => {
                                let c = storage.fetch_anime(id).await?.and_then(|a| a.episode_count);
                                counts.insert(id, c);
                                c
                            }
                        };
                        count.is_some_and(|c| c > 0 && ep > c)
                    }
                    _ => false,
                };
            if (ex.is_hands_off() || ex.confidence > 0) && !overflows {
                report.skipped += 1;
                continue;
            }
        }

        let matched = match_file(storage, file_path).await?;

        // An episode past its entry's end that still has nowhere better to
        // go stays as it was.
        if let Some(ref ex) = existing {
            if ex.confidence > 0 && (matched.anime_id, matched.episode) == (ex.anime_id, ex.episode) {
                report.skipped += 1;
                continue;
            }
        }

        // An already-indexed unmatched file that stays unmatched isn't a change —
        // don't rewrite it, so `indexed` reports only real changes and periodic
        // auto-scans stay silent when nothing happened.
        if existing.is_some() && matched.anime_id.is_none() {
            report.skipped += 1;
            continue;
        }

        storage
            .upsert_file_index(
                &file_path_str,
                matched.anime_id,
                matched.episode.unwrap_or(0),
                matched.confidence,
                matched.mapping_source,
                now,
            )
            .await?;
        report.indexed += 1;
        if matched.anime_id.is_some() && existing.is_none_or(|e| e.anime_id.is_none()) {
            report.new_files.push(file_path_str);
        }
    }
    Ok(video_files.iter().map(|f| f.to_string_lossy().to_lowercase()).collect())
}

/// Scan a set of directories: index new/unmatched video files and prune index
/// rows whose file has been deleted from disk.
///
/// A directory that doesn't currently exist (e.g. an offline network drive) is
/// skipped entirely — never scanned and never pruned under — so an unavailable
/// folder can't wipe the index. `report_missing_dirs` records a nonexistent
/// directory as an error (full library scan) versus silently skipping it
/// (targeted rescan, where the show's folder may legitimately be gone).
async fn scan_dirs(
    storage: &Storage,
    dirs: &[String],
    report_missing_dirs: bool,
) -> anyhow::Result<LibraryScanReport> {
    let mut report = LibraryScanReport::default();
    let now = unix_now();

    for dir in dirs {
        let path = Path::new(dir);
        if !path.exists() {
            if report_missing_dirs {
                report.errors.push(format!("Folder not found: {}", dir));
            }
            // Offline/missing directory: do not prune anything under it.
            continue;
        }

        let present = index_new_files_in_dir(storage, path, now, &mut report).await?;

        // Prune rows under this (accessible) directory whose file is gone from
        // disk. The walk not finding a file only makes it worth checking: it
        // may sit in a folder that couldn't be read.
        let prefix = dir_prefix(dir);
        let indexed_paths = storage.file_paths_under(&prefix).await?;
        let missing: Vec<String> = tokio::task::spawn_blocking(move || {
            indexed_paths
                .into_iter()
                .filter(|p| !present.contains(&p.to_lowercase()) && confirmed_missing(p))
                .collect()
        })
        .await?;
        // Re-check the folder right before deleting: the scan can take long
        // enough for a network share to drop out part way through.
        if !missing.is_empty() && readable_dir(path) {
            report.removed += missing.len() as i64;
            storage.delete_file_indexes(&missing).await?;
        }
    }

    tracing::info!(
        found = report.found,
        indexed = report.indexed,
        skipped = report.skipped,
        removed = report.removed,
        errors = report.errors.len(),
        "library scan complete"
    );

    Ok(report)
}

/// A directory path with a trailing separator, for prefix-matching the files
/// indexed beneath it. The separator guards against a folder `Anime` matching a
/// sibling `Anime2` when prefix-matching stored paths.
fn dir_prefix(dir: &str) -> String {
    let trimmed = dir.trim_end_matches(['\\', '/']);
    format!("{trimmed}{}", std::path::MAIN_SEPARATOR)
}

/// If every mapped file directly inside the directory `prefix` (which must end
/// with a path separator) agrees on one anime, return it. Rows in
/// subdirectories are ignored; disagreement or no direct siblings → None.
pub fn unanimous_dir_anime(rows: &[(String, i64)], prefix: &str) -> Option<i64> {
    let mut found: Option<i64> = None;
    for (path, anime_id) in rows {
        let Some(rest) = path.strip_prefix(prefix) else {
            continue;
        };
        if rest.contains(['\\', '/']) {
            continue; // lives in a subdirectory, not a direct sibling
        }
        match found {
            None => found = Some(*anime_id),
            Some(a) if a == *anime_id => {}
            Some(_) => return None,
        }
    }
    found
}

/// Get all episode files for a specific anime, ordered by episode number.
pub async fn get_episode_files(
    storage: &Storage,
    anime_id: i64,
) -> anyhow::Result<Vec<crate::engine::storage::FileIndexRow>> {
    storage.file_index_by_anime(anime_id).await
}

/// Does this path have a recognized video-file extension?
pub fn is_video_file(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    VIDEO_EXTENSIONS.contains(&ext.as_str())
}

const MAX_SCAN_DEPTH: u32 = 64;

/// Recursively find video files under a directory.
/// Collects errors for unreadable directories instead of silently skipping.
/// Guards against directory-junction/symlink cycles (each directory's
/// canonicalized path is visited at most once) and against runaway depth.
pub fn find_video_files(dir: &Path, files: &mut Vec<std::path::PathBuf>, errors: &mut Vec<String>) {
    let mut visited = std::collections::HashSet::new();
    find_video_files_inner(dir, files, errors, &mut visited, 0);
}

fn find_video_files_inner(
    dir: &Path,
    files: &mut Vec<std::path::PathBuf>,
    errors: &mut Vec<String>,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
    depth: u32,
) {
    if depth > MAX_SCAN_DEPTH {
        errors.push(format!(
            "Max scan depth ({MAX_SCAN_DEPTH}) exceeded at {}",
            dir.display()
        ));
        return;
    }

    let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited.insert(canonical) {
        // Already visited this real directory — a symlink/junction cycle.
        return;
    }

    match std::fs::read_dir(dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                let path = entry.path();
                // The listing already says what each entry is; asking again is a
                // round trip per file on a network drive. Links are the
                // exception: only their target can say.
                let (is_dir, is_file) = match entry.file_type() {
                    Ok(t) if !t.is_symlink() => (t.is_dir(), t.is_file()),
                    _ => (path.is_dir(), path.is_file()),
                };
                if is_dir {
                    find_video_files_inner(&path, files, errors, visited, depth + 1);
                } else if is_file && is_video_file(&path) {
                    files.push(path);
                }
            }
        }
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                errors.push(format!("Cannot read {}: {}", dir.display(), e));
            }
        }
    }
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct LibraryScanReport {
    pub found: i64,
    pub indexed: i64,
    pub skipped: i64,
    /// Files that got a show for the first time in this scan.
    #[serde(skip)]
    pub new_files: Vec<String>,
    /// Rows pruned because their file no longer exists on disk.
    pub removed: i64,
    pub errors: Vec<String>,
    /// Files mapped to a different anime that plausibly belong to the anime
    /// just rescanned. Only populated by targeted rescan; full and watcher
    /// scans leave this empty.
    pub mapping_conflicts: Vec<FileMappingConflict>,
}

/// Open a file with the default system application (plays video files).
pub fn open_file(path: &str) -> anyhow::Result<()> {
    open::that(path)?;
    Ok(())
}

/// Open the folder that contains the given file (the episode's folder) in
/// Windows Explorer. Opens the directory directly — `/select` is unreliable
/// because Rust quotes the whole argument, which Explorer then can't parse.
pub fn open_containing_folder(path: &str) -> anyhow::Result<()> {
    let p = std::path::Path::new(path);
    let dir = if p.is_dir() {
        p.to_path_buf()
    } else {
        p.parent()
            .map(|x| x.to_path_buf())
            .unwrap_or_else(|| p.to_path_buf())
    };
    std::process::Command::new("explorer")
        .arg(dir.as_os_str())
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn confirmed_missing_only_for_a_file_that_is_not_there() {
        let dir = std::env::temp_dir().join(format!("anivault-missing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let present = dir.join("ep01.mkv");
        std::fs::write(&present, b"x").unwrap();
        assert!(!super::confirmed_missing(present.to_str().unwrap()));
        assert!(super::confirmed_missing(dir.join("gone.mkv").to_str().unwrap()));
        // A deleted season folder still counts as gone.
        assert!(super::confirmed_missing(dir.join("Season 9").join("ep01.mkv").to_str().unwrap()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    use super::*;
    use std::path::PathBuf;

    /// Helper: assert that no query in `all` is a pure season marker.
    fn assert_no_season_marker(all: &[String]) {
        assert!(
            !all.iter().any(|s| is_season_marker(s)),
            "season marker leaked into queries: {:?}",
            all
        );
    }

    #[test]
    fn filters_season_2_parent_folder() {
        // "Season 2" parent folder must NOT appear in queries.
        let path = PathBuf::from(
            r"Y:\Anime\One-Punch Man\Season 2\One-Punch Man - S02E01 - Return of the Hero.mkv",
        );
        let fq = file_queries(&path);
        assert_no_season_marker(&fq.all);
        // Grandparent "One-Punch Man" should still be present.
        assert!(fq.all.iter().any(|s| s.contains("One-Punch")),
            "expected grandparent 'One-Punch Man' in queries, got {:?}", fq.all);
    }

    #[test]
    fn filters_season_2_parent_folder_camp_camp() {
        let path = PathBuf::from(
            r"Y:\Anime\Camp Camp\Season 2\Camp Camp - S02E01 - Cult Camp.mkv",
        );
        let fq = file_queries(&path);
        assert_no_season_marker(&fq.all);
        assert!(fq.all.iter().any(|s| s.contains("Camp Camp")),
            "expected grandparent 'Camp Camp' in queries, got {:?}", fq.all);
    }

    #[test]
    fn filters_s01_parent_folder() {
        let path = PathBuf::from(r"Y:\Anime\Some Show\S01\S01E01.mkv");
        let fq = file_queries(&path);
        assert_no_season_marker(&fq.all);
        assert!(fq.all.iter().any(|s| s.contains("Some Show")),
            "expected grandparent 'Some Show' in queries, got {:?}", fq.all);
    }

    #[test]
    fn keeps_series_folder_with_season_in_name() {
        // "One Punch Man Season 2" is a real series folder name, not a pure
        // season marker — it must NOT be filtered.
        let path = PathBuf::from(r"Y:\Anime\One Punch Man Season 2\ep01.mkv");
        let fq = file_queries(&path);
        assert!(
            fq.all.iter().any(|s| s.contains("One Punch Man")),
            "expected series folder 'One Punch Man Season 2' in queries, got {:?}",
            fq.all
        );
    }

    #[test]
    fn a_file_behind_a_dead_folder_link_is_not_confirmed_missing() {
        let dir = std::env::temp_dir().join(format!("av_deadlink_{}", std::process::id()));
        let target = dir.join("target");
        std::fs::create_dir_all(target.join("Show")).unwrap();
        let link = dir.join("link");
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let file = link.join("Show").join("ep01.mkv");
        let file = file.to_str().unwrap();
        assert!(super::confirmed_missing(file), "the link works, so the file is really gone");
        std::fs::remove_dir_all(&target).unwrap();
        assert!(!super::confirmed_missing(file), "the drive behind the link is offline");
        std::fs::remove_dir(&link).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

use crate::engine::anilist::client::{AniListClient, MediaListCollectionRaw};
use crate::engine::storage::Storage;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct ImportReport {
    pub imported: u64,
    pub merged: u64,
    pub skipped: u64,
    /// AniList ids of shows not in the library that weren't added.
    #[serde(skip)]
    pub left_out: Vec<i64>,
}

/// Give anime that AniList has no English title for a readable display title:
/// an English synonym AniList already lists, else the English title of their
/// prequel or parent entry, else AniDB's.
///
/// AniList routinely leaves `title.english` null on sequel seasons whose
/// franchise has a perfectly good English name recorded on season one. This
/// pass closes that gap without translating anything — see
/// [`crate::engine::title_resolver`] for the two rules that keep it from
/// touching rows whose romaji is already the name people know.
///
/// The relation pass needs AniList (`client`); the AniDB pass runs without it,
/// so users who never connected AniList still get derived titles.
///
/// Best-effort; returns the number of titles derived. Writes only to
/// `titles_json.english_derived`, never to `english`. Rows it could not decide
/// are marked checked so the next cycle moves on to other rows.
pub async fn backfill_derived_titles(
    storage: &Storage,
    client: Option<&AniListClient>,
    data_dir: Option<&std::path::Path>,
    limit: i64,
) -> anyhow::Result<usize> {
    use crate::engine::title_resolver as tr;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    // Pass zero: AniList often files the English title under `synonyms` while
    // leaving `title.english` empty. That is AniList's own data, so it runs
    // ahead of the romaji gate and every other source.
    let mut derived = 0usize;
    for (id, romaji, synonyms) in storage.anime_missing_english_with_synonyms().await? {
        if let Some(title) = tr::english_synonym(&romaji, &synonyms) {
            storage.set_anime_derived_english(id, &title).await?;
            tracing::debug!(anime_id = id, romaji = %romaji, derived = %title, source = "synonym");
            derived += 1;
        }
    }

    let candidates = storage.anime_missing_english_title(limit).await?;
    // The gate: only entries that still read as romaji are worth deriving for.
    // The rest never will be (the romaji is the English name), so mark them.
    let (targets, settled): (Vec<(i64, String)>, Vec<(i64, String)>) = candidates
        .into_iter()
        .partition(|(_, romaji)| tr::looks_unresolved(romaji));
    let settled_ids: Vec<i64> = settled.iter().map(|(id, _)| *id).collect();
    storage.mark_derived_title_checked(&settled_ids, now).await?;
    if targets.is_empty() {
        return Ok(derived);
    }

    // Pass one: inherit from a prequel. Preferred over any external source
    // because the title comes from AniList itself.
    let ids: Vec<i64> = targets.iter().map(|(id, _)| *id).collect();
    let by_id: std::collections::HashMap<i64, Vec<(String, String)>> = match client {
        Some(client) => match client.fetch_media_relation_titles(&ids).await {
            Ok(rels) => rels.into_iter().collect(),
            Err(e) => {
                // AniList being unavailable must not block the AniDB pass, which
                // needs no network of its own once its dump is cached.
                tracing::warn!("relation fetch failed, falling back to AniDB only: {e}");
                Default::default()
            }
        },
        None => Default::default(),
    };

    let mut unresolved: Vec<(i64, String)> = Vec::new();
    for (id, romaji) in targets {
        let title = by_id.get(&id).and_then(|rels| {
            rels.iter()
                .filter(|(rt, _)| tr::is_inheritable_relation(rt))
                .find_map(|(_, english)| tr::derive_from_relation(&romaji, english))
        });
        match title {
            Some(title) => {
                storage.set_anime_derived_english(id, &title).await?;
                tracing::debug!(anime_id = id, romaji = %romaji, derived = %title, source = "prequel");
                derived += 1;
            }
            None => unresolved.push((id, romaji)),
        }
    }

    // Pass two: first entries have no prequel to inherit from, so fall back to
    // AniDB's language-tagged English titles.
    let mut undecided: Vec<i64> = Vec::new();
    let anidb = match (unresolved.is_empty(), data_dir) {
        (false, Some(dir)) => crate::engine::anidb_titles::load_or_refresh(storage, dir).await,
        _ => None,
    };
    for (id, romaji) in &unresolved {
        match anidb.as_ref().and_then(|titles| titles.english_for(romaji)) {
            Some(english) => {
                storage.set_anime_derived_english(*id, english).await?;
                tracing::debug!(anime_id = id, romaji = %romaji, derived = %english, source = "anidb");
                derived += 1;
            }
            None => undecided.push(*id),
        }
    }
    storage.mark_derived_title_checked(&undecided, now).await?;

    tracing::info!(candidates = ids.len(), derived, "derived-title backfill");
    Ok(derived)
}

/// The local list status for an AniList `MediaListStatus`.
pub fn local_status(anilist: &str) -> &'static str {
    match anilist {
        // AniVault has no rewatching status; the show is being watched.
        "CURRENT" | "REPEATING" => "watching",
        "COMPLETED" => "completed",
        "PAUSED" => "on_hold",
        "DROPPED" => "dropped",
        _ => "plan_to_watch",
    }
}

/// Backfill episode counts and airing status for library anime that are still
/// missing them, fetching from AniList. Best-effort; returns rows updated. Values
/// already present are preserved (only unknown fields are filled).
pub async fn backfill_anime_meta(
    storage: &Storage,
    client: &AniListClient,
    limit: i64,
) -> anyhow::Result<usize> {
    let ids = storage.library_anime_missing_meta(limit).await?;
    if ids.is_empty() {
        return Ok(0);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let metas = client.fetch_media_meta(&ids).await?;
    let mut updated = 0usize;
    for (id, episodes, status) in metas {
        if episodes.is_some() || status.is_some() {
            storage
                .update_anime_episode_meta(id, episodes, status.as_deref(), now)
                .await?;
            updated += 1;
        }
    }
    tracing::info!(candidates = ids.len(), updated, "episode-count backfill");
    Ok(updated)
}

/// Merge one list entry from AniList.
///
/// Compares `anilist_updated_at` against the greater of `local_updated` and
/// `remote_updated`. Returns `true` if the entry was merged (AniList won),
/// `false` if skipped (local data is newer or equal, or has a change that
/// hasn't reached AniList yet, which a newer edit there must not undo).
pub async fn merge_entry(
    storage: &Storage,
    anime_id: i64,
    status: &str,
    progress: Option<i32>,
    score: Option<i32>,
    notes: &str,
    anilist_updated_at: i64,
) -> anyhow::Result<bool> {
    if storage.has_sync_rows(anime_id, "anilist").await? {
        return Ok(false);
    }
    let local = storage.get_list_entry_full(anime_id).await?;
    let local_updated = local.as_ref().map(|e| e.local_updated).unwrap_or(0);
    let remote_updated = local.as_ref().and_then(|e| e.remote_updated).unwrap_or(0);
    let local_max = local_updated.max(remote_updated);

    // Progress made without an account never reached AniList, so a newer edit
    // there (a score, say) knows nothing of it.
    let not_compared = remote_updated == crate::engine::storage::NOT_COMPARED;
    let watched = local.as_ref().map_or(0, |e| e.watched_episodes);
    if not_compared && progress.unwrap_or(0) < watched {
        return Ok(false);
    }

    // If local entry exists and is newer or equal, skip.
    if anilist_updated_at <= local_max && local.is_some() {
        if progress == Some(watched) {
            storage.mark_compared(anime_id).await?;
        }
        return Ok(false);
    }

    // Determine final values — prefer AniList data, fall back to local.
    let episodes = progress.unwrap_or_else(|| {
        local.as_ref().map(|e| e.watched_episodes).unwrap_or(0)
    });
    let score_val = score.or_else(|| local.as_ref().and_then(|e| e.score));
    let notes_val = if notes.is_empty() {
        local
            .as_ref()
            .and_then(|e| e.notes.clone())
            .unwrap_or_default()
    } else {
        notes.to_string()
    };

    storage
        .upsert_list_entry_full(anime_id, status, episodes, score_val, &notes_val, local_updated, anilist_updated_at)
        .await?;

    Ok(true)
}

/// Fetch the authenticated user's full AniList library and merge it into local
/// storage using most-recent-wins semantics.
pub async fn import_library(client: &AniListClient, storage: &Storage) -> anyhow::Result<ImportReport> {
    import_library_except(client, storage, Unlisted::Add).await
}

/// What an import does with shows on AniList that aren't in the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unlisted {
    Add,
    AddUnlessRemoved,
    LeaveOut,
}

pub const REMOVED_SHOWS_KEY: &str = "anilist.removed_shows";

/// Shows the user removed, which the automatic check leaves out.
pub async fn removed_shows(storage: &Storage) -> anyhow::Result<std::collections::HashSet<i64>> {
    let raw = storage.get_setting(REMOVED_SHOWS_KEY).await?;
    Ok(raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default())
}

/// [`import_library`] with a say in which shows it adds.
pub async fn import_library_except(
    client: &AniListClient,
    storage: &Storage,
    unlisted: Unlisted,
) -> anyhow::Result<ImportReport> {
    let raw: MediaListCollectionRaw = client.fetch_user_list(None).await?;
    let mut report = ImportReport {
        imported: 0,
        merged: 0,
        skipped: 0,
        left_out: Vec::new(),
    };

    // An empty list still arrives as a collection with no entries; no
    // collection at all means the response wasn't what we asked for, and
    // reporting "imported 0" would hide that.
    let collection = raw
        .data
        .and_then(|d| d.media_list_collection)
        .ok_or_else(|| anyhow::anyhow!("AniList didn't return your anime list"))?;

    for list in collection.lists.unwrap_or_default() {
        for entry in list.entries.unwrap_or_default() {
            let media = match entry.media {
                Some(m) => m,
                None => continue,
            };
            let leave_out = match unlisted {
                Unlisted::Add => false,
                // Asked for each show, as one can be removed while this runs.
                Unlisted::AddUnlessRemoved => removed_shows(storage).await?.contains(&media.id),
                Unlisted::LeaveOut => true,
            };
            if leave_out && storage.get_list_entry(media.id).await?.is_none() {
                report.left_out.push(media.id);
                continue;
            }

            let titles_json = serde_json::json!({
                "romaji": media.title.as_ref().and_then(|t| t.romaji.as_deref()).unwrap_or(""),
                "english": media.title.as_ref().and_then(|t| t.english.as_deref()),
                "japanese": media.title.as_ref().and_then(|t| t.native.as_deref()),
                "synonyms": media.synonyms.clone().unwrap_or_default(),
            })
            .to_string();

            let episode_count = media.episodes.unwrap_or(0);
            let image_url = media.cover_image.as_ref().and_then(|c| c.large.clone());
            let updated_at = entry.updated_at.unwrap_or(0);

            let synopsis = media.description.as_deref();
            let anime_type = media.media_type.as_deref();
            let anime_status = media.status.as_deref();
            storage
                .upsert_anime_full(media.id, &titles_json, episode_count, image_url.as_deref(), synopsis, anime_type, anime_status, updated_at)
                .await?;
            storage
                .set_anime_season(media.id, media.season.as_deref(), media.season_year)
                .await?;
            storage
                .set_anime_format(media.id, media.format.as_deref())
                .await?;

            let status = entry.status.unwrap_or_else(|| "PLANNING".to_string());
            let mapped_status = local_status(&status);

            let merged = merge_entry(
                storage,
                media.id,
                mapped_status,
                entry.progress,
                entry.score.map(|s| s as i32),
                entry.notes.as_deref().unwrap_or(""),
                updated_at,
            )
            .await?;

            if merged {
                report.merged += 1;
            } else {
                report.skipped += 1;
            }
            report.imported += 1;

            storage
                .upsert_tracker_mapping(media.id, "anilist", &media.id.to_string())
                .await?;
        }
    }

    Ok(report)
}

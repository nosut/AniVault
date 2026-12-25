//! What the user says about the file being played: "this is another show" and
//! "yes, add this show to my library".

use std::collections::HashMap;

use crate::engine::anilist::client::AniListClient;
use crate::engine::events::EngineEvent;
use crate::engine::matcher::{looks_like_path, score_titles_json};
use crate::engine::runtime::EngineState;
use crate::engine::session::{identify, only_episode, record_progress};
use crate::engine::storage::{ListEntryFullRow, MappingSource};

/// Off only when this setting is `false`.
const ASK_TO_ADD_KEY: &str = "ask_to_add_enabled";
/// Shows the user doesn't want to be asked about again (AniList ids).
const DISMISSED_KEY: &str = "ask_to_add.dismissed";

/// The last episode recorded from playback, with what it replaced.
#[derive(Debug, Clone)]
pub struct Recorded {
    /// What was playing: a path, or the window title of a player without one.
    pub file: String,
    pub anime_id: i64,
    pub episode: i32,
    pub previous: Option<ListEntryFullRow>,
    pub history_id: Option<i64>,
}

#[derive(Debug, Default)]
pub struct Corrections {
    pub last_recorded: Option<Recorded>,
    /// Corrected window titles, for players that don't give a file path that
    /// could be mapped. Kept until AniVault closes.
    titles: HashMap<String, (i64, i32)>,
    /// The show just corrected away from: its session ending is no news.
    replaced: Option<i64>,
}

impl EngineState {
    pub fn corrections(&self) -> std::sync::MutexGuard<'_, Corrections> {
        self.corrections.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Note what was playing when the last episode was recorded.
pub fn recorded_from(state: &EngineState, file: &str) {
    if let Some(last) = state.corrections().last_recorded.as_mut().filter(|r| r.file.is_empty()) {
        last.file = file.to_string();
    }
}

/// The show and episode the user gave for a window title.
pub fn corrected_title(state: &EngineState, title: &str) -> Option<(i64, i32)> {
    state.corrections().titles.get(title).copied()
}

/// Whether a session that just ended was for a show the user corrected away
/// from, so that it gets no Up Next prompt.
pub fn was_replaced(state: &EngineState, anime_id: i64) -> bool {
    let mut c = state.corrections();
    if c.replaced == Some(anime_id) {
        c.replaced = None;
        return true;
    }
    false
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct TrackAsReport {
    /// The episode that had been recorded for the wrong show, now undone.
    pub took_back: Option<i32>,
    /// The wrong show had been added by that recording and AniList may already
    /// have it; AniVault can't delete AniList entries.
    pub still_on_anilist: bool,
}

pub struct TrackAs<'a> {
    /// The file path, or the window title when the player gives no path.
    pub file: &'a str,
    pub anime_id: i64,
    /// 0 when unknown, which only works for a movie.
    pub episode: i32,
    /// The show it was wrongly taken for.
    pub instead_of: Option<i64>,
    /// Already played long enough to count.
    pub watched: bool,
}

/// Track the file as the show the user picked: put it on the list, map the
/// file, and move over an episode already recorded for the wrong show.
pub async fn track_as(state: &EngineState, req: TrackAs<'_>) -> anyhow::Result<TrackAsReport> {
    // Everything that can fail on bad input first, before anything changes.
    if state.storage.fetch_anime(req.anime_id).await?.is_none() {
        crate::commands::import_anime_from_anilist(state, req.anime_id).await?;
    }
    let episode = if req.episode > 0 {
        req.episode
    } else {
        only_episode(state, req.anime_id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Enter which episode this is."))?
    };

    let instead_of = req.instead_of.filter(|id| *id != req.anime_id);
    let is_path = looks_like_path(req.file);
    if is_path {
        let now = crate::commands::unix_now_inner()?;
        state
            .storage
            .upsert_file_index(req.file, Some(req.anime_id), episode, 100, MappingSource::Manual, now)
            .await?;
    }
    {
        let mut c = state.corrections();
        if !is_path {
            c.titles.insert(req.file.to_string(), (req.anime_id, episode));
        }
        c.replaced = instead_of;
    }
    let report = match instead_of {
        Some(wrong) => take_back(state, wrong, req.file).await?,
        None => TrackAsReport::default(),
    };

    let added = crate::commands::add_to_list(state, req.anime_id, Some("watching")).await?;
    if req.watched || report.took_back.is_some() {
        record_progress(state, req.anime_id, episode, None, is_path.then_some(req.file), "confirmed").await?;
        recorded_from(state, req.file);
        if added {
            // Undoing this one takes the show off the list again.
            if let Some(last) = state.corrections().last_recorded.as_mut().filter(|r| r.anime_id == req.anime_id) {
                last.previous = None;
            }
        }
    }
    state.events.publish(EngineEvent::ListChanged {});
    Ok(report)
}

/// Undo the last automatic recording if it was this file counted for
/// `anime_id`. Progress the user has changed since stays as it is.
async fn take_back(state: &EngineState, anime_id: i64, file: &str) -> anyhow::Result<TrackAsReport> {
    let last = state.corrections().last_recorded.clone();
    let Some(last) = last.filter(|r| r.anime_id == anime_id && r.file == file) else {
        return Ok(TrackAsReport::default());
    };
    let storage = &state.storage;
    let mut still_on_anilist = false;
    let current = storage.get_list_entry_full(anime_id).await?;
    if let Some(c) = current.filter(|c| c.watched_episodes == last.episode) {
        // Recording sets Watching, or Completed at the last episode. Any other
        // status, a score or notes are the user's own and stay.
        let status_untouched = matches!(c.status.as_str(), "watching" | "completed");
        let previous = last.previous.as_ref();
        let edited = !status_untouched || c.score.is_some() || c.notes.as_deref().is_some_and(|n| !n.is_empty());
        if previous.is_none() && !edited {
            let connected = crate::engine::anilist::auth::token_stored(storage).await?;
            still_on_anilist = connected && !storage.has_sync_rows(anime_id, "anilist").await?;
            storage.delete_list_entry(anime_id).await?;
            crate::commands::remember_removed(state, anime_id).await?;
        } else {
            let status = match previous {
                Some(p) if status_untouched => p.status.as_str(),
                None if status_untouched => "watching",
                _ => c.status.as_str(),
            };
            storage
                .upsert_list_entry_full(
                    anime_id,
                    status,
                    previous.map_or(0, |p| p.watched_episodes),
                    c.score,
                    c.notes.as_deref().unwrap_or(""),
                    crate::commands::unix_now_inner()?,
                    c.remote_updated.unwrap_or(0),
                )
                .await?;
            crate::engine::sync_worker::enqueue_anilist_sync(state, anime_id).await;
        }
    }
    if let Some(id) = last.history_id {
        storage.delete_watch_history(id).await?;
    }
    state.corrections().last_recorded = None;
    Ok(TrackAsReport { took_back: Some(last.episode), still_on_anilist })
}

async fn asking_enabled(state: &EngineState) -> anyhow::Result<bool> {
    Ok(state.storage.get_setting(ASK_TO_ADD_KEY).await?.as_deref() != Some("false"))
}

/// Whether playing this show may not put it on the list without asking. A
/// failed read counts as yes: the next tick can still record the episode.
pub async fn must_ask_first(state: &EngineState, anime_id: i64) -> bool {
    match state.storage.get_list_entry(anime_id).await {
        Ok(Some(_)) => false,
        Ok(None) => asking_enabled(state).await.unwrap_or(true),
        Err(_) => true,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct UnlistedShow {
    pub anime_id: i64,
    pub title: String,
    pub image_url: Option<String>,
    pub episode: i32,
}

async fn dismissed(state: &EngineState) -> anyhow::Result<Vec<i64>> {
    let raw = state.storage.get_setting(DISMISSED_KEY).await?;
    Ok(raw.and_then(|r| serde_json::from_str(&r).ok()).unwrap_or_default())
}

/// Don't ask about this show again.
pub async fn dismiss(state: &EngineState, anime_id: i64) -> anyhow::Result<()> {
    let mut ids = dismissed(state).await?;
    if !ids.contains(&anime_id) {
        ids.push(anime_id);
    }
    let now = crate::commands::unix_now_inner()?;
    state.storage.set_setting(DISMISSED_KEY, &serde_json::to_string(&ids)?, now).await
}

/// The show being played, if it is not on the list and worth asking about.
pub async fn find_unlisted(
    state: &EngineState,
    anilist: Option<&AniListClient>,
    file: &str,
    window_title: Option<&str>,
) -> anyhow::Result<Option<UnlistedShow>> {
    if !asking_enabled(state).await? {
        return Ok(None);
    }
    if state.storage.get_file_index(file).await?.is_some_and(|f| f.is_hands_off()) {
        return Ok(None);
    }
    let (recognition, confident) = identify(state, file, window_title).await?;
    let found = match confident {
        Some(c) => {
            if c.episode <= 0 || state.storage.get_list_entry(c.anime_id).await?.is_some() {
                return Ok(None);
            }
            let stored = state.storage.anime_detail(c.anime_id).await?;
            UnlistedShow {
                anime_id: c.anime_id,
                title: crate::engine::sonarr::coverage::display_title(&stored.titles_json),
                image_url: stored.image_url,
                episode: c.episode,
            }
        }
        None => {
            let (Some(client), Some(parsed)) = (anilist, recognition.parsed) else { return Ok(None) };
            if parsed.episode_number <= 0 || parsed.cleaned_title.trim().is_empty() {
                return Ok(None);
            }
            // Any video can be playing, and AniList finds something for most
            // words. A partly matching title only counts for a release-group
            // name, which is how anime is named and little else is.
            let enough = if parsed.release_group.is_some() { 80 } else { 100 };
            let mut best = None;
            let mut best_score = 0;
            for hit in client.search_anime(&parsed.cleaned_title).await? {
                let title = |f: fn(&crate::engine::anilist::client::MediaTitle) -> Option<String>| hit.title.as_ref().and_then(f);
                let titles = serde_json::json!({
                    "romaji": title(|t| t.romaji.clone()),
                    "english": title(|t| t.english.clone()),
                    "japanese": title(|t| t.native.clone()),
                    "synonyms": hit.synonyms.clone().unwrap_or_default(),
                })
                .to_string();
                let score = score_titles_json(&parsed.cleaned_title, &titles);
                if score >= enough && score > best_score {
                    best_score = score;
                    best = Some(UnlistedShow {
                        anime_id: hit.id,
                        title: crate::engine::sonarr::coverage::display_title(&titles),
                        image_url: hit.cover_image.and_then(|c| c.large),
                        episode: parsed.episode_number,
                    });
                }
            }
            let Some(best) = best else { return Ok(None) };
            // Listed under a title the file name doesn't resemble enough.
            if state.storage.get_list_entry(best.anime_id).await?.is_some() {
                return Ok(None);
            }
            best
        }
    };
    Ok((!dismissed(state).await?.contains(&found.anime_id)).then_some(found))
}

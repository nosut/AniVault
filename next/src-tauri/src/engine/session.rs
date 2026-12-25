use crate::engine::events::{AnimeIdentified, EngineEvent};
use crate::engine::matcher::recognize_file;
use crate::engine::runtime::EngineState;
use crate::engine::scanner::ScanResult;
use crate::engine::storage::MappingSource;

/// Identity of a playback session: which library episode is on screen.
///
/// Identity is `anime_id` + `episode` only — compare with [`same_session`],
/// never with `==`, so a field added here cannot silently join the identity.
///
/// `file_key` is carried metadata, not identity. The scanner has no real media
/// path to give: `scan_active_players` reports the window title as `file_path`
/// (falling back to the player executable), so this is in practice the window
/// title. Player titles mutate mid-playback — a position, a percentage, a
/// paused marker, a playlist index — and treating that churn as a new session
/// would end every session after one tick, leaving `watched_secs` at ~0 and the
/// minimum-watch gate rejecting every one of them.
#[derive(Debug, Clone)]
pub struct SessionKey {
    pub anime_id: i64,
    pub episode: i32,
    pub file_key: String,
}

/// Whether two keys name the same watch session: same anime, same episode.
///
/// Two different files of the same anime and episode collapse into one session,
/// which is harmless — the prompt only ever needs the anime and the episode.
pub fn same_session(a: &SessionKey, b: &SessionKey) -> bool {
    a.anime_id == b.anime_id && a.episode == b.episode
}

/// A playback session the tracker is currently observing.
#[derive(Debug, Clone)]
pub struct ActivePlayback {
    pub key: SessionKey,
    pub started_at: i64,
    pub last_seen_at: i64,
    pub missed_ticks: u8,
}

/// What a single tracker tick saw.
///
/// The two "nothing playing" cases are deliberately distinct. [`Unidentified`]
/// is a blip worth waiting out; [`NoPlayer`] is a fact worth acting on. Folding
/// them together is what used to make the Up Next prompt arrive seconds after
/// the player window disappeared: closing the player was made to serve out the
/// same grace window as a momentarily unreadable title.
///
/// [`Unidentified`]: Observation::Unidentified
/// [`NoPlayer`]: Observation::NoPlayer
#[derive(Debug, Clone)]
pub enum Observation {
    /// A library episode was identified on screen.
    Playing(SessionKey),
    /// A known media player is running, but this tick could not say what it is
    /// showing — a window title briefly reduced to the app name during a seek,
    /// a title that failed to match the library, or a scan that could not read
    /// the process list at all.
    Unidentified,
    /// No known media player is running. Only reported when the process list
    /// was actually read, so this genuinely means the player is gone.
    NoPlayer,
}

/// A session that just stopped being observed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndedPlayback {
    pub anime_id: i64,
    pub episode: i32,
    pub file_key: String,
    pub watched_secs: i64,
}

impl ActivePlayback {
    fn end(&self) -> EndedPlayback {
        EndedPlayback {
            anime_id: self.key.anime_id,
            episode: self.key.episode,
            file_key: self.key.file_key.clone(),
            watched_secs: self.last_seen_at - self.started_at,
        }
    }
}

/// Advance the watch session by one tracker tick. Pure: no clock, no storage.
///
/// `observed` is what this tick saw (see [`Observation`]). A session survives up
/// to `grace_ticks` consecutive [`Unidentified`] ticks, so a tick that fails to
/// recognise a player that is still running — a title briefly reduced to the app
/// name during a seek, say — does not end it; `watched_secs` is measured to the
/// last tick the episode was actually seen, so grace never inflates it.
///
/// [`NoPlayer`] skips grace entirely: the player process is gone, so there is no
/// blip to wait out and waiting would buy nothing but latency before the Up Next
/// prompt. Returns the session that just ended, if any.
///
/// [`Unidentified`]: Observation::Unidentified
/// [`NoPlayer`]: Observation::NoPlayer
pub fn advance_session(
    session: &mut Option<ActivePlayback>,
    observed: Observation,
    now: i64,
    grace_ticks: u8,
) -> Option<EndedPlayback> {
    let key = match observed {
        Observation::Playing(key) => key,
        Observation::Unidentified => {
            let active = session.as_mut()?;
            active.missed_ticks = active.missed_ticks.saturating_add(1);
            if active.missed_ticks <= grace_ticks {
                return None;
            }
            return session.take().as_ref().map(ActivePlayback::end);
        }
        Observation::NoPlayer => return session.take().as_ref().map(ActivePlayback::end),
    };

    if let Some(active) = session.as_mut() {
        if same_session(&active.key, &key) {
            // The first-seen `file_key` is kept: it is only carried metadata, and
            // player window titles churn while the same episode keeps playing.
            active.last_seen_at = now;
            active.missed_ticks = 0;
            return None;
        }
    }

    let ended = session.take().as_ref().map(ActivePlayback::end);
    *session = Some(ActivePlayback {
        key,
        started_at: now,
        last_seen_at: now,
        missed_ticks: 0,
    });
    ended
}

/// Whether a finished session outlasted the configured minimum. `0` always passes.
pub fn passes_min_watch(watched_secs: i64, min_minutes: i64) -> bool {
    watched_secs >= min_minutes.max(0) * 60
}

/// How long an episode must play before it counts as watched. Opening the
/// wrong file for a moment must not move progress, complete a show, or reach
/// AniList.
const RECORD_AFTER_SECS: i64 = 120;

/// Whether the episode `key` names has been playing long enough at `now` to
/// count as watched. `session` is the one open before this tick.
pub fn watched_long_enough(session: Option<&ActivePlayback>, key: &SessionKey, now: i64) -> bool {
    session.is_some_and(|s| same_session(&s.key, key) && now - s.started_at >= RECORD_AFTER_SECS)
}

/// Whether an ended session was immediately superseded by the session that
/// replaced it — the player advancing itself through a playlist or folder queue.
///
/// `advance_session` ends one session and opens the next in a single call, so
/// when a player rolls from episode 5 to episode 6 the tracker learns that
/// episode 5 ended while episode 6 is already on screen. Offering episode 6 then
/// is pointless: the user is watching it, and the prompt's Play button would
/// launch a second player.
///
/// Only a *later* episode of the *same* anime counts. Playback simply stopping
/// (`next` is `None`), switching to a different show, or going back to an
/// earlier episode all still deserve a prompt.
pub fn superseded_by(ended: &EndedPlayback, next: Option<&ActivePlayback>) -> bool {
    match next {
        Some(next) => next.key.anime_id == ended.anime_id && next.key.episode > ended.episode,
        None => false,
    }
}

pub fn guess_episode(file_path: Option<&str>, window_title: Option<&str>) -> Option<i32> {
    // Search and slice the same lowercased string: lowercasing can change byte
    // lengths for some Unicode characters, so an offset found in the lowercased
    // text must never be used to index the original.
    let text =
        (window_title.unwrap_or("").to_string() + " " + file_path.unwrap_or("")).to_lowercase();

    // Simple heuristic: find " - " or " S01E" or " EP" patterns
    for pattern in &[" - ", " s01e", " ep", " episode "] {
        if let Some(pos) = text.find(pattern) {
            let after = &text[pos + pattern.len()..];
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(num) = digits.parse::<i32>() {
                if num > 0 && num <= 2000 {
                    return Some(num);
                }
            }
        }
    }
    None
}

/// Below this a match is only offered as a candidate for the user to confirm.
const AUTO_CONFIRM_THRESHOLD: u8 = 80;

/// The library episode a scan result confidently shows.
pub(crate) struct Confident {
    pub(crate) anime_id: i64,
    confidence: u8,
    /// 0 when nothing says which episode it is.
    pub(crate) episode: i32,
}

/// Recognize what a player is showing. The match is confident for a file
/// already mapped (known_file), or a fresh candidate at/above the threshold.
pub(crate) async fn identify(
    state: &EngineState,
    fp: &str,
    window_title: Option<&str>,
) -> anyhow::Result<(crate::engine::matcher::RecognitionResult, Option<Confident>)> {
    let mut recognition = recognize_file(fp, window_title, &state.storage).await?;
    // The user already said what this is, and there was no file to map.
    if let Some((anime_id, episode)) = crate::engine::now_tracking::corrected_title(state, fp) {
        recognition.known_file = true;
        recognition.known_episode = Some(episode);
        return Ok((recognition, Some(Confident { anime_id, confidence: 100, episode })));
    }
    let Some((anime_id, confidence)) = recognition
        .candidates
        .first()
        .filter(|c| recognition.known_file || c.confidence >= AUTO_CONFIRM_THRESHOLD)
        .map(|c| (c.anime_id, c.confidence))
    else {
        return Ok((recognition, None));
    };
    // Episode number: the file index's for a known file, else the parsed
    // value, else parse the filename/title.
    let named = recognition
        .known_episode
        .or_else(|| recognition.parsed.as_ref().map(|p| p.episode_number))
        .filter(|e| *e > 0)
        .or_else(|| {
            let name = std::path::Path::new(fp)
                .file_name()
                .and_then(|n| n.to_str())
                .or(window_title)
                .unwrap_or(fp);
            crate::engine::parser::parse_filename(name, None)
                .map(|p| p.episode_number)
                .filter(|e| *e > 0)
        });
    let episode = match named {
        Some(e) => e,
        None => only_episode(state, anime_id).await?.unwrap_or(0),
    };
    Ok((recognition, Some(Confident { anime_id, confidence, episode })))
}

/// Episode 1 for a movie or other single-episode entry, whose files carry no
/// episode number. `None` for anything longer.
pub async fn only_episode(state: &EngineState, anime_id: i64) -> anyhow::Result<Option<i32>> {
    let count = state.storage.fetch_anime(anime_id).await?.and_then(|a| a.episode_count);
    Ok((count == Some(1)).then_some(1))
}

/// Index of the player to follow when several are running, so one left open
/// and idle doesn't hide the one in use: the episode already being followed,
/// else a library episode, else anything that names an episode.
pub async fn pick_player(
    state: &EngineState,
    players: &[ScanResult],
    session: Option<&ActivePlayback>,
) -> usize {
    if players.len() < 2 {
        return 0;
    }
    let mut in_library = None;
    let mut names_episode = None;
    for (i, player) in players.iter().enumerate() {
        let Ok((recognition, confident)) = identify(state, player.file_path.as_deref().unwrap_or(""), player.window_title.as_deref()).await else {
            continue;
        };
        if let Some(c) = confident.filter(|c| c.episode > 0) {
            if session.is_some_and(|s| s.key.anime_id == c.anime_id && s.key.episode == c.episode) {
                return i;
            }
            in_library.get_or_insert(i);
        } else if recognition.parsed.is_some_and(|p| p.episode_number > 0) {
            names_episode.get_or_insert(i);
        }
    }
    in_library.or(names_episode).unwrap_or(0)
}

/// Identify what a player is showing and, when `should_record` agrees, record
/// it as watched. The tracker holds recording back until the episode has been
/// on screen for a while (see [`watched_long_enough`]).
pub async fn process_scan_result(
    state: &EngineState,
    result: ScanResult,
    should_record: impl FnOnce(&SessionKey) -> bool,
) -> anyhow::Result<Option<SessionKey>> {
    let fp = result.file_path.as_deref().unwrap_or("");
    let (recognition, confident) = identify(state, fp, result.window_title.as_deref()).await?;

    let mut session_key: Option<SessionKey> = None;

    if let Some(Confident { anime_id, confidence, episode }) = confident {
        if episode > 0 {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64;

            // Metadata only — the session's identity is the anime and episode
            // (see `SessionKey`). The scanner reports the window title here, so
            // this is a title rather than a path in practice.
            let file_key = result
                .file_path
                .clone()
                .or_else(|| result.window_title.clone())
                .unwrap_or_default();
            let key = SessionKey {
                anime_id,
                episode,
                file_key,
            };
            let record = should_record(&key);
            session_key = Some(key);

            // Remember a fresh (not-yet-known) file so it's known next time — but
            // only if `fp` is a real path. mpv/VLC provide only the window title,
            // which must never be stored as a file key (it would shadow the real
            // mapping and pin progress to the wrong entry).
            // Not before it counts as watched: a file opened by mistake, or
            // guessed wrong, must not leave a mapping behind.
            if record && !recognition.known_file && crate::engine::matcher::looks_like_path(fp) {
                let _ = state
                    .storage
                    .upsert_file_index(
                        fp,
                        Some(anime_id),
                        episode,
                        confidence as i32,
                        MappingSource::Automatic,
                        now,
                    )
                    .await;
            }

            state
                .events
                .publish(EngineEvent::AnimeIdentified(AnimeIdentified {
                    anime_id,
                    episode,
                    confidence,
                    evidence: format!("auto match: {fp}"),
                }));

            if record {
                let hist_path = crate::engine::matcher::looks_like_path(fp).then_some(fp);
                record_progress(
                    state,
                    anime_id,
                    episode,
                    Some(result.player_name.as_str()),
                    hist_path,
                    "auto-detect",
                )
                .await
                // Already on the problem board; tracking carries on.
                .ok();
                crate::engine::now_tracking::recorded_from(state, fp);
            }
        }
    }

    let episode_guess = recognition
        .known_episode
        .or_else(|| recognition.parsed.as_ref().map(|p| p.episode_number))
        .or_else(|| recognition.candidates.first().map(|_| 0_i32));

    state.events.publish(EngineEvent::PlaybackDetected {
        player_name: result.player_name,
        file_path: result.file_path,
        window_title: result.window_title,
        episode_guess,
        candidates: recognition.candidates,
        detected_at_unix: result.detected_at_unix,
    });

    Ok(session_key)
}

/// Record that `episode` of `anime_id` was watched, if it is past the current
/// progress: list progress, a history row, auto-complete at the episode cap,
/// the AniList sync, a `ProgressAdvanced` event and a toast. A no-op for an
/// episode at or below the recorded progress, beyond a rewatch history row
/// (see [`record_rewatch`]), so repeated ticks (or a repeated confirm) write
/// once. Returns whether progress advanced.
///
/// A failed write is an error, never a silent `true`: the toast and
/// `ProgressAdvanced` only follow progress that was actually saved. Failures
/// also go on the problem board, since automatic tracking has no one waiting
/// on the result.
pub async fn record_progress(
    state: &EngineState,
    anime_id: i64,
    episode: i32,
    player: Option<&str>,
    path: Option<&str>,
    source: &str,
) -> anyhow::Result<bool> {
    use crate::engine::problems::area;
    let result = record_progress_inner(state, anime_id, episode, player, path, source).await;
    // A confirm the user just clicked shows its own error; only automatic
    // tracking, which no one is watching, needs the board.
    if let (Err(e), false) = (&result, source == "confirmed") {
        state.problems.report(area::PROGRESS, "Your watch progress couldn't be saved.", e);
    }
    result
}

async fn record_progress_inner(
    state: &EngineState,
    anime_id: i64,
    episode: i32,
    player: Option<&str>,
    path: Option<&str>,
    source: &str,
) -> anyhow::Result<bool> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;

    // A failed read must not count as "no progress yet": that would add a
    // duplicate history row and flip a Completed show back to Watching.
    let old_entry = state.storage.get_list_entry_full(anime_id).await?;
    let old_episode = old_entry.as_ref().map(|e| e.watched_episodes).unwrap_or(0);
    let old_status = old_entry.as_ref().map(|e| e.status.clone());
    // Kept so "Not this show?" can put things back.
    let remember = |history_id: Option<i64>, previous| {
        state.corrections().last_recorded =
            Some(crate::engine::now_tracking::Recorded { file: String::new(), anime_id, episode, previous, history_id });
    };

    if episode <= old_episode {
        if let Some(id) = record_rewatch(state, anime_id, episode, player, path, source, now).await? {
            remember(Some(id), old_entry);
        }
        return Ok(false);
    }

    state
        .storage
        .upsert_list_entry_progress(anime_id, "watching", episode, now)
        .await?;
    // Progress is saved from here on; a failure below is reported but still
    // lets the rest (AniList sync, the toast) go ahead.
    let mut complete = true;
    let history_id = match state
        .storage
        .append_watch_history(anime_id, episode, path, player, source, now)
        .await
    {
        Ok(id) => Some(id),
        Err(e) => {
            state.problems.report(
                crate::engine::problems::area::PROGRESS,
                "Your progress was saved, but this episode couldn't be added to your watch history.",
                e,
            );
            complete = false;
            None
        }
    };
    remember(history_id, old_entry);
    // Auto-complete when playback reaches the episode cap.
    if let Err(e) = state.storage.auto_complete_if_capped(anime_id).await {
        state.problems.report(
            crate::engine::problems::area::PROGRESS,
            "Your progress was saved, but the show couldn't be marked Completed.",
            e,
        );
        complete = false;
    }
    if complete {
        state.problems.resolve(crate::engine::problems::area::PROGRESS);
    }
    // Covers both auto-complete and a dropped show flipped back to watching.
    state.announce_status_change(anime_id, old_status).await;
    // Push status + progress back to AniList.
    crate::engine::sync_worker::enqueue_anilist_sync(state, anime_id).await;

    state.events.publish(EngineEvent::ProgressAdvanced {
        anime_id,
        old_episode,
        new_episode: episode,
        source: source.to_string(),
    });

    notify_progress(state, anime_id, episode).await;
    Ok(true)
}

/// Add a history row for an episode at or below progress, so the latest watch
/// (which the Continue / Up next logic reads) follows a rewatch. Progress is
/// untouched. Scan ticks repeat every few seconds, so a row is only added when
/// the newest one for the show is a different episode. Returns the new row.
async fn record_rewatch(
    state: &EngineState,
    anime_id: i64,
    episode: i32,
    player: Option<&str>,
    path: Option<&str>,
    source: &str,
    now: i64,
) -> anyhow::Result<Option<i64>> {
    let latest = state
        .storage
        .list_recent_watch_history_for_anime(anime_id, 1)
        .await?;
    if latest.first().is_some_and(|h| h.episode == episode) {
        return Ok(None);
    }
    let id = state
        .storage
        .append_watch_history(anime_id, episode, path, player, source, now)
        .await?;
    Ok(Some(id))
}

/// Show a desktop toast when playback auto-advances an episode. Respects the
/// pause toggle and is a no-op without an app handle (e.g. in tests).
async fn notify_progress(state: &EngineState, anime_id: i64, episode: i32) {
    use tauri_plugin_notification::NotificationExt;

    if state
        .tracking_paused
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        return;
    }
    let handle = match &state.app_handle {
        Some(h) => h,
        None => return,
    };

    let title = state
        .storage
        .anime_detail(anime_id)
        .await
        .ok()
        .and_then(|d| serde_json::from_str::<serde_json::Value>(&d.titles_json).ok())
        .and_then(|v| {
            v.get("english")
                .and_then(|e| e.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    v.get("english_derived")
                        .and_then(|e| e.as_str())
                        .filter(|s| !s.is_empty())
                })
                .or_else(|| v.get("romaji").and_then(|r| r.as_str()))
                .map(String::from)
        })
        .unwrap_or_else(|| format!("Anime #{anime_id}"));

    let _ = handle
        .notification()
        .builder()
        .title(format!("▶ {title}"))
        .body(format!("Episode {episode} watched"))
        .show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guess_episode_from_window_title_with_dash() {
        assert_eq!(guess_episode(None, Some("Show - 01")), Some(1));
    }

    #[test]
    fn guess_episode_from_window_title_no_match() {
        assert_eq!(guess_episode(None, Some("Show Episode")), None);
    }

    #[test]
    fn guess_episode_from_file_path() {
        assert_eq!(guess_episode(Some("Show - 05.mkv"), None), Some(5));
    }

    #[test]
    fn guess_episode_out_of_range() {
        assert_eq!(guess_episode(None, Some("Show - 9999")), None);
    }

    #[test]
    fn guess_episode_s01e_pattern() {
        assert_eq!(guess_episode(None, Some("[Subs] Show S01E03")), Some(3));
    }

    fn key(anime_id: i64, episode: i32) -> SessionKey {
        SessionKey {
            anime_id,
            episode,
            file_key: format!("D:/Anime/a{anime_id}-e{episode}.mkv"),
        }
    }

    fn playing(anime_id: i64, episode: i32) -> Observation {
        Observation::Playing(key(anime_id, episode))
    }

    #[test]
    fn same_key_across_ticks_does_not_end_the_session() {
        let mut session = None;
        assert_eq!(advance_session(&mut session, playing(1, 5), 100, 2), None);
        assert_eq!(advance_session(&mut session, playing(1, 5), 102, 2), None);
        let active = session.expect("session stays open");
        assert_eq!(active.started_at, 100);
        assert_eq!(active.last_seen_at, 102);
    }

    #[test]
    fn key_change_ends_the_previous_session() {
        let mut session = None;
        advance_session(&mut session, playing(1, 5), 100, 2);
        advance_session(&mut session, playing(1, 5), 400, 2);
        let ended = advance_session(&mut session, playing(1, 6), 402, 2).expect("previous ended");
        assert_eq!(ended.anime_id, 1);
        assert_eq!(ended.episode, 5);
        assert_eq!(ended.watched_secs, 300);
        assert!(same_session(
            &session.expect("new session opened").key,
            &key(1, 6)
        ));
    }

    #[test]
    fn a_changed_file_key_alone_is_still_the_same_session() {
        // Player window titles churn mid-playback (elapsed time, percentage, a
        // paused marker). That must not restart the session, or every session
        // would last a single tick and never clear the minimum-watch gate.
        let titled = |title: &str| {
            Observation::Playing(SessionKey {
                anime_id: 1,
                episode: 5,
                file_key: title.to_string(),
            })
        };
        let mut session = None;
        advance_session(&mut session, titled("Show - 05 [00:01:00]"), 100, 2);
        assert_eq!(
            advance_session(&mut session, titled("Show - 05 [00:20:00]"), 1300, 2),
            None,
            "a title change with the same anime and episode is not a new session"
        );
        let active = session.expect("session stays open");
        assert_eq!(active.started_at, 100);
        assert_eq!(active.last_seen_at, 1300);
        assert_eq!(
            active.key.file_key, "Show - 05 [00:01:00]",
            "the first-seen key is kept as metadata"
        );
    }

    fn active(anime_id: i64, episode: i32) -> ActivePlayback {
        ActivePlayback {
            key: key(anime_id, episode),
            started_at: 0,
            last_seen_at: 0,
            missed_ticks: 0,
        }
    }

    fn ended(anime_id: i64, episode: i32) -> EndedPlayback {
        EndedPlayback {
            anime_id,
            episode,
            file_key: String::new(),
            watched_secs: 1800,
        }
    }

    #[test]
    fn a_playlist_advance_supersedes_the_session_it_ended() {
        assert!(superseded_by(&ended(1, 5), Some(&active(1, 6))));
        assert!(
            superseded_by(&ended(1, 5), Some(&active(1, 9))),
            "a jump further ahead in the same show is still an advance"
        );
    }

    #[test]
    fn playback_stopping_is_not_superseded() {
        assert!(!superseded_by(&ended(1, 5), None));
    }

    #[test]
    fn switching_to_another_anime_is_not_superseded() {
        assert!(!superseded_by(&ended(1, 5), Some(&active(2, 6))));
        assert!(!superseded_by(&ended(1, 5), Some(&active(2, 1))));
    }

    #[test]
    fn going_back_to_an_earlier_episode_is_not_superseded() {
        assert!(!superseded_by(&ended(1, 5), Some(&active(1, 4))));
        assert!(
            !superseded_by(&ended(1, 5), Some(&active(1, 5))),
            "the same episode again is a replay, not an advance"
        );
    }

    #[test]
    fn one_missed_tick_within_grace_keeps_the_session() {
        let mut session = None;
        advance_session(&mut session, playing(1, 5), 100, 2);
        assert_eq!(
            advance_session(&mut session, Observation::Unidentified, 102, 2),
            None
        );
        assert_eq!(
            advance_session(&mut session, Observation::Unidentified, 104, 2),
            None
        );
        assert!(session.is_some(), "two misses is still within a grace of 2");
    }

    #[test]
    fn misses_beyond_grace_end_the_session_excluding_grace_time() {
        let mut session = None;
        advance_session(&mut session, playing(1, 5), 100, 2);
        advance_session(&mut session, playing(1, 5), 400, 2);
        advance_session(&mut session, Observation::Unidentified, 402, 2);
        advance_session(&mut session, Observation::Unidentified, 404, 2);
        let ended = advance_session(&mut session, Observation::Unidentified, 406, 2)
            .expect("grace exhausted");
        assert_eq!(ended.episode, 5);
        assert_eq!(
            ended.watched_secs, 300,
            "grace ticks must not inflate the watched time"
        );
        assert!(session.is_none(), "session is cleared once it ends");
    }

    #[test]
    fn a_closed_player_ends_the_session_without_serving_out_the_grace() {
        // The whole point of the distinction: grace exists to ride out a player
        // that is running but momentarily unreadable. A player that has exited
        // will never become readable again, so making the user wait three ticks
        // for the Up Next prompt is pure latency.
        let mut session = None;
        advance_session(&mut session, playing(1, 5), 100, 2);
        advance_session(&mut session, playing(1, 5), 400, 2);
        let ended = advance_session(&mut session, Observation::NoPlayer, 402, 2)
            .expect("the player is gone, so the session ends on this very tick");
        assert_eq!(ended.episode, 5);
        assert_eq!(
            ended.watched_secs, 300,
            "watched time still stops at the last tick the episode was seen"
        );
        assert!(session.is_none(), "session is cleared once it ends");
    }

    #[test]
    fn a_closed_player_ends_a_session_already_inside_its_grace_window() {
        // A seek that hid the title, then the player closed. The pending misses
        // must not delay the end any further.
        let mut session = None;
        advance_session(&mut session, playing(1, 5), 100, 2);
        advance_session(&mut session, playing(1, 5), 400, 2);
        advance_session(&mut session, Observation::Unidentified, 402, 2);
        let ended = advance_session(&mut session, Observation::NoPlayer, 404, 2)
            .expect("ends as soon as the player is known to be gone");
        assert_eq!(ended.watched_secs, 300);
    }

    #[test]
    fn nothing_observed_without_a_session_is_a_no_op() {
        let mut session = None;
        assert_eq!(
            advance_session(&mut session, Observation::Unidentified, 100, 2),
            None
        );
        assert!(session.is_none());
        assert_eq!(
            advance_session(&mut session, Observation::NoPlayer, 100, 2),
            None
        );
        assert!(session.is_none());
    }

    #[test]
    fn zero_grace_ends_the_session_on_the_first_miss() {
        let mut session = None;
        advance_session(&mut session, playing(1, 5), 100, 0);
        advance_session(&mut session, playing(1, 5), 700, 0);
        let ended = advance_session(&mut session, Observation::Unidentified, 702, 0)
            .expect("ends immediately");
        assert_eq!(ended.watched_secs, 600);
    }

    #[test]
    fn min_watch_gate_compares_against_minutes() {
        assert!(!passes_min_watch(299, 5));
        assert!(passes_min_watch(300, 5));
        assert!(passes_min_watch(0, 0), "zero minutes always prompts");
    }
}

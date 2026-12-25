use std::sync::atomic::Ordering;
use std::time::Duration;

use tokio::sync::watch;

use crate::engine::events::EngineEvent;
use crate::engine::player_registry::builtin_player_registry;
use crate::engine::runtime::EngineState;
use crate::engine::scanner::{scan_active_players, ScanResult, ScannerConfig};
use crate::engine::session::{
    advance_session, passes_min_watch, pick_player, process_scan_result, superseded_by, watched_long_enough,
    ActivePlayback, EndedPlayback, Observation, SessionKey,
};

/// Consecutive *unidentified* scans tolerated before a session is treated as
/// ended: the session ends on the third straight miss, ~6s at the 2s tick,
/// enough to ride out a tick or two where the player is running but could not be
/// recognised.
///
/// This does not apply when the player has actually exited — see
/// [`Observation::NoPlayer`], which ends the session on the spot so the Up Next
/// prompt lands within one tick of the player window closing rather than ~9s
/// later.
const GRACE_TICKS: u8 = 2;

/// Tauri event telling the frontend there is something worth draining right
/// now. Must match the name the frontend listens on (`src/lib/api.ts`).
const ENGINE_EVENTS_READY: &str = "engine-events-ready";

/// Fallback when `up_next_min_watch_minutes` is unset or unparseable.
const DEFAULT_MIN_WATCH_MINUTES: i64 = 5;

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Minutes a session must last before it is worth an Up Next prompt. `0` always
/// prompts. A missing setting falls back to the default silently — existing
/// installs have no row — but an unreadable or malformed one is logged, because
/// silently reverting to 5 minutes is otherwise indistinguishable from working.
pub(crate) async fn min_watch_minutes(state: &EngineState) -> i64 {
    let raw = match state.storage.get_setting("up_next_min_watch_minutes").await {
        Ok(Some(raw)) => raw,
        Ok(None) => return DEFAULT_MIN_WATCH_MINUTES,
        Err(e) => {
            tracing::warn!(
                "could not read up_next_min_watch_minutes ({e}); \
                 using {DEFAULT_MIN_WATCH_MINUTES} minutes"
            );
            return DEFAULT_MIN_WATCH_MINUTES;
        }
    };
    match serde_json::from_str::<i64>(&raw) {
        Ok(minutes) => minutes,
        Err(e) => {
            tracing::warn!(
                "up_next_min_watch_minutes is not a number ({raw:?}: {e}); \
                 using {DEFAULT_MIN_WATCH_MINUTES} minutes"
            );
            DEFAULT_MIN_WATCH_MINUTES
        }
    }
}

/// End an open session without telling anyone. Used when the user pauses
/// tracking or the loop shuts down: the session must not survive to go stale,
/// but neither is an Up Next prompt wanted — pausing means "stop bothering me",
/// the same reading `notify_progress` and `mark_episode_watched_inner` take of
/// the pause flag before they notify.
fn close_session_silently(session: &mut Option<ActivePlayback>) {
    *session = None;
}

pub(crate) async fn publish_playback_ended(state: &EngineState, ended: EndedPlayback) {
    if crate::engine::now_tracking::was_replaced(state, ended.anime_id) {
        return;
    }
    if !passes_min_watch(ended.watched_secs, min_watch_minutes(state).await) {
        return;
    }
    state.events.publish(EngineEvent::PlaybackEnded {
        anime_id: ended.anime_id,
        episode: ended.episode,
        file_key: ended.file_key,
        watched_secs: ended.watched_secs,
    });
    // Nudge the frontend to drain now instead of waiting out its poll timer,
    // which would otherwise add up to another 3s before the Up Next prompt.
    // The signal carries no payload: the event still travels over the existing
    // drain command, so there is exactly one delivery path and no chance of a
    // prompt being raised twice.
    if let Some(app) = &state.app_handle {
        use tauri::Emitter;
        let _ = app.emit(ENGINE_EVENTS_READY, ());
    }
}

/// Reset tracking state when the loop that owns `generation` ends — unless a
/// newer loop has been started since, whose state must be left alone.
pub fn finish_tracking_loop(state: &EngineState, generation: u64) {
    let mut ctrl = match state.tracking.lock() {
        Ok(ctrl) => ctrl,
        Err(poisoned) => poisoned.into_inner(),
    };
    if ctrl.generation != generation {
        return;
    }
    ctrl.active = false;
    ctrl.watching = None;
    ctrl.cancel_tx = None;
}

/// Runs [`finish_tracking_loop`] when dropped, so the state is reset however
/// the loop ends — cancelled, or unwound by a panic mid-tick.
pub struct TrackingLoopGuard {
    state: EngineState,
    generation: u64,
}

impl TrackingLoopGuard {
    pub fn new(state: EngineState, generation: u64) -> Self {
        Self { state, generation }
    }
}

impl Drop for TrackingLoopGuard {
    fn drop(&mut self) {
        finish_tracking_loop(&self.state, self.generation);
    }
}

/// One tick's worth of [`process_scan_result`], recording the episode only once
/// the open session shows it has been playing for long enough.
async fn process_tick(
    state: &EngineState,
    result: ScanResult,
    session: Option<&ActivePlayback>,
    now: i64,
) -> anyhow::Result<Option<SessionKey>> {
    // Recording puts an unlisted show on the list, so that waits for a yes.
    // The session is the only show that can be recorded in this tick.
    let ask = match session {
        Some(s) => crate::engine::now_tracking::must_ask_first(state, s.key.anime_id).await,
        None => false,
    };
    process_scan_result(state, result, |key| !ask && watched_long_enough(session, key, now)).await
}

pub async fn run_tracking_loop(
    state: EngineState,
    interval_ms: u64,
    cancel: watch::Receiver<bool>,
    generation: u64,
) {
    let _guard = TrackingLoopGuard::new(state.clone(), generation);
    let config = ScannerConfig {
        known_players: builtin_player_registry(),
    };
    let mut session: Option<ActivePlayback> = None;

    loop {
        if *cancel.borrow() {
            break;
        }

        if state.tracking_paused.load(Ordering::Relaxed) {
            // Pausing ends any open session immediately — no grace, because the
            // scanner deliberately stops looking — and without a prompt: the
            // episode is probably still playing, the user just wants quiet.
            close_session_silently(&mut session);
            tokio::time::sleep(Duration::from_millis(500)).await;
            continue;
        }

        let config_clone = config.clone();
        // `unwrap_or_default` on a panicked scan yields `enumerated: false`,
        // i.e. "we cannot tell" — never a false report that the player closed.
        let scan = tokio::task::spawn_blocking(move || scan_active_players(&config_clone))
            .await
            .unwrap_or_default();

        // Update watching status — lock scope must not span .await
        let picked = pick_player(&state, &scan.players, session.as_ref()).await;
        let observed: Observation = if let Some(result) = scan.players.get(picked) {
            let processed = process_tick(&state, result.clone(), session.as_ref(), unix_now()).await;
            let identified = match &processed {
                Ok(Some(key)) => Some(key),
                _ => None,
            };

            // Publish what is playing once per tick, after identification, so
            // `anime_id` never flickers to null between ticks. The lock scope
            // must not span an .await.
            {
                let mut ctrl = state.tracking.lock().unwrap();
                if ctrl.generation == generation {
                    ctrl.watching = Some(crate::engine::runtime::ActivePlaybackPub {
                        player_name: result.player_name.clone(),
                        file_path: result.file_path.clone(),
                        window_title: result.window_title.clone(),
                        episode_guess: identified.map(|k| k.episode).or_else(|| {
                            crate::engine::session::guess_episode(
                                result.file_path.as_deref(),
                                result.window_title.as_deref(),
                            )
                        }),
                        anime_id: identified.map(|k| k.anime_id),
                    });
                }
            }

            match processed {
                Ok(Some(key)) => Observation::Playing(key),
                // A player is on screen but this tick could not place it in the
                // library — grace applies, the session waits it out.
                Ok(None) => Observation::Unidentified,
                Err(e) => {
                    tracing::warn!("session error: {e}");
                    Observation::Unidentified
                }
            }
        } else {
            let mut ctrl = state.tracking.lock().unwrap();
            if ctrl.generation == generation {
                ctrl.watching = None;
            }
            if scan.enumerated {
                Observation::NoPlayer
            } else {
                // The process list could not be read. That proves nothing about
                // the player, so fall back to grace rather than ending a session
                // that may still be running.
                Observation::Unidentified
            }
        };

        if let Some(ended) = advance_session(&mut session, observed, unix_now(), GRACE_TICKS) {
            // When a player advances itself through a playlist, one tick sees
            // episode 5 and the next sees episode 6: the session for 5 ends and
            // the session for 6 opens in the same call. Prompting for 6 while 6
            // is on screen would be noise, so let the new session speak for it.
            if !superseded_by(&ended, session.as_ref()) {
                publish_playback_ended(&state, ended).await;
            }
        }

        tokio::time::sleep(Duration::from_millis(interval_ms)).await;
    }

    // Cleanup — the loop is being cancelled (app shutdown, or tracking switched
    // off in Settings). Drop the session so it cannot go stale, silently: the
    // user turned tracking off, they did not finish an episode. `_guard` then
    // resets the tracking state for this generation.
    close_session_silently(&mut session);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::set_setting_inner;
    use crate::engine::runtime::fresh_test_state;

    #[tokio::test]
    async fn track_nothing_when_no_active_players() {
        let state = fresh_test_state().await;
        // With no active media players, run_tracking_loop would just loop
        // until cancelled. Here we just verify the state is valid.
        let ctrl = state.tracking.lock().unwrap();
        assert!(!ctrl.active);
        assert!(ctrl.watching.is_none());
    }

    fn ended(watched_secs: i64) -> EndedPlayback {
        EndedPlayback {
            anime_id: 1,
            episode: 5,
            file_key: "Cowboy Bebop - 05".to_string(),
            watched_secs,
        }
    }

    #[tokio::test]
    async fn min_watch_minutes_defaults_when_no_setting_row_exists() {
        // Existing installs have no row; the 5-minute default must still apply.
        let state = fresh_test_state().await;
        assert_eq!(min_watch_minutes(&state).await, DEFAULT_MIN_WATCH_MINUTES);
    }

    #[tokio::test]
    async fn min_watch_minutes_reads_back_what_settings_wrote() {
        // The cross-boundary contract: the Settings view writes a JSON number
        // through set_setting_inner, and the tracker parses it as an i64. If
        // those two ever disagree the parse fails and the threshold silently
        // reverts to 5 minutes.
        let state = fresh_test_state().await;
        set_setting_inner("up_next_min_watch_minutes", serde_json::json!(12), &state)
            .await
            .unwrap();
        assert_eq!(min_watch_minutes(&state).await, 12);
    }

    #[tokio::test]
    async fn min_watch_minutes_reads_back_a_zero() {
        let state = fresh_test_state().await;
        set_setting_inner("up_next_min_watch_minutes", serde_json::json!(0), &state)
            .await
            .unwrap();
        assert_eq!(
            min_watch_minutes(&state).await,
            0,
            "0 must survive the round trip — it means always prompt"
        );
    }

    #[tokio::test]
    async fn min_watch_minutes_falls_back_when_the_row_is_malformed() {
        let state = fresh_test_state().await;
        set_setting_inner(
            "up_next_min_watch_minutes",
            serde_json::json!("ten-ish"),
            &state,
        )
        .await
        .unwrap();
        assert_eq!(min_watch_minutes(&state).await, DEFAULT_MIN_WATCH_MINUTES);
    }

    #[tokio::test]
    async fn a_session_below_the_threshold_publishes_nothing() {
        let state = fresh_test_state().await;
        set_setting_inner("up_next_min_watch_minutes", serde_json::json!(5), &state)
            .await
            .unwrap();

        publish_playback_ended(&state, ended(299)).await;

        assert!(
            state.events.drain().is_empty(),
            "a session shorter than the configured minimum must not prompt"
        );
    }

    #[tokio::test]
    async fn a_session_past_the_threshold_publishes_exactly_one_event() {
        let state = fresh_test_state().await;
        set_setting_inner("up_next_min_watch_minutes", serde_json::json!(5), &state)
            .await
            .unwrap();

        publish_playback_ended(&state, ended(300)).await;

        let events = state.events.drain();
        assert_eq!(events.len(), 1, "exactly one PlaybackEnded");
        match &events[0] {
            EngineEvent::PlaybackEnded {
                anime_id,
                episode,
                file_key,
                watched_secs,
            } => {
                assert_eq!(*anime_id, 1);
                assert_eq!(*episode, 5);
                assert_eq!(file_key, "Cowboy Bebop - 05");
                assert_eq!(*watched_secs, 300);
            }
            other => panic!("expected PlaybackEnded, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_default_threshold_gates_a_short_session_without_a_setting_row() {
        let state = fresh_test_state().await;

        publish_playback_ended(&state, ended(299)).await;
        assert!(
            state.events.drain().is_empty(),
            "under the 5-minute default"
        );

        publish_playback_ended(&state, ended(301)).await;
        assert_eq!(state.events.drain().len(), 1, "over the 5-minute default");
    }

    #[test]
    fn closing_silently_drops_the_session_without_an_ended_playback() {
        let mut session = Some(ActivePlayback {
            key: SessionKey {
                anime_id: 1,
                episode: 5,
                file_key: "Cowboy Bebop - 05".to_string(),
            },
            started_at: 100,
            last_seen_at: 1300,
            missed_ticks: 0,
        });

        close_session_silently(&mut session);

        assert!(
            session.is_none(),
            "the session is closed so it cannot go stale"
        );
    }

    #[tokio::test]
    async fn an_episode_counts_only_after_it_has_played_for_two_minutes() {
        let state = fresh_test_state().await;
        state.storage.insert_minimal_anime(1, "Cowboy Bebop").await.unwrap();
        state.storage.upsert_list_entry_progress(1, "watching", 0, 1).await.unwrap();
        let mut session = None;
        for (now, expected) in [(1000, Some(0)), (1119, Some(0)), (1120, Some(3))] {
            let scan = ScanResult {
                player_name: "mpv.exe".to_string(),
                file_path: None,
                window_title: Some("Cowboy Bebop - 03".to_string()),
                detected_at_unix: now,
            };
            let key = process_tick(&state, scan, session.as_ref(), now).await.unwrap().unwrap();
            advance_session(&mut session, Observation::Playing(key), now, GRACE_TICKS);
            let progress = state.storage.get_list_entry(1).await.unwrap().map(|e| e.watched_episodes);
            assert_eq!(progress, expected, "{}s in", now - 1000);
        }
    }

    #[tokio::test]
    async fn a_show_not_on_the_list_is_never_added_without_asking() {
        let state = fresh_test_state().await;
        state.storage.insert_minimal_anime(1, "Cowboy Bebop").await.unwrap();
        let mut session = None;
        let play = |now| ScanResult {
            player_name: "mpv.exe".to_string(),
            file_path: None,
            window_title: Some("Cowboy Bebop - 03".to_string()),
            detected_at_unix: now,
        };
        for now in [1000, 1200] {
            let key = process_tick(&state, play(now), session.as_ref(), now).await.unwrap().unwrap();
            advance_session(&mut session, Observation::Playing(key), now, GRACE_TICKS);
        }
        assert!(state.storage.get_list_entry(1).await.unwrap().is_none());

        // With the question turned off, playing it adds it, as before.
        set_setting_inner("ask_to_add_enabled", serde_json::json!(false), &state).await.unwrap();
        process_tick(&state, play(1300), session.as_ref(), 1300).await.unwrap();
        assert_eq!(state.storage.get_list_entry(1).await.unwrap().unwrap().watched_episodes, 3);
    }

    #[tokio::test]
    async fn time_on_one_episode_does_not_count_towards_the_next() {
        let key = |episode| SessionKey { anime_id: 1, episode, file_key: String::new() };
        let mut session = None;
        advance_session(&mut session, Observation::Playing(key(5)), 1000, GRACE_TICKS);
        assert!(watched_long_enough(session.as_ref(), &key(5), 2000));
        assert!(!watched_long_enough(session.as_ref(), &key(6), 2000));
    }
}

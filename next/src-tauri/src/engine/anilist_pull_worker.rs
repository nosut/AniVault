//! Reads the AniList list on a timer, so changes made on the website or by
//! another app show up without pressing Import Library.

use std::time::Duration;

use crate::engine::events::EngineEvent;
use crate::engine::problems::area;
use crate::engine::runtime::EngineState;
use crate::engine::sonarr_sync_worker::read_i64;

/// Setting holding the minutes between automatic checks; 0 turns them off.
pub const AUTO_PULL_MINUTES_KEY: &str = "anilist.auto_pull_minutes";
pub const DEFAULT_AUTO_PULL_MINUTES: i64 = 60;

/// When to check again after a check at `now`.
/// A failure is usually a network that isn't up yet, so it doesn't wait out the
/// whole interval.
pub fn next_check_at(interval_minutes: i64, now: i64, ok: bool) -> i64 {
    let interval = interval_minutes * 60;
    now + if ok { interval } else { interval.min(300) }
}

/// Check AniList if it is connected and a check is due. Returns the time and
/// success of the attempt when it made one.
async fn run_if_due(state: &EngineState, last: Option<(i64, bool)>) -> Option<(i64, bool)> {
    let interval = read_i64(state, AUTO_PULL_MINUTES_KEY).await.unwrap_or(DEFAULT_AUTO_PULL_MINUTES);
    // A rejected login has its own notice asking to reconnect.
    let connected = crate::engine::anilist::auth::is_connected(&state.storage).await.unwrap_or(false);
    if interval <= 0 || !connected {
        state.problems.resolve(area::ANILIST_PULL);
        return None;
    }
    let now = crate::commands::unix_now_inner().ok()?;
    if last.is_some_and(|(at, ok)| now < next_check_at(interval, at, ok)) {
        return None;
    }
    let result = crate::commands::pull_anilist_library(state).await;
    let ok = result.is_ok();
    match result {
        Ok(report) => {
            state.problems.resolve(area::ANILIST_PULL);
            if report.merged > 0 {
                state.events.publish(EngineEvent::ListChanged {});
            }
        }
        Err(e) => state.problems.report(
            area::ANILIST_PULL,
            "AniList couldn't be checked, so changes made there may not show in AniVault yet.",
            e,
        ),
    }
    Some((now, ok))
}

pub fn spawn_anilist_pull_worker(state: &EngineState) -> tauri::async_runtime::JoinHandle<()> {
    crate::engine::runtime::spawn_supervised(state, "The automatic AniList check", move |state| async move {
        // Let startup, tracking and the first library scan settle first.
        tokio::time::sleep(Duration::from_secs(60)).await;
        let mut last = None;
        loop {
            if let Some(at) = run_if_due(&state, last).await {
                last = Some(at);
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
    })
}

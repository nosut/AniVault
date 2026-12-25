//! "New episode ready": tells the user when a scan finds the next unwatched
//! episode of a show they are watching.

use std::collections::BTreeMap;

use crate::engine::runtime::EngineState;

/// Off only when this setting is `false`.
const ENABLED_KEY: &str = "new_episode_notification_enabled";
/// The last episode announced per show, so a file replaced by a better
/// version isn't announced again.
const ANNOUNCED_KEY: &str = "new_episodes.announced";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyEpisode {
    pub anime_id: i64,
    pub title: String,
    pub episode: i32,
}

/// Which of `new_files` are the next episode of a show on Watching, leaving
/// out those announced before.
pub async fn newly_ready(state: &EngineState, new_files: &[String]) -> anyhow::Result<Vec<ReadyEpisode>> {
    let storage = &state.storage;
    let mut announced: BTreeMap<i64, i32> = storage
        .get_setting(ANNOUNCED_KEY)
        .await?
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let mut ready = Vec::new();
    for file in new_files {
        let Some(row) = storage.get_file_index(file).await? else { continue };
        let (Some(anime_id), Some(episode)) = (row.anime_id, row.episode) else { continue };
        let Some(entry) = storage.get_list_entry(anime_id).await? else { continue };
        if entry.status != "watching"
            || episode != entry.watched_episodes + 1
            || announced.insert(anime_id, episode) == Some(episode)
        {
            continue;
        }
        let titles = storage.anime_detail(anime_id).await?.titles_json;
        ready.push(ReadyEpisode {
            anime_id,
            title: crate::engine::sonarr::coverage::display_title(&titles),
            episode,
        });
    }
    if !ready.is_empty() {
        let now = crate::commands::unix_now_inner()?;
        storage.set_setting(ANNOUNCED_KEY, &serde_json::to_string(&announced)?, now).await?;
    }
    Ok(ready)
}

/// Heading and text of the one notification for everything a scan found.
pub fn announcement(ready: &[ReadyEpisode]) -> Option<(String, String)> {
    const NAMED: usize = 3;
    match ready {
        [] => None,
        [one] => Some(("New episode ready".into(), format!("{}, episode {}", one.title, one.episode))),
        many => {
            let mut names = many.iter().take(NAMED).map(|r| r.title.as_str()).collect::<Vec<_>>().join(", ");
            if many.len() > NAMED {
                names.push_str(&format!(" and {} more", many.len() - NAMED));
            }
            Some((format!("{} new episodes ready", many.len()), names))
        }
    }
}

/// Announce what an automatic scan found, if the user wants to hear about it.
pub async fn announce(state: &EngineState, new_files: &[String]) {
    if new_files.is_empty() {
        return;
    }
    if matches!(state.storage.get_setting(ENABLED_KEY).await, Ok(Some(v)) if v == "false") {
        return;
    }
    let ready = match newly_ready(state, new_files).await {
        Ok(r) => r,
        Err(e) => return tracing::warn!("checking for new episodes failed: {e}"),
    };
    let (Some((heading, body)), Some(app)) = (announcement(&ready), &state.app_handle) else { return };
    use tauri_plugin_notification::NotificationExt;
    if let Err(e) = app.notification().builder().title(heading).body(body).show() {
        tracing::warn!("new episode notification failed: {e}");
    }
}

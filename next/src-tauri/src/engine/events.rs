use crate::engine::models::{AnimeId, EpisodeNumber, ServiceId};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MatchCandidate {
    pub anime_id: AnimeId,
    pub title: String,
    pub confidence: u8,
    pub match_source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MediaDetected {
    pub player_name: String,
    pub file_path: Option<String>,
    pub window_title: Option<String>,
    pub detected_at_unix: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AnimeIdentified {
    pub anime_id: AnimeId,
    pub episode: EpisodeNumber,
    pub confidence: u8,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EngineEvent {
    MediaDetected(MediaDetected),
    AnimeIdentified(AnimeIdentified),
    PlaybackDetected {
        player_name: String,
        file_path: Option<String>,
        window_title: Option<String>,
        episode_guess: Option<EpisodeNumber>,
        candidates: Vec<MatchCandidate>,
        detected_at_unix: i64,
    },
    ProgressAdvanced {
        anime_id: AnimeId,
        old_episode: EpisodeNumber,
        new_episode: EpisodeNumber,
        source: String,
    },
    /// Playback of an identified library episode stopped being detected — the
    /// player closed or moved on to another file. Published only once the
    /// session outlasted the configured minimum watch time; the Up Next prompt
    /// is driven off this, not off `ProgressAdvanced`.
    PlaybackEnded {
        anime_id: AnimeId,
        episode: EpisodeNumber,
        file_key: String,
        watched_secs: i64,
    },
    SyncQueued {
        service: ServiceId,
        anime_id: AnimeId,
    },
    SyncFailed {
        service: ServiceId,
        anime_id: AnimeId,
        message: String,
    },
    /// A show's list status changed, by the user or by the engine itself
    /// (auto-complete at the last episode, playback resuming a dropped show).
    /// AniList imports and migrations do not publish this. The UI raises the
    /// drop-cleanup and resume prompts from it.
    StatusChanged {
        anime_id: AnimeId,
        title: String,
        from: Option<String>,
        to: String,
    },
    /// An automatic scan (watcher or timer) changed the file index — the UI
    /// should refresh library/file views. Not emitted for manual scans, which
    /// already return their report to the caller.
    LibraryUpdated {
        indexed: i64,
        removed: i64,
    },
    /// List entries changed behind the views' backs (the automatic AniList
    /// check, a corrected show): anything showing progress should reload.
    ListChanged {},
    /// The automatic Sonarr check re-imported the series. Views showing Sonarr
    /// state (monitoring, files on disk, mappings) should refresh.
    SonarrSynced {
        imported: i64,
        auto_mapped: i64,
        unmapped: i64,
    },
}

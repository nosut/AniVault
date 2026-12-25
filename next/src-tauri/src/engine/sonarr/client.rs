use reqwest::header::{HeaderMap, HeaderValue};

#[derive(Debug, Clone)]
pub struct SonarrClient {
    pub url: String,
    pub api_key: String,
    http: reqwest::Client,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SonarrSystemStatus {
    pub version: Option<String>,
    pub app_name: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SonarrSeriesRaw {
    pub id: i64,
    pub title: String,
    #[serde(rename = "seasonCount")]
    pub season_count: Option<i32>,
    #[serde(default)]
    pub seasons: Vec<SonarrSeasonRaw>,
    pub monitored: bool,
    #[serde(rename = "nextAiring")]
    pub next_airing: Option<String>,
    pub path: Option<String>,
    #[serde(default)]
    pub images: Vec<SonarrImageRaw>,
    pub overview: Option<String>,
    pub network: Option<String>,
    pub status: Option<String>,
    pub added: Option<String>,
    #[serde(default)]
    pub statistics: Option<SonarrStatisticsRaw>,
    #[serde(default)]
    pub tags: Vec<i64>,
    #[serde(rename = "tvdbId", default)]
    pub tvdb_id: Option<i64>,
    #[serde(rename = "alternateTitles", default)]
    pub alternate_titles: Vec<SonarrAlternateTitle>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SonarrTag {
    pub id: i64,
    pub label: String,
}

/// A tag from Sonarr's `/api/v3/tag/detail`, which also lists what uses it.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct SonarrTagDetail {
    pub id: i64,
    pub label: String,
    #[serde(rename = "seriesIds", default)]
    pub series_ids: Vec<i64>,
}

/// A Sonarr tag as offered in the import filter.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SonarrTagOption {
    pub id: i64,
    pub label: String,
    pub series_count: usize,
}

/// Tag options sorted by label (case-insensitive), with how many series carry each.
pub fn tag_options(details: Vec<SonarrTagDetail>) -> Vec<SonarrTagOption> {
    let mut options: Vec<SonarrTagOption> = details
        .into_iter()
        .map(|d| SonarrTagOption {
            id: d.id,
            series_count: d.series_ids.len(),
            label: d.label,
        })
        .collect();
    options.sort_by_key(|o| o.label.to_lowercase());
    options
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SonarrAlternateTitle {
    pub title: String,
}

/// An import list from `/api/v3/importlist`; only the fields a new series copies.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SonarrImportList {
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub implementation: String,
    pub root_folder_path: Option<String>,
    pub quality_profile_id: Option<i64>,
    pub series_type: Option<String>,
    pub season_folder: Option<bool>,
    pub should_monitor: Option<String>,
    pub monitor_new_items: Option<String>,
    #[serde(default)]
    pub tags: Vec<i64>,
}

/// The AniList import list, whose settings new series copy.
pub fn pick_anilist_import_list(lists: &[SonarrImportList]) -> Option<&SonarrImportList> {
    lists
        .iter()
        .find(|l| l.implementation.to_lowercase().contains("anilist"))
}

/// A series from `/api/v3/series/lookup`. `id > 0` means Sonarr already has it.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SonarrLookupSeries {
    #[serde(default)]
    pub id: Option<i64>,
    pub title: String,
    pub year: Option<i32>,
    pub tvdb_id: Option<i64>,
    pub season_count: Option<i32>,
    pub overview: Option<String>,
    #[serde(default)]
    pub images: Vec<SonarrImageRaw>,
    #[serde(default)]
    pub seasons: Vec<serde_json::Value>,
}

/// A lookup result offered in the Add dialog.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SonarrCandidate {
    pub tvdb_id: i64,
    pub title: String,
    pub year: Option<i32>,
    pub season_count: i32,
    pub poster_url: Option<String>,
    pub overview: Option<String>,
    pub in_sonarr: bool,
    pub sonarr_id: Option<i64>,
}

/// Lookup results as dialog candidates: TVDB-less results dropped, duplicates
/// (same `tvdbId`) collapsed to the first, input order kept, capped at `limit`.
pub fn lookup_candidates(results: Vec<SonarrLookupSeries>, limit: usize) -> Vec<SonarrCandidate> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for r in results {
        let Some(tvdb_id) = r.tvdb_id else { continue };
        if !seen.insert(tvdb_id) {
            continue;
        }
        let sonarr_id = r.id.filter(|&id| id > 0);
        let poster_url = r
            .images
            .iter()
            .find(|i| i.cover_type.as_deref() == Some("poster"))
            .and_then(|i| i.remote_url.clone());
        out.push(SonarrCandidate {
            tvdb_id,
            title: r.title,
            year: r.year,
            season_count: r.season_count.unwrap_or(r.seasons.len() as i32),
            poster_url,
            overview: r.overview,
            in_sonarr: sonarr_id.is_some(),
            sonarr_id,
        });
        if out.len() == limit {
            break;
        }
    }
    out
}

/// Run `lookup` for each search term in order and collect the unique
/// candidates, in the order found. A term that fails is logged and skipped;
/// the search fails only when every term failed. Every term is tried: the
/// right series often comes from a later term.
pub async fn lookup_across_terms<F, Fut>(terms: &[String], mut lookup: F) -> anyhow::Result<Vec<SonarrCandidate>>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<Vec<SonarrLookupSeries>>>,
{
    let mut results = Vec::new();
    let mut last_error = None;
    let mut any_ok = false;
    for term in terms {
        match lookup(term.clone()).await {
            Ok(found) => {
                any_ok = true;
                results.extend(found);
            }
            Err(e) => {
                tracing::warn!("Sonarr lookup for {term:?} failed: {e}");
                last_error = Some(e);
            }
        }
    }
    match last_error {
        Some(e) if !any_ok => Err(e),
        _ => Ok(lookup_candidates(results, usize::MAX)),
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SonarrSeasonRaw {
    #[serde(default)]
    pub statistics: Option<SonarrStatisticsRaw>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SonarrStatisticsRaw {
    #[serde(rename = "episodeCount")]
    #[serde(default)]
    pub episode_count: i32,
    #[serde(rename = "episodeFileCount")]
    #[serde(default)]
    pub episode_file_count: i32,
    #[serde(rename = "totalEpisodeCount")]
    #[serde(default)]
    pub total_episode_count: i32,
    #[serde(rename = "nextAiring")]
    pub next_airing: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SonarrImageRaw {
    #[serde(rename = "coverType")]
    pub cover_type: Option<String>,
    #[serde(rename = "remoteUrl")]
    pub remote_url: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SonarrCalendarSeries {
    pub id: Option<i64>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SonarrCalendarEntry {
    pub title: Option<String>,
    #[serde(rename = "seriesId")]
    pub series_id: Option<i64>,
    pub series: Option<SonarrCalendarSeries>,
    #[serde(rename = "seasonNumber")]
    pub season_number: Option<i32>,
    #[serde(rename = "episodeNumber")]
    pub episode_number: Option<i32>,
    #[serde(rename = "airDate")]
    pub air_date: Option<String>,
    #[serde(rename = "airDateUtc")]
    pub air_date_utc: Option<String>,
    #[serde(rename = "hasFile")]
    pub has_file: Option<bool>,
    pub id: Option<i64>,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SonarrQueueItem {
    pub series_id: Option<i64>,
    pub episode_id: Option<i64>,
    /// The same fields as a calendar entry.
    pub episode: Option<SonarrCalendarEntry>,
    #[serde(default)]
    pub size: f64,
    #[serde(default)]
    pub sizeleft: f64,
    pub timeleft: Option<String>,
    pub status: Option<String>,
    pub tracked_download_state: Option<String>,
}

impl SonarrQueueItem {
    pub fn percent(&self) -> i32 {
        if self.size <= 0.0 {
            return 0;
        }
        ((1.0 - self.sizeleft / self.size) * 100.0).round().clamp(0.0, 100.0) as i32
    }

    /// `downloading`, `queued`, `paused`, `importing` or `attention` (Sonarr
    /// is stuck on it).
    pub fn state(&self) -> &'static str {
        match self.tracked_download_state.as_deref() {
            Some("importBlocked" | "importFailed" | "failedPending" | "failed") => return "attention",
            Some("importPending" | "importing" | "imported") => return "importing",
            _ => {}
        }
        match self.status.as_deref() {
            Some("failed" | "warning") => "attention",
            Some("completed") => "importing",
            Some("paused") => "paused",
            Some("queued" | "delay" | "downloadClientUnavailable") => "queued",
            _ => "downloading",
        }
    }

    /// Sonarr's "hh:mm:ss" or "d.hh:mm:ss".
    pub fn seconds_left(&self) -> Option<i64> {
        let raw = self.timeleft.as_deref()?;
        let (days, clock) = match raw.split_once('.') {
            Some((d, rest)) if rest.contains(':') => (d.parse::<i64>().ok()?, rest),
            _ => (0, raw),
        };
        let mut parts = clock.split(':').map(|p| p.split('.').next().unwrap_or(p).parse::<i64>());
        let (h, m, s) = (parts.next()?.ok()?, parts.next()?.ok()?, parts.next()?.ok()?);
        Some(days * 86_400 + h * 3600 + m * 60 + s)
    }
}

impl SonarrClient {
    pub fn new(url: String, api_key: String) -> Self {
        let url = url.trim_end_matches('/').to_string();
        Self {
            url,
            api_key,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .expect("failed to build reqwest client"),
        }
    }

    fn headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(&self.api_key) {
            headers.insert("X-Api-Key", value);
        }
        headers
    }

    pub async fn validate_connection(&self) -> anyhow::Result<SonarrSystemStatus> {
        let resp = self
            .http
            .get(format!("{}/api/v3/system/status", self.url))
            .headers(self.headers())
            .send()
            .await?;

        if resp.status().is_client_error() || resp.status().is_server_error() {
            let status = resp.status();
            return Err(anyhow::anyhow!("Sonarr returned HTTP {}", status));
        }

        let body: SonarrSystemStatus = resp.json().await?;
        Ok(body)
    }

    pub async fn fetch_series(&self) -> anyhow::Result<Vec<SonarrSeriesRaw>> {
        let resp = self
            .http
            .get(format!("{}/api/v3/series", self.url))
            .headers(self.headers())
            .send()
            .await?;

        if resp.status().is_client_error() || resp.status().is_server_error() {
            let status = resp.status();
            return Err(anyhow::anyhow!("Sonarr returned HTTP {}", status));
        }

        let body: Vec<SonarrSeriesRaw> = resp.json().await?;
        Ok(body)
    }

    /// Fetch the tag definitions (id → label) configured in Sonarr.
    pub async fn fetch_tags(&self) -> anyhow::Result<Vec<SonarrTag>> {
        let resp = self
            .http
            .get(format!("{}/api/v3/tag", self.url))
            .headers(self.headers())
            .send()
            .await?;
        if resp.status().is_client_error() || resp.status().is_server_error() {
            return Err(anyhow::anyhow!("Sonarr returned HTTP {}", resp.status()));
        }
        let body: Vec<SonarrTag> = resp.json().await?;
        Ok(body)
    }

    /// Fetch tags with the series that use them (`/api/v3/tag/detail`).
    pub async fn fetch_tag_details(&self) -> anyhow::Result<Vec<SonarrTagDetail>> {
        let resp = self
            .http
            .get(format!("{}/api/v3/tag/detail", self.url))
            .headers(self.headers())
            .send()
            .await?;
        if resp.status().is_client_error() || resp.status().is_server_error() {
            return Err(anyhow::anyhow!("Sonarr returned HTTP {}", resp.status()));
        }
        Ok(resp.json().await?)
    }

    /// Fetch upcoming calendar entries from Sonarr.
    /// start and end are ISO date strings like "2026-07-01"
    pub async fn fetch_calendar(&self, start: &str, end: &str) -> anyhow::Result<Vec<SonarrCalendarEntry>> {
        let url = format!("{}/api/v3/calendar?start={}&end={}&includeSeries=true", self.url, start, end);
        let resp = self.http.get(&url).headers(self.headers()).send().await?;
        if resp.status().is_client_error() || resp.status().is_server_error() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("Sonarr calendar HTTP {}: {}", status, body));
        }
        let body: Vec<SonarrCalendarEntry> = resp.json().await?;
        Ok(body)
    }

    /// All episodes of a series, for resolving an absolute episode number to a
    /// Sonarr episode id.
    pub async fn list_episodes(&self, series_id: i64) -> anyhow::Result<Vec<SonarrEpisode>> {
        let url = format!("{}/api/v3/episode?seriesId={}", self.url, series_id);
        let resp = self.http.get(&url).headers(self.headers()).send().await?;
        if resp.status().is_client_error() || resp.status().is_server_error() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("Sonarr episodes HTTP {}: {}", status, body));
        }
        Ok(resp.json().await?)
    }

    /// What Sonarr is downloading or importing right now.
    pub async fn fetch_queue(&self) -> anyhow::Result<Vec<SonarrQueueItem>> {
        #[derive(serde::Deserialize)]
        struct Page {
            #[serde(default)]
            records: Vec<SonarrQueueItem>,
        }
        let url = format!("{}/api/v3/queue?page=1&pageSize=200&includeEpisode=true", self.url);
        let resp = self.http.get(&url).headers(self.headers()).send().await?;
        if !resp.status().is_success() {
            anyhow::bail!("Sonarr queue HTTP {}", resp.status());
        }
        Ok(resp.json::<Page>().await?.records)
    }

    /// Ask Sonarr to search its indexers for the given episodes.
    pub async fn search_episodes(&self, episode_ids: &[i64]) -> anyhow::Result<()> {
        let url = format!("{}/api/v3/command", self.url);
        let resp = self
            .http
            .post(&url)
            .headers(self.headers())
            .json(&serde_json::json!({ "name": "EpisodeSearch", "episodeIds": episode_ids }))
            .send()
            .await?;
        if resp.status().is_client_error() || resp.status().is_server_error() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("Sonarr episode search HTTP {}: {}", status, body));
        }
        Ok(())
    }

    /// Ask Sonarr to search its indexers for every missing episode of a series.
    pub async fn search_series(&self, series_id: i64) -> anyhow::Result<()> {
        let url = format!("{}/api/v3/command", self.url);
        let resp = self
            .http
            .post(&url)
            .headers(self.headers())
            .json(&serde_json::json!({ "name": "SeriesSearch", "seriesId": series_id }))
            .send()
            .await?;
        if resp.status().is_client_error() || resp.status().is_server_error() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("Sonarr series search HTTP {}: {}", status, body));
        }
        Ok(())
    }

    /// Import lists configured in Sonarr.
    pub async fn fetch_import_lists(&self) -> anyhow::Result<Vec<SonarrImportList>> {
        let url = format!("{}/api/v3/importlist", self.url);
        let resp = self.http.get(&url).headers(self.headers()).send().await?;
        if resp.status().is_client_error() || resp.status().is_server_error() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("Sonarr import lists HTTP {}: {}", status, body));
        }
        Ok(resp.json().await?)
    }

    /// Search Sonarr's metadata source for series matching `term`.
    pub async fn lookup_series(&self, term: &str) -> anyhow::Result<Vec<SonarrLookupSeries>> {
        let url = format!("{}/api/v3/series/lookup", self.url);
        let resp = self
            .http
            .get(&url)
            .headers(self.headers())
            .query(&[("term", term)])
            .send()
            .await?;
        if resp.status().is_client_error() || resp.status().is_server_error() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("Sonarr lookup HTTP {}: {}", status, body));
        }
        Ok(resp.json().await?)
    }

    /// Add a series; returns its new Sonarr id. Sonarr's error text (e.g.
    /// "This series has already been added") is passed through.
    pub async fn add_series(&self, body: &serde_json::Value) -> anyhow::Result<i64> {
        let url = format!("{}/api/v3/series", self.url);
        let resp = self.http.post(&url).headers(self.headers()).json(body).send().await?;
        if resp.status().is_client_error() || resp.status().is_server_error() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("Sonarr add series HTTP {}: {}", status, body));
        }
        let created: serde_json::Value = resp.json().await?;
        created["id"]
            .as_i64()
            .ok_or_else(|| anyhow::anyhow!("Sonarr did not return the new series id"))
    }

    /// Turn monitoring of a series on or off. Sonarr's PUT takes the whole
    /// series resource, so fetch it, flip the flag, and send it back.
    pub async fn set_series_monitored(&self, series_id: i64, monitored: bool) -> anyhow::Result<()> {
        let url = format!("{}/api/v3/series/{}", self.url, series_id);
        let resp = self.http.get(&url).headers(self.headers()).send().await?;
        if resp.status().is_client_error() || resp.status().is_server_error() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("Sonarr series HTTP {}: {}", status, body));
        }
        let mut series: serde_json::Value = resp.json().await?;
        series["monitored"] = serde_json::Value::Bool(monitored);
        let resp = self
            .http
            .put(&url)
            .headers(self.headers())
            .json(&series)
            .send()
            .await?;
        if resp.status().is_client_error() || resp.status().is_server_error() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("Sonarr update series HTTP {}: {}", status, body));
        }
        Ok(())
    }

    /// Remove a series from Sonarr, optionally deleting its files on the
    /// Sonarr host too. A series Sonarr no longer has counts as removed.
    pub async fn delete_series(&self, series_id: i64, delete_files: bool) -> anyhow::Result<()> {
        let url = format!("{}/api/v3/series/{}", self.url, series_id);
        let resp = self
            .http
            .delete(&url)
            .headers(self.headers())
            .query(&[("deleteFiles", delete_files.to_string())])
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        if resp.status().is_client_error() || resp.status().is_server_error() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow::anyhow!("Sonarr delete series HTTP {}: {}", status, body));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
pub struct SonarrEpisode {
    pub id: i64,
    #[serde(rename = "seasonNumber")]
    pub season_number: i32,
    #[serde(rename = "episodeNumber")]
    pub episode_number: i32,
    #[serde(rename = "absoluteEpisodeNumber")]
    #[serde(default)]
    pub absolute_episode_number: Option<i32>,
    /// Local air date, `YYYY-MM-DD`.
    #[serde(rename = "airDate")]
    #[serde(default)]
    pub air_date: Option<String>,
    #[serde(rename = "airDateUtc")]
    #[serde(default)]
    pub air_date_utc: Option<String>,
}

/// When an AniList entry's first episode aired, to find where the entry starts
/// in a Sonarr series that also holds other entries (a 2nd cour, a sequel).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FirstAiring {
    /// AniList's airing time for episode 1, unix seconds.
    At(i64),
    /// AniList's start date, when it has no airing schedule.
    Date(chrono::NaiveDate),
}

/// The Sonarr episode that aired closest to `first`, within two days: a
/// regular episode, or a special TVDB numbers into the run (an "episode 0"
/// premiere). Ties go to regular episodes, then the earliest, so a double
/// premiere anchors on its first half.
pub fn anchor_episode(episodes: &[SonarrEpisode], first: FirstAiring) -> Option<&SonarrEpisode> {
    const WINDOW_SECS: i64 = 2 * 86_400;
    let distance = |e: &SonarrEpisode| -> Option<i64> {
        match first {
            FirstAiring::At(at) => {
                let utc = chrono::DateTime::parse_from_rfc3339(e.air_date_utc.as_deref()?).ok()?;
                Some((utc.timestamp() - at).abs())
            }
            FirstAiring::Date(day) => {
                let aired = chrono::NaiveDate::parse_from_str(e.air_date.as_deref()?, "%Y-%m-%d").ok()?;
                Some((aired - day).num_days().abs() * 86_400)
            }
        }
    };
    episodes
        .iter()
        .filter(|e| e.season_number > 0 || e.absolute_episode_number.is_some())
        .filter_map(|e| distance(e).filter(|&d| d <= WINDOW_SECS).map(|d| (d, e)))
        .min_by_key(|&(d, e)| (d, e.season_number == 0, e.season_number, e.episode_number))
        .map(|(_, e)| e)
}

/// Sonarr episode id for episode `target` of an entry that starts at `anchor`,
/// counted on through the regular episodes in season order. Counting by
/// position rather than absolute number steps over specials TVDB numbers into
/// the run, and works when newer episodes have no absolute number yet.
pub fn find_episode_from_anchor(episodes: &[SonarrEpisode], anchor: &SonarrEpisode, target: i32) -> Option<i64> {
    if target < 1 {
        return None;
    }
    if target == 1 {
        return Some(anchor.id);
    }
    run_after_anchor(episodes, anchor)?.get(target as usize - 2).map(|e| e.id)
}

/// The regular episodes following `anchor`, in season order: the entry's
/// episode 2 onwards, running on into any later entries in the series.
fn run_after_anchor<'a>(episodes: &'a [SonarrEpisode], anchor: &SonarrEpisode) -> Option<Vec<&'a SonarrEpisode>> {
    let mut regular: Vec<&SonarrEpisode> = episodes.iter().filter(|e| e.season_number > 0).collect();
    regular.sort_by_key(|e| (e.season_number, e.episode_number));
    let second = if anchor.season_number > 0 {
        regular.iter().position(|e| e.id == anchor.id)? + 1
    } else {
        // A special premiere: the run goes on with the next regular episode.
        let a = anchor.absolute_episode_number?;
        regular.iter().position(|e| e.absolute_episode_number.is_some_and(|n| n > a))?
    };
    Some(regular.split_off(second))
}

/// Sonarr episode id for an AniList (absolute) episode number: prefer the
/// absolute-number match; fall back to the plain episode number in a regular
/// season (skipping season-0 specials) for series without absolute numbering.
pub fn find_episode_id(episodes: &[SonarrEpisode], target: i32) -> Option<i64> {
    episodes
        .iter()
        .find(|e| e.absolute_episode_number == Some(target))
        .or_else(|| {
            episodes
                .iter()
                .find(|e| e.season_number > 0 && e.episode_number == target)
        })
        .map(|e| e.id)
}

/// The number, within the entry that starts at `anchor`, of Sonarr episode
/// `episode_id`: the inverse of [`find_episode_from_anchor`]. `None` for
/// episodes before the entry and for specials outside its run.
pub fn number_from_anchor(episodes: &[SonarrEpisode], anchor: &SonarrEpisode, episode_id: i64) -> Option<i32> {
    if episode_id == anchor.id {
        return Some(1);
    }
    let after = run_after_anchor(episodes, anchor)?.iter().position(|e| e.id == episode_id)?;
    Some(after as i32 + 2)
}

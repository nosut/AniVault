use serde::{Deserialize, Serialize};
use serde_json::Value;

const ANILIST_API_URL: &str = "https://graphql.anilist.co";

/// Hard cap on pages `fetch_season_anime` will request. See the comment on
/// that function for the reasoning behind the number.
const SEASON_FETCH_MAX_PAGES: u32 = 40;

/// Pull the `media` array and `pageInfo.hasNextPage` flag out of one
/// `Page(...)` response. Shared by every method in this client that
/// paginates a `Page` query, so the parsing — and its test coverage — lives
/// in one place. A response missing either field is treated as an empty,
/// final page rather than an error: a malformed page should stop the loop,
/// not spin it.
fn page_media_and_has_next(raw: &Value) -> (Vec<Value>, bool) {
    let page_obj = raw.get("data").and_then(|d| d.get("Page"));
    let media = page_obj
        .and_then(|p| p.get("media"))
        .and_then(|m| m.as_array())
        .cloned()
        .unwrap_or_default();
    let has_next = page_obj
        .and_then(|p| p.get("pageInfo"))
        .and_then(|pi| pi.get("hasNextPage"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    (media, has_next)
}

/// Map a local list status to AniList's `MediaListStatus` enum. Returns `None`
/// for unlisted/unknown so the mutation leaves status untouched.
pub fn map_anilist_status(local: &str) -> Option<&'static str> {
    match local {
        "watching" => Some("CURRENT"),
        "plan_to_watch" => Some("PLANNING"),
        "completed" => Some("COMPLETED"),
        "dropped" => Some("DROPPED"),
        "on_hold" => Some("PAUSED"),
        _ => None,
    }
}

/// A single GraphQL error returned by AniList.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphQLError {
    pub message: String,
    #[serde(default)]
    pub status: Option<i32>,
}

// ── fetch_user_list response types ────────────────────────────────────────────

/// Top-level wrapper returned by `fetch_user_list`.
#[derive(Debug, Deserialize)]
pub struct MediaListCollectionRaw {
    pub data: Option<MediaListCollectionData>,
    pub errors: Option<Vec<GraphQLError>>,
}

#[derive(Debug, Deserialize)]
pub struct MediaListCollectionData {
    #[serde(rename = "MediaListCollection")]
    pub media_list_collection: Option<MediaListCollection>,
}

#[derive(Debug, Deserialize)]
pub struct MediaListCollection {
    pub lists: Option<Vec<MediaListGroup>>,
}

#[derive(Debug, Deserialize)]
pub struct MediaListGroup {
    pub entries: Option<Vec<MediaListEntry>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MediaListEntry {
    pub media: Option<Media>,
    pub status: Option<String>,
    pub score: Option<f64>,
    pub progress: Option<i32>,
    #[serde(rename = "updatedAt")]
    pub updated_at: Option<i64>,
    pub notes: Option<String>,
    #[serde(rename = "startedAt")]
    pub started_at: Option<AniListDate>,
    #[serde(rename = "completedAt")]
    pub completed_at: Option<AniListDate>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Media {
    pub id: i64,
    pub title: Option<MediaTitle>,
    /// Alternative titles AniList records outside the three `title` fields.
    /// Frequently carries the English title for entries whose `title.english`
    /// is null, and feeds filename matching via `matcher::score_titles_json`.
    #[serde(default, deserialize_with = "nullable_strings")]
    pub synonyms: Option<Vec<String>>,
    pub episodes: Option<i32>,
    #[serde(rename = "type")]
    pub media_type: Option<String>,
    pub status: Option<String>,
    /// AniList media format: TV, TV_SHORT, MOVIE, OVA, ONA, SPECIAL, MUSIC.
    #[serde(default)]
    pub format: Option<String>,
    #[serde(rename = "coverImage")]
    pub cover_image: Option<CoverImage>,
    pub description: Option<String>,
    pub season: Option<String>,
    #[serde(rename = "seasonYear")]
    pub season_year: Option<i32>,
    #[serde(rename = "nextAiringEpisode")]
    pub next_airing_episode: Option<AiringEpisode>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AiringEpisode {
    #[serde(rename = "airingAt")]
    pub airing_at: i64,
    #[serde(rename = "timeUntilAiring")]
    pub time_until_airing: i64,
    pub episode: i32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MediaTitle {
    pub romaji: Option<String>,
    pub english: Option<String>,
    pub native: Option<String>,
}

/// A single episode's airing slot from AniList's `airingSchedules` — one row per
/// episode (unlike `nextAiringEpisode`, which is only the next one). Powers the
/// full-month calendar.
#[derive(Debug, Clone)]
pub struct AiringScheduleItem {
    pub media_id: i64,
    pub episode: i32,
    pub airing_at: i64,
    pub time_until_airing: i64,
    pub title: String,
    pub image_url: Option<String>,
    pub episode_count: Option<i32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CoverImage {
    pub large: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AniListDate {
    pub year: Option<i32>,
    pub month: Option<i32>,
    pub day: Option<i32>,
}

/// Hand-rolled GraphQL client for the AniList API.
pub struct AniListClient {
    endpoint: String,
    pub token: String,
    http: reqwest::Client,
}

/// A list of strings in which AniList may put `null` elements (it does for
/// synonyms). The nulls are dropped rather than failing the whole response.
fn nullable_strings<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw: Option<Vec<Option<String>>> = Option::deserialize(deserializer)?;
    Ok(raw.map(|items| items.into_iter().flatten().collect()))
}

/// A non-2xx response from the AniList API. Kept typed so callers can tell a
/// rejected request (4xx) from a transient outage (5xx, 429) or a bad token.
#[derive(Debug)]
pub struct AniListHttpError {
    pub status: u16,
    pub body: String,
}

impl std::fmt::Display for AniListHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AniList HTTP {}: {}", self.status, self.body)
    }
}

impl std::error::Error for AniListHttpError {}

impl AniListClient {
    /// Create a new client with the given access token.
    pub fn new(token: String) -> Self {
        Self::with_endpoint(token, ANILIST_API_URL.to_string())
    }

    /// A client that talks to `endpoint` instead of AniList, for tests.
    pub fn with_endpoint(token: String, endpoint: String) -> Self {
        Self {
            token,
            endpoint,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .expect("failed to build reqwest client"),
        }
    }

    /// Execute a generic GraphQL query/mutation against AniList.
    ///
    /// * `query_str` — the raw GraphQL operation string
    /// * `variables` — a JSON object mapping variable names to values
    ///
    /// Returns the deserialized response body on success, or an `anyhow::Error`
    /// describing the failure (HTTP error, network error, or GraphQL errors).
    pub async fn query<T: serde::de::DeserializeOwned>(
        &self,
        query_str: &str,
        variables: Value,
    ) -> anyhow::Result<T> {
        let body = serde_json::json!({
            "query": query_str,
            "variables": variables,
        });

        // AniList enforces a strict per-minute rate limit and returns HTTP 429
        // with a `Retry-After` header (seconds) when exceeded. Honor it here so
        // every caller transparently waits and retries instead of failing.
        let mut attempt = 0u8;
        let response = loop {
            let response = self
                .http
                .post(&self.endpoint)
                .header("Authorization", format!("Bearer {}", self.token))
                .header("Content-Type", "application/json")
                .header("Accept", "application/json")
                .json(&body)
                .send()
                .await?;

            if response.status().as_u16() == 429 && attempt < 5 {
                let retry_after = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(60)
                    .clamp(1, 65);
                attempt += 1;
                tokio::time::sleep(std::time::Duration::from_secs(retry_after)).await;
                continue;
            }
            break response;
        };

        let status = response.status();
        let bytes = response.bytes().await?;

        // Return error for HTTP client/server errors.
        if status.is_client_error() || status.is_server_error() {
            return Err(anyhow::Error::new(AniListHttpError {
                status: status.as_u16(),
                body: String::from_utf8_lossy(&bytes).into_owned(),
            }));
        }

        // Deserialize as Value first to check for GraphQL errors.
        let raw: Value = serde_json::from_slice(&bytes)?;

        if let Some(errors) = raw.get("errors").and_then(|e| e.as_array()) {
            if !errors.is_empty() {
                let messages: Vec<String> = errors
                    .iter()
                    .filter_map(|e| e.get("message").and_then(|m| m.as_str()))
                    .map(String::from)
                    .collect();
                return Err(anyhow::anyhow!(
                    "AniList GraphQL errors: {}",
                    messages.join("; ")
                ));
            }
        }

        // Deserialize the full response as T.
        Ok(serde_json::from_value(raw)?)
    }

    /// Fetch the authenticated user's full anime list.
    ///
    /// Pass `Some(user_name)` to fetch a specific user's list, or `None` to
    /// use the authenticated user (inferred from the access token).
    pub async fn fetch_user_list(
        &self,
        user_name: Option<&str>,
    ) -> anyhow::Result<MediaListCollectionRaw> {
        // Scores are requested in POINT_100 regardless of the account's score
        // format, so local storage always holds a 0-100 value (matches the
        // stats buckets and the detail editor).
        const ENTRY_FIELDS: &str = "media { id title { romaji english native } synonyms episodes type format status coverImage { large } description season seasonYear } \
             status score(format: POINT_100) progress updatedAt notes \
             startedAt { year month day } \
             completedAt { year month day }";

        // When no user_name specified, get the authenticated user's ID first
        let (query_str, variables) = if let Some(name) = user_name {
            (
                format!(
                    "query ($userName: String) {{ MediaListCollection(userName: $userName, type: ANIME) {{ lists {{ entries {{ {ENTRY_FIELDS} }} }} }} }}"
                ),
                serde_json::json!({ "userName": name }),
            )
        } else {
            // Query Viewer to get authenticated user ID
            let viewer_raw: serde_json::Value = self.query(
                "query { Viewer { id name }}",
                serde_json::json!({}),
            ).await?;
            let user_id = viewer_raw
                .get("data")
                .and_then(|d| d.get("Viewer"))
                .and_then(|v| v.get("id"))
                .and_then(|id| id.as_i64())
                .ok_or_else(|| anyhow::anyhow!("Could not get authenticated user ID"))?;

            (
                format!(
                    "query {{ MediaListCollection(userId: {user_id}, type: ANIME) {{ lists {{ entries {{ {ENTRY_FIELDS} }} }} }} }}"
                ),
                serde_json::json!({}),
            )
        };
        self.query(&query_str, variables).await
    }

    /// Push episode progress for a given anime.
    ///
    /// Returns `Ok(())` when the mutation succeeds without GraphQL errors.
    pub async fn push_progress(&self, anime_id: i64, episode: i32) -> anyhow::Result<()> {
        let query_str = r#"
mutation ($mediaId: Int, $progress: Int) {
  SaveMediaListEntry(mediaId: $mediaId, progress: $progress) { id progress updatedAt }
}
"#;
        let variables = serde_json::json!({
            "mediaId": anime_id,
            "progress": episode,
        });

        // We don't need to deserialize the actual mutation response body,
        // just check that it succeeded. Using serde_json::Value as a discard.
        self.query::<serde_json::Value>(query_str, variables).await?;
        Ok(())
    }

    /// The signed-in user's own list entry for a show, if there is one.
    pub async fn fetch_list_entry(&self, anime_id: i64) -> anyhow::Result<Option<MediaListEntry>> {
        let raw: Value = self
            .query(
                "query ($id: Int) { Media(id: $id, type: ANIME) { mediaListEntry { status score(format: POINT_100) progress updatedAt notes } } }",
                serde_json::json!({ "id": anime_id }),
            )
            .await?;
        let entry = raw
            .pointer("/data/Media/mediaListEntry")
            .ok_or_else(|| anyhow::anyhow!("AniList didn't return the list entry of anime {anime_id}"))?;
        Ok(serde_json::from_value(entry.clone())?)
    }

    /// Push list status, episode progress and score. `status` is a local status
    /// string (watching/completed/...); unknown/unlisted maps to null so only
    /// progress is written. `score` is 0-100 (the POINT_100 scale imports use)
    /// and is left untouched on AniList when `None`.
    pub async fn push_list_entry(
        &self,
        anime_id: i64,
        status: Option<&str>,
        progress: i32,
        score: Option<i32>,
    ) -> anyhow::Result<()> {
        let query_str = r#"
mutation ($mediaId: Int, $status: MediaListStatus, $progress: Int, $scoreRaw: Int) {
  SaveMediaListEntry(mediaId: $mediaId, status: $status, progress: $progress, scoreRaw: $scoreRaw) { id status progress }
}
"#;
        let mut variables = serde_json::json!({
            "mediaId": anime_id,
            "status": status.and_then(map_anilist_status),
            "progress": progress,
        });
        if let Some(score) = score {
            variables["scoreRaw"] = serde_json::json!(score.clamp(0, 100));
        }
        self.query::<serde_json::Value>(query_str, variables).await?;
        Ok(())
    }

    /// Fetch airing schedule for specific anime IDs using Page query with id_in.
    /// This avoids MediaListCollection which requires user identification.
    pub async fn fetch_airing_schedule(&self, anime_ids: &[i64]) -> anyhow::Result<Vec<Media>> {
        if anime_ids.is_empty() {
            return Ok(vec![]);
        }

        // AniList caps a page at 50 media, so request the ids in chunks of 50 and
        // aggregate. Without this, a library with more than 50 followed shows
        // would silently lose the overflow from the calendar.
        let mut entries: Vec<Media> = Vec::new();
        for chunk in anime_ids.chunks(50) {
            let id_list = chunk.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ");
            let query_str = format!(
                "query {{ Page(page: 1, perPage: 50) {{ media(id_in: [{}], type: ANIME) {{ \
                 id title {{ romaji english native }} coverImage {{ large }} episodes \
                 nextAiringEpisode {{ airingAt timeUntilAiring episode }} }} }} }}",
                id_list
            );

            let raw: serde_json::Value = self.query(&query_str, serde_json::json!({})).await?;

            if let Some(errors) = raw.get("errors").and_then(|e| e.as_array()) {
                if !errors.is_empty() {
                    let msgs: Vec<String> = errors.iter().filter_map(|e| e.get("message").and_then(|m| m.as_str()).map(String::from)).collect();
                    return Err(anyhow::anyhow!("AniList error: {}", msgs.join("; ")));
                }
            }

            let media_list = raw
                .get("data")
                .and_then(|d| d.get("Page"))
                .and_then(|p| p.get("media"))
                .and_then(|m| m.as_array())
                .cloned()
                .unwrap_or_default();

            entries.extend(
                media_list
                    .into_iter()
                    .filter_map(|m| parse_or_log::<Media>(m)),
            );
        }

        Ok(entries)
    }

    /// Fetch every episode airing between `airing_after` and `airing_before`
    /// (Unix seconds) for the given media ids — the full airing schedule, not
    /// just the next episode. Chunks ids by 50 and paginates each chunk so no
    /// episodes are dropped. Used to build the month calendar.
    pub async fn fetch_airing_schedule_range(
        &self,
        media_ids: &[i64],
        airing_after: i64,
        airing_before: i64,
    ) -> anyhow::Result<Vec<AiringScheduleItem>> {
        if media_ids.is_empty() {
            return Ok(vec![]);
        }
        let mut items: Vec<AiringScheduleItem> = Vec::new();

        for chunk in media_ids.chunks(50) {
            let id_list = chunk.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(", ");
            let mut page = 1;
            loop {
                let query_str = format!(
                    "query {{ Page(page: {page}, perPage: 50) {{ pageInfo {{ hasNextPage }} \
                     airingSchedules(mediaId_in: [{id_list}], airingAt_greater: {airing_after}, \
                     airingAt_lesser: {airing_before}, sort: TIME) {{ episode airingAt \
                     timeUntilAiring mediaId media {{ id title {{ romaji english }} \
                     coverImage {{ large }} episodes }} }} }} }}"
                );

                let raw: serde_json::Value = self.query(&query_str, serde_json::json!({})).await?;

                if let Some(errors) = raw.get("errors").and_then(|e| e.as_array()) {
                    if !errors.is_empty() {
                        let msgs: Vec<String> = errors
                            .iter()
                            .filter_map(|e| e.get("message").and_then(|m| m.as_str()).map(String::from))
                            .collect();
                        return Err(anyhow::anyhow!("AniList error: {}", msgs.join("; ")));
                    }
                }

                let page_obj = raw.get("data").and_then(|d| d.get("Page"));
                let schedules = page_obj
                    .and_then(|p| p.get("airingSchedules"))
                    .and_then(|s| s.as_array())
                    .cloned()
                    .unwrap_or_default();

                for s in &schedules {
                    let media = s.get("media");
                    let media_id = s
                        .get("mediaId")
                        .and_then(|v| v.as_i64())
                        .or_else(|| media.and_then(|m| m.get("id")).and_then(|v| v.as_i64()));
                    let Some(media_id) = media_id else { continue };

                    let title = media
                        .and_then(|m| m.get("title"))
                        .and_then(|t| {
                            t.get("english")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                                .or_else(|| t.get("romaji").and_then(|v| v.as_str()))
                                .map(String::from)
                        })
                        .unwrap_or_else(|| format!("Anime #{media_id}"));

                    items.push(AiringScheduleItem {
                        media_id,
                        episode: s.get("episode").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                        airing_at: s.get("airingAt").and_then(|v| v.as_i64()).unwrap_or(0),
                        time_until_airing: s.get("timeUntilAiring").and_then(|v| v.as_i64()).unwrap_or(0),
                        title,
                        image_url: media
                            .and_then(|m| m.get("coverImage"))
                            .and_then(|c| c.get("large"))
                            .and_then(|v| v.as_str())
                            .map(String::from),
                        episode_count: media
                            .and_then(|m| m.get("episodes"))
                            .and_then(|v| v.as_i64())
                            .map(|n| n as i32),
                    });
                }

                let has_next = page_obj
                    .and_then(|p| p.get("pageInfo"))
                    .and_then(|pi| pi.get("hasNextPage"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                // Cap pages defensively so a huge library can't loop unbounded.
                if !has_next {
                    break;
                }
                if page >= 10 {
                    tracing::warn!("airing schedule cut off after {page} pages; later episodes are left out");
                    break;
                }
                page += 1;
            }
        }

        Ok(items)
    }

    /// Fetch episode count and airing status for a set of media ids. Used to
    /// backfill anime whose episode count is still unknown. Returns
    /// `(id, episodes, status)` tuples; chunked by 50 to respect AniList's page cap.
    pub async fn fetch_media_meta(
        &self,
        ids: &[i64],
    ) -> anyhow::Result<Vec<(i64, Option<i32>, Option<String>)>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let mut out = Vec::new();
        for chunk in ids.chunks(50) {
            let id_list = chunk.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", ");
            let query_str = format!(
                "query {{ Page(page: 1, perPage: 50) {{ media(id_in: [{id_list}], type: ANIME) {{ id episodes status }} }} }}"
            );
            let raw: serde_json::Value = self.query(&query_str, serde_json::json!({})).await?;
            if let Some(errors) = raw.get("errors").and_then(|e| e.as_array()) {
                if !errors.is_empty() {
                    let msgs: Vec<String> = errors
                        .iter()
                        .filter_map(|e| e.get("message").and_then(|m| m.as_str()).map(String::from))
                        .collect();
                    return Err(anyhow::anyhow!("AniList error: {}", msgs.join("; ")));
                }
            }
            let media = raw
                .get("data")
                .and_then(|d| d.get("Page"))
                .and_then(|p| p.get("media"))
                .and_then(|m| m.as_array())
                .cloned()
                .unwrap_or_default();
            for m in &media {
                let Some(id) = m.get("id").and_then(|v| v.as_i64()) else { continue };
                let episodes = m.get("episodes").and_then(|v| v.as_i64()).map(|n| n as i32);
                let status = m.get("status").and_then(|v| v.as_str()).map(String::from);
                out.push((id, episodes, status));
            }
        }
        Ok(out)
    }

    /// Fetch anime from a specific season with optional genre filter.
    /// season: "WINTER", "SPRING", "SUMMER", "FALL"
    ///
    /// Paginates until AniList reports no further pages, so the result is the
    /// whole season (several hundred entries once shorts, OVAs, specials and
    /// music videos are included) rather than just the top 50 by popularity.
    /// A popularity-window baseline would misreport newness: a show climbing
    /// from rank ~55 to ~45 would look "new" though it was announced months
    /// ago, and a genuinely new low-profile show would stay invisible until
    /// it climbed into the top 50. The genre-filtered path reuses the same
    /// loop, so it paginates identically.
    pub async fn fetch_season_anime(
        &self,
        season: &str,
        year: i32,
        genre: Option<&str>,
    ) -> anyhow::Result<Vec<SeasonAnime>> {
        // $genre is declared but only provided when set — per GraphQL spec an
        // unprovided nullable variable makes the argument act as if omitted.
        let query_str = "query ($season: MediaSeason, $seasonYear: Int, $genre: String, $page: Int) { \
             Page(page: $page, perPage: 50) { \
             pageInfo { hasNextPage } \
             media(season: $season, seasonYear: $seasonYear, genre: $genre, type: ANIME, sort: POPULARITY_DESC) { \
             id title { romaji english } coverImage { large } episodes status format averageScore popularity } } }";

        // A real season, even counting every short/OVA/special/music video,
        // runs to a few hundred titles — a handful of pages at 50/page.
        // SEASON_FETCH_MAX_PAGES (2,000 entries) comfortably exceeds that, so
        // a malformed or hostile response that keeps reporting
        // hasNextPage: true can't loop forever.
        let mut out: Vec<SeasonAnime> = Vec::new();
        for page in 1..=SEASON_FETCH_MAX_PAGES {
            let mut variables = serde_json::json!({ "season": season, "seasonYear": year, "page": page });
            if let Some(g) = genre {
                variables["genre"] = serde_json::Value::String(g.to_string());
            }
            let raw: serde_json::Value = self.query(query_str, variables).await?;
            let (media_list, has_next) = page_media_and_has_next(&raw);
            out.extend(media_list.into_iter().filter_map(|m| parse_or_log::<SeasonAnime>(m)));
            if !has_next {
                break;
            }
        }
        Ok(out)
    }

    /// Fetch announced-but-unaired anime (status NOT_YET_RELEASED) by
    /// popularity, with optional genre filter. Fetches up to two pages: the
    /// top of the popularity ranking is dominated by next-season shows, which
    /// the future-seasons page filters out again.
    pub async fn fetch_future_anime(&self, genre: Option<&str>) -> anyhow::Result<Vec<FutureAnime>> {
        let query_str = "query ($genre: String, $page: Int) { \
             Page(page: $page, perPage: 50) { \
             pageInfo { hasNextPage } \
             media(type: ANIME, status: NOT_YET_RELEASED, genre: $genre, sort: POPULARITY_DESC) { \
             id title { romaji english } coverImage { large } episodes status format \
             averageScore popularity season seasonYear startDate { year } } } }";

        let mut out: Vec<FutureAnime> = Vec::new();
        for page in 1..=2 {
            let mut variables = serde_json::json!({ "page": page });
            if let Some(g) = genre {
                variables["genre"] = serde_json::Value::String(g.to_string());
            }
            let raw: serde_json::Value = self.query(query_str, variables).await?;
            let (media_list, has_next) = page_media_and_has_next(&raw);
            out.extend(
                media_list
                    .into_iter()
                    .filter_map(|m| parse_or_log::<FutureAnime>(m)),
            );
            if !has_next {
                break;
            }
        }
        Ok(out)
    }

    /// Search anime by title.
    pub async fn search_anime(&self, query: &str) -> anyhow::Result<Vec<SearchAnimeResult>> {
        let query_str = "query ($search: String) { Page(page: 1, perPage: 20) { \
             media(search: $search, type: ANIME) { \
             id title { romaji english native } synonyms coverImage { large } \
             episodes status format averageScore } } }";
        let raw: serde_json::Value = self
            .query(query_str, serde_json::json!({ "search": query }))
            .await?;
        let media_list = raw.get("data").and_then(|d| d.get("Page")).and_then(|p| p.get("media")).and_then(|m| m.as_array()).cloned().unwrap_or_default();
        Ok(media_list.into_iter().filter_map(|m| parse_or_log::<SearchAnimeResult>(m)).collect())
    }

    /// Search several titles in a single request using GraphQL field aliases
    /// (`a0: Page(...) { media(...) } a1: ...`). Returns one result list per input
    /// title, aligned to the input order. Used by the bulk "match via AniList"
    /// flow to keep request counts (and rate-limit pressure) low.
    pub async fn search_anime_multi(
        &self,
        titles: &[String],
    ) -> anyhow::Result<Vec<Vec<SearchAnimeResult>>> {
        if titles.is_empty() {
            return Ok(vec![]);
        }
        let mut fields = String::new();
        let mut var_defs: Vec<String> = Vec::with_capacity(titles.len());
        let mut variables = serde_json::Map::new();
        for (i, title) in titles.iter().enumerate() {
            var_defs.push(format!("$s{i}: String"));
            variables.insert(format!("s{i}"), serde_json::Value::String(title.clone()));
            fields.push_str(&format!(
                "a{i}: Page(page: 1, perPage: 5) {{ media(search: $s{i}, type: ANIME) {{ \
                 id title {{ romaji english native }} synonyms coverImage {{ large }} \
                 episodes status format averageScore }} }} ",
            ));
        }
        let query_str = format!("query ({}) {{ {fields}}}", var_defs.join(", "));
        let raw: serde_json::Value = self
            .query(&query_str, serde_json::Value::Object(variables))
            .await?;
        let data = raw.get("data");

        let mut out = Vec::with_capacity(titles.len());
        for i in 0..titles.len() {
            let media = data
                .and_then(|d| d.get(format!("a{i}")))
                .and_then(|p| p.get("media"))
                .and_then(|m| m.as_array())
                .cloned()
                .unwrap_or_default();
            out.push(
                media
                    .into_iter()
                    .filter_map(|m| parse_or_log::<SearchAnimeResult>(m))
                    .collect(),
            );
        }
        Ok(out)
    }

    /// Fetch the relation graph for many anime at once, keeping only what the
    /// title resolver needs: for each requested id, the relation type and
    /// English title of each related entry.
    ///
    /// Batched 50 ids to a request (the same chunking `fetch_media_meta` uses)
    /// so backfilling a whole library's worth of missing titles costs a handful
    /// of calls rather than one per anime.
    pub async fn fetch_media_relation_titles(
        &self,
        ids: &[i64],
    ) -> anyhow::Result<Vec<(i64, Vec<(String, String)>)>> {
        if ids.is_empty() {
            return Ok(vec![]);
        }
        let mut out = Vec::new();
        for chunk in ids.chunks(50) {
            let id_list = chunk.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", ");
            let query_str = format!(
                "query {{ Page(page: 1, perPage: 50) {{ media(id_in: [{id_list}], type: ANIME) {{ \
                 id relations {{ edges {{ relationType node {{ title {{ romaji english }} }} }} }} }} }} }}"
            );
            // `query` already turns a GraphQL `errors` array into an Err.
            let raw: serde_json::Value = self.query(&query_str, serde_json::json!({})).await?;
            let media = raw
                .get("data")
                .and_then(|d| d.get("Page"))
                .and_then(|p| p.get("media"))
                .and_then(|m| m.as_array());
            for m in media.into_iter().flatten() {
                let Some(id) = m.get("id").and_then(|v| v.as_i64()) else { continue };
                let edges = m
                    .get("relations")
                    .and_then(|r| r.get("edges"))
                    .and_then(|e| e.as_array());
                let mut rels = Vec::new();
                for e in edges.into_iter().flatten() {
                    let Some(rt) = e.get("relationType").and_then(|v| v.as_str()) else { continue };
                    let english = e
                        .get("node")
                        .and_then(|n| n.get("title"))
                        .and_then(|t| t.get("english"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    if !english.is_empty() {
                        rels.push((rt.to_string(), english.to_string()));
                    }
                }
                out.push((id, rels));
            }
        }
        Ok(out)
    }

    /// Fetch related anime for a given anime ID (sequels, prequels, side stories, etc.).
    pub async fn fetch_anime_relations(&self, anime_id: i64) -> anyhow::Result<Vec<RelationEdge>> {
        let query_str = format!(
            "query {{ Media(id: {}, type: ANIME) {{ relations {{ edges {{ relationType node {{ id title {{ romaji english }} type format status coverImage {{ large }} }} }} }} }} }}",
            anime_id
        );
        let raw: serde_json::Value = self.query(&query_str, serde_json::json!({})).await?;
        let edges: Vec<RelationEdge> = raw
            .get("data").and_then(|d| d.get("Media"))
            .and_then(|m| m.get("relations"))
            .and_then(|r| r.get("edges"))
            .and_then(|e| e.as_array())
            .map(|arr| arr.iter().filter_map(|e| parse_or_log::<RelationEdge>(e.clone())).collect())
            .unwrap_or_default();
        Ok(edges)
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SeasonAnime {
    pub id: i64,
    pub title: Option<MediaTitle>,
    #[serde(rename = "coverImage")]
    pub cover_image: Option<CoverImage>,
    pub episodes: Option<i32>,
    pub status: Option<String>,
    pub format: Option<String>,
    #[serde(rename = "averageScore")]
    pub average_score: Option<i32>,
    pub popularity: Option<i32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct StartDate {
    pub year: Option<i32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FutureAnime {
    pub id: i64,
    pub title: Option<MediaTitle>,
    #[serde(rename = "coverImage")]
    pub cover_image: Option<CoverImage>,
    pub episodes: Option<i32>,
    pub status: Option<String>,
    pub format: Option<String>,
    #[serde(rename = "averageScore")]
    pub average_score: Option<i32>,
    pub popularity: Option<i32>,
    pub season: Option<String>,
    #[serde(rename = "seasonYear")]
    pub season_year: Option<i32>,
    #[serde(rename = "startDate")]
    pub start_date: Option<StartDate>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SearchAnimeResult {
    pub id: i64,
    pub title: Option<MediaTitle>,
    #[serde(default, deserialize_with = "nullable_strings")]
    pub synonyms: Option<Vec<String>>,
    pub episodes: Option<i32>,
    pub status: Option<String>,
    pub format: Option<String>,
    #[serde(rename = "averageScore")]
    pub average_score: Option<i32>,
    #[serde(rename = "coverImage")]
    pub cover_image: Option<CoverImage>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AnimeRelation {
    pub id: i64,
    pub title: Option<MediaTitle>,
    #[serde(rename = "type")]
    pub media_type: Option<String>,
    pub format: Option<String>,
    pub status: Option<String>,
    #[serde(rename = "coverImage")]
    pub cover_image: Option<CoverImage>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RelationEdge {
    #[serde(rename = "relationType")]
    pub relation_type: String,
    pub node: Option<AnimeRelation>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(media_ids: &[i64], has_next: bool) -> Value {
        let media: Vec<Value> = media_ids
            .iter()
            .map(|id| serde_json::json!({ "id": id }))
            .collect();
        serde_json::json!({
            "data": {
                "Page": {
                    "pageInfo": { "hasNextPage": has_next },
                    "media": media,
                }
            }
        })
    }

    #[test]
    fn page_media_and_has_next_reads_media_and_flag() {
        let raw = page(&[1, 2, 3], true);
        let (media, has_next) = page_media_and_has_next(&raw);
        assert_eq!(media.len(), 3);
        assert!(has_next);
    }

    #[test]
    fn page_media_and_has_next_defaults_missing_flag_to_false() {
        let raw = serde_json::json!({ "data": { "Page": { "media": [] } } });
        let (media, has_next) = page_media_and_has_next(&raw);
        assert!(media.is_empty());
        assert!(!has_next, "a page missing hasNextPage must stop the loop, not spin it");
    }

    #[test]
    fn page_media_and_has_next_handles_a_malformed_response() {
        let raw = serde_json::json!({ "data": null });
        let (media, has_next) = page_media_and_has_next(&raw);
        assert!(media.is_empty());
        assert!(!has_next);
    }

    // Mirrors the loop in fetch_season_anime/fetch_future_anime: pulls pages
    // one at a time, extends the accumulator, and stops as soon as a page
    // reports hasNextPage: false (or the cap is hit). Exercised here against
    // a scripted sequence of fake pages -- no network involved, since this
    // crate has no HTTP-mocking infrastructure -- to prove the pagination
    // logic itself (accumulate-then-stop, capped) behaves correctly. Both
    // fetch_season_anime and fetch_future_anime route through
    // page_media_and_has_next, so this covers the shared termination logic
    // for both.
    fn accumulate(pages: &[Value], max_pages: u32) -> (Vec<Value>, u32) {
        let mut out = Vec::new();
        let mut fetched = 0u32;
        for raw in pages.iter().take(max_pages as usize) {
            fetched += 1;
            let (media, has_next) = page_media_and_has_next(raw);
            out.extend(media);
            if !has_next {
                break;
            }
        }
        (out, fetched)
    }

    #[test]
    fn pagination_accumulates_media_across_pages() {
        let pages = vec![page(&[1, 2], true), page(&[3, 4], true), page(&[5], false)];
        let (media, fetched) = accumulate(&pages, SEASON_FETCH_MAX_PAGES);
        assert_eq!(fetched, 3, "should have walked all three pages");
        assert_eq!(media.len(), 5, "media from every page should be accumulated");
    }

    #[test]
    fn pagination_terminates_on_has_next_page_false() {
        // A trailing page after the hasNextPage: false page must never be
        // read. It's "poisoned" with extra ids so the length assertion would
        // fail if the loop kept going past the false flag.
        let pages = vec![page(&[1], true), page(&[2], false), page(&[999, 998, 997], true)];
        let (media, fetched) = accumulate(&pages, SEASON_FETCH_MAX_PAGES);
        assert_eq!(fetched, 2, "must stop at the page reporting hasNextPage: false");
        assert_eq!(media.len(), 2);
    }

    #[test]
    fn pagination_is_bounded_by_a_hard_page_cap() {
        // A malformed or hostile response that always claims
        // hasNextPage: true must not be able to loop forever.
        let pages: Vec<Value> = (0..SEASON_FETCH_MAX_PAGES + 10)
            .map(|_| page(&[1], true))
            .collect();
        let (_media, fetched) = accumulate(&pages, SEASON_FETCH_MAX_PAGES);
        assert_eq!(fetched, SEASON_FETCH_MAX_PAGES, "must stop at the hard cap, not run away");
    }

    #[test]
    fn season_fetch_page_cap_comfortably_exceeds_a_real_season() {
        // At 50 entries/page, a real season (even counting shorts, OVAs,
        // specials and music videos) runs to a handful of pages. The cap
        // should leave generous headroom above that.
        assert!(
            SEASON_FETCH_MAX_PAGES >= 20,
            "cap should comfortably exceed a real season's page count"
        );
    }
}

/// One item of a list response. An item in an unexpected shape is skipped so
/// it doesn't hide the rest, but logged, so the gap can be traced.
fn parse_or_log<T: serde::de::DeserializeOwned>(value: serde_json::Value) -> Option<T> {
    match serde_json::from_value::<T>(value) {
        Ok(item) => Some(item),
        Err(e) => {
            tracing::warn!("skipped an AniList {} that didn't parse: {e}", std::any::type_name::<T>());
            None
        }
    }
}

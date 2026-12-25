import { invoke as tauriInvoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

export type InvokeFn = <T>(command: string, args?: Record<string, unknown>) => Promise<T>;

export interface EngineStatus {
  ok: boolean;
  database: 'ready';
  database_path: string;
  migration_count: number;
}

export interface V1DataPaths {
  sqlite_path: string | null;
  history_xml_path: string | null;
  anime_xml_path: string | null;
  list_xml_path: string | null;
  data_dir: string | null;
  found: boolean;
}

export interface MigrationWarning {
  source: string;
  source_id: string;
  message: string;
}

export interface MigrationReport {
  imported_anime: number;
  imported_entries: number;
  imported_history: number;
  skipped_anime: number;
  skipped_entries: number;
  warnings: MigrationWarning[];
}

export interface MediaDetectedEvent {
  MediaDetected: {
    player_name: string;
    file_path: string | null;
    window_title: string | null;
    detected_at_unix: number;
  };
}

export interface MatchCandidate {
  anime_id: number;
  title: string;
  confidence: number;
  match_source: string;
}

export interface ParsedFilename {
  cleaned_title: string;
  episode_number: number;
  /** Season from an S02E05 / 2x05 marker; null when the name has none. */
  season_number: number | null;
  release_group: string | null;
  quality: string | null;
  raw: string;
}

export interface RecognitionResult {
  known_file: boolean;
  parsed: ParsedFilename | null;
  candidates: MatchCandidate[];
  known_episode?: number | null;
}

export type MappingSource = 'automatic' | 'inherited' | 'manual' | 'legacy';

export interface FileIndexEntry {
  file_path: string;
  anime_id: number | null;
  episode: number | null;
  confidence: number;
  indexed_at: number;
  ignored: boolean;
  mapping_source: MappingSource;
}

export interface KnownFileEntry extends FileIndexEntry {
  anime_title: string | null;
}

export interface FileMappingConflict {
  file_path: string;
  episode: number | null;
  current_anime_id: number;
  current_anime_title: string;
  mapping_source: MappingSource;
  target_confidence: number;
  repairable: boolean;
}

export interface LibraryScanReport {
  found: number;
  indexed: number;
  skipped: number;
  removed: number;
  errors: string[];
  mapping_conflicts: FileMappingConflict[];
}

export interface FileMappingRepairReport {
  repaired: number;
  skipped: number;
  protected: number;
}

export interface AniListSyncStatus {
  pending: number;
  failed: number;
  blocked: number;
  last_sync_at: number | null;
}

export interface SyncResult {
  processed: number;
  failed: number;
}

export interface ImportReport {
  imported: number;
  merged: number;
  skipped: number;
}

export interface SessionState {
  paused: boolean;
}

export interface PlaybackDetectedEvent {
  PlaybackDetected: {
    player_name: string;
    file_path: string | null;
    window_title: string | null;
    episode_guess: number | null;
    candidates: MatchCandidate[];
    detected_at_unix: number;
  };
}

export interface AnimeIdentifiedEvent {
  AnimeIdentified: {
    anime_id: number;
    episode: number;
    confidence: number;
    evidence: string;
  };
}

export interface ProgressAdvancedEvent {
  ProgressAdvanced: {
    anime_id: number;
    old_episode: number;
    new_episode: number;
    source: string;
  };
}

export interface PlaybackEndedEvent {
  PlaybackEnded: {
    anime_id: number;
    episode: number;
    file_key: string;
    watched_secs: number;
  };
}

export interface SyncQueuedEvent {
  SyncQueued: {
    service: string;
    anime_id: number;
  };
}

export interface SyncFailedEvent {
  SyncFailed: {
    service: string;
    anime_id: number;
    message: string;
  };
}

export interface StatusChangedEvent {
  StatusChanged: {
    anime_id: number;
    title: string;
    from: string | null;
    to: string;
  };
}

export interface LibraryUpdatedEvent {
  LibraryUpdated: {
    indexed: number;
    removed: number;
  };
}

export interface SonarrSyncedEvent {
  SonarrSynced: {
    imported: number;
    auto_mapped: number;
    unmapped: number;
  };
}

/** List entries changed in the background (the automatic AniList check, a corrected show). */
export interface ListChangedEvent {
  ListChanged: Record<string, never>;
}

export type EngineEvent =
  | ListChangedEvent
  | MediaDetectedEvent
  | PlaybackDetectedEvent
  | PlaybackEndedEvent
  | AnimeIdentifiedEvent
  | ProgressAdvancedEvent
  | SyncQueuedEvent
  | SyncFailedEvent
  | LibraryUpdatedEvent
  | SonarrSyncedEvent
  | StatusChangedEvent;

export interface LibraryEntry {
  anime_id: number;
  title: string;
  status: string;
  watched_episodes: number;
  episode_count: number | null;
  score: number | null;
  image_url: string | null;
  season: string | null;
  season_year: number | null;
  airing_status: string | null;
}

export interface LibraryStats {
  total: number;
  watching: number;
  completed: number;
  on_hold: number;
  dropped: number;
  plan_to_watch: number;
}

export interface AnimeDetail {
  anime_id: number;
  titles_json: string;
  episode_count: number | null;
  image_url: string | null;
  synopsis: string | null;
  anime_status: string | null;
  last_modified: number;
  list_status: string | null;
  watched_episodes: number | null;
  score: number | null;
  notes: string | null;
  local_updated: number | null;
  remote_updated: number | null;
  tracker_id: string | null;
  recent_history: RecentHistoryEntry[];
}

export interface SonarrStatus {
  connected: boolean;
  series_count: number;
  mapped_count: number;
  last_sync_at: number | null;
}

export interface SonarrImportReport {
  imported: number;
  auto_mapped: number;
  unmapped: number;
}

export interface SonarrAvailability {
  sonarr_id: number;
  sonarr_title: string;
  monitored: boolean;
  episode_count: number;
  episode_file_count: number;
  next_airing: number | null;
  path: string | null;
  season_count: number;
  sonarr_status: string | null;
}

export function getEngineStatus(invokeFn: InvokeFn = tauriInvoke): Promise<EngineStatus> {
  return invokeFn<EngineStatus>('get_engine_status');
}

export function previewMigration(invokeFn: InvokeFn = tauriInvoke): Promise<MigrationReport> {
  return invokeFn<MigrationReport>('preview_migration');
}

export function discoverV1Data(invokeFn: InvokeFn = tauriInvoke): Promise<V1DataPaths> {
  return invokeFn<V1DataPaths>('discover_v1_data');
}

export function runMigration(strategy: 'Skip' | 'Merge', invokeFn: InvokeFn = tauriInvoke): Promise<MigrationReport> {
  return invokeFn<MigrationReport>('run_migration', { strategy });
}

export interface BackupFile {
  path: string;
  taken_at: number;
  size_bytes: number;
  /** Saved automatically just before an earlier restore. */
  before_restore: boolean;
}

export function listBackups(invokeFn: InvokeFn = tauriInvoke): Promise<BackupFile[]> {
  return invokeFn<BackupFile[]>('list_backups');
}

export function backupDatabase(invokeFn: InvokeFn = tauriInvoke): Promise<string> {
  return invokeFn<string>('backup_database');
}

// The backend restarts the app immediately after a successful restore
// (see commands.rs's restore_database), so this promise's success branch
// is never actually observed by the caller in practice — only rejection
// (a validation or file-system error before the restart) is. Don't add
// .then() logic here expecting to run after a successful restore.
export function restoreDatabase(backupPath: string, invokeFn: InvokeFn = tauriInvoke): Promise<string> {
  return invokeFn<string>('restore_database', { backupPath });
}

export function exportDatabase(invokeFn: InvokeFn = tauriInvoke): Promise<string> {
  return invokeFn<string>('export_database');
}

export function importDatabase(json: string, invokeFn: InvokeFn = tauriInvoke): Promise<MigrationReport> {
  return invokeFn<MigrationReport>('import_database', { json });
}

/** Save a JSON export where the user chooses. Resolves to the path, or null if cancelled. */
export function exportDatabaseToFile(invokeFn: InvokeFn = tauriInvoke): Promise<string | null> {
  return invokeFn<string | null>('export_database_to_file');
}

/** Import a JSON export the user picks. Resolves to the report, or null if cancelled. */
export function importDatabaseFromFile(invokeFn: InvokeFn = tauriInvoke): Promise<MigrationReport | null> {
  return invokeFn<MigrationReport | null>('import_database_from_file');
}

/** A background failure the engine keeps until the work recovers. */
export interface BackgroundProblem {
  area: string;
  /** What didn't happen, in plain words. */
  summary: string;
  /** The raw error. */
  detail: string;
  since: number;
}

export function getBackgroundProblems(invokeFn: InvokeFn = tauriInvoke): Promise<BackgroundProblem[]> {
  return invokeFn<BackgroundProblem[]>('get_background_problems');
}

export function getSetting<T>(key: string, invokeFn: InvokeFn = tauriInvoke): Promise<T | null> {
  return invokeFn<T | null>('get_setting', { key });
}

export function setSetting(key: string, value: unknown, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('set_setting', { key, value });
}

export function deleteSetting(key: string, invokeFn: InvokeFn = tauriInvoke): Promise<boolean> {
  return invokeFn<boolean>('delete_setting', { key });
}

export function drainEngineEvents(invokeFn: InvokeFn = tauriInvoke): Promise<EngineEvent[]> {
  return invokeFn<EngineEvent[]>('drain_engine_events');
}

/**
 * Run `handler` as soon as the backend publishes an event worth draining,
 * rather than waiting out the poll timer. The signal carries no payload — the
 * events themselves still arrive via `drainEngineEvents`, so the handler is
 * just an early poll and the periodic poll remains the fallback if the listener
 * fails to attach. Resolves to an unlisten function.
 *
 * Name must match `ENGINE_EVENTS_READY` in `src-tauri/src/engine/tracker.rs`.
 */
export function onEngineEventsReady(handler: () => void): Promise<UnlistenFn> {
  return listen('engine-events-ready', () => handler());
}

export interface ActivePlaybackInfo {
  player_name: string;
  file_path: string | null;
  window_title: string | null;
  episode_guess: number | null;
  /** The library show this was identified as; null until it is recognised. */
  anime_id?: number | null;
}

export interface TrackingStatus {
  active: boolean;
  watching: ActivePlaybackInfo | null;
}

export interface RecentHistoryEntry {
  id: number;
  anime_id: number;
  episode: number;
  file_path: string | null;
  player: string | null;
  watched_at: number;
}

export function getTrackingStatus(invokeFn: InvokeFn = tauriInvoke): Promise<TrackingStatus> {
  return invokeFn<TrackingStatus>('get_tracking_status');
}

export function startTracking(invokeFn: InvokeFn = tauriInvoke): Promise<TrackingStatus> {
  return invokeFn<TrackingStatus>('start_tracking');
}

export function stopTracking(invokeFn: InvokeFn = tauriInvoke): Promise<TrackingStatus> {
  return invokeFn<TrackingStatus>('stop_tracking');
}

/** Persist the tracking toggle and start/stop the tracking loop to match. */
export function setTrackingEnabled(enabled: boolean, invokeFn: InvokeFn = tauriInvoke): Promise<TrackingStatus> {
  return invokeFn<TrackingStatus>('set_tracking_enabled', { enabled });
}

export function markEpisodeWatched(anime_id: number, episode: number, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('mark_episode_watched', { animeId: anime_id, episode });
}

export function listRecentHistory(limit: number, invokeFn: InvokeFn = tauriInvoke): Promise<RecentHistoryEntry[]> {
  return invokeFn<RecentHistoryEntry[]>('list_recent_history', { limit });
}

export function identifyFile(filePath: string, windowTitle: string | null, invokeFn: InvokeFn = tauriInvoke): Promise<RecognitionResult> {
  return invokeFn<RecognitionResult>('identify_file', { filePath: filePath, windowTitle: windowTitle });
}

export function confirmIdentification(filePath: string, animeId: number, episode: number, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('confirm_identification', { filePath: filePath, animeId: animeId, episode });
}

/** `listKnownFiles` limit meaning "no limit" (SQLite treats a negative LIMIT as none). */
export const ALL_KNOWN_FILES = -1;

export function listKnownFiles(limit: number, invokeFn: InvokeFn = tauriInvoke): Promise<KnownFileEntry[]> {
  return invokeFn<KnownFileEntry[]>('list_known_files', { limit });
}

export function rematchUnmappedFiles(invokeFn: InvokeFn = tauriInvoke): Promise<number> {
  return invokeFn<number>('rematch_unmapped_files');
}

export function setKnownFileIgnored(filePath: string, ignored: boolean, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('set_known_file_ignored', { filePath, ignored });
}

export function deleteKnownFile(filePath: string, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('delete_known_file', { filePath });
}

export function setKnownFileMapping(filePath: string, animeId: number, episode: number, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('set_known_file_mapping', { filePath, animeId, episode });
}

export interface FileMappingInput {
  file_path: string;
  anime_id: number;
  episode: number;
}

export function setKnownFileMappings(mappings: FileMappingInput[], invokeFn: InvokeFn = tauriInvoke): Promise<number> {
  return invokeFn<number>('set_known_file_mappings', { mappings });
}

export function setKnownFilesIgnored(filePaths: string[], ignored: boolean, invokeFn: InvokeFn = tauriInvoke): Promise<number> {
  return invokeFn<number>('set_known_files_ignored', { filePaths, ignored });
}

export function deleteKnownFiles(filePaths: string[], invokeFn: InvokeFn = tauriInvoke): Promise<number> {
  return invokeFn<number>('delete_known_files', { filePaths });
}

export function unmapKnownFiles(filePaths: string[], invokeFn: InvokeFn = tauriInvoke): Promise<number> {
  return invokeFn<number>('unmap_known_files', { filePaths });
}

/** Undo an unmap; files mapped again since are left alone. Resolves to how many were put back. */
export function restoreUnmappedFiles(files: FileIndexEntry[], invokeFn: InvokeFn = tauriInvoke): Promise<number> {
  const mapped = files.filter((f) => f.anime_id != null).map((f) => ({
    file_path: f.file_path, anime_id: f.anime_id, episode: f.episode ?? 0, confidence: f.confidence, mapping_source: f.mapping_source,
  }));
  return invokeFn<number>('restore_unmapped_files', { files: mapped });
}

/**
 * Add a show to the library, unless it is already there. With a `status` the
 * addition also goes to AniList. Resolves to whether it was added.
 */
export function importAnilistAnime(animeId: number, status: 'watching' | 'plan_to_watch' | null = null, invokeFn: InvokeFn = tauriInvoke): Promise<boolean> {
  return invokeFn<boolean>('import_anilist_anime', { animeId, status });
}

export interface DeepMatchReport {
  groups_total: number;
  groups_matched: number;
  files_mapped: number;
  unmatched: string[];
}

export function deepMatchViaAnilist(invokeFn: InvokeFn = tauriInvoke): Promise<DeepMatchReport> {
  return invokeFn<DeepMatchReport>('deep_match_via_anilist');
}

export function connectAniListOauth(clientId: string, clientSecret: string, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('connect_anilist_oauth', { clientId, clientSecret });
}

export function storeAniListToken(token: string, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('store_anilist_token', { token });
}

export function disconnectAniList(invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('disconnect_anilist');
}

export function importAniListLibrary(invokeFn: InvokeFn = tauriInvoke): Promise<ImportReport> {
  return invokeFn<ImportReport>('import_anilist_library');
}

export function getAniListConnectionStatus(invokeFn: InvokeFn = tauriInvoke): Promise<boolean> {
  return invokeFn<boolean>('get_anilist_connection_status');
}

/** True when AniList rejected the saved token (expired or revoked). */
export function getAniListTokenInvalid(invokeFn: InvokeFn = tauriInvoke): Promise<boolean> {
  return invokeFn<boolean>('get_anilist_token_invalid');
}

export function getSessionState(invokeFn: InvokeFn = tauriInvoke): Promise<SessionState> {
  return invokeFn<SessionState>('get_session_state');
}

export function togglePauseTracking(invokeFn: InvokeFn = tauriInvoke): Promise<SessionState> {
  return invokeFn<SessionState>('toggle_pause_tracking');
}

export function getLaunchOnStartup(invokeFn: InvokeFn = tauriInvoke): Promise<boolean> {
  return invokeFn<boolean>('get_launch_on_startup');
}

export function setLaunchOnStartup(enabled: boolean, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('set_launch_on_startup', { enabled });
}

export function getStartInTray(invokeFn: InvokeFn = tauriInvoke): Promise<boolean> {
  return invokeFn<boolean>('get_start_in_tray');
}

export function setStartInTray(enabled: boolean, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('set_start_in_tray', { enabled });
}

export function connectSonarr(
  url: string,
  apiKey: string,
  invokeFn: InvokeFn = tauriInvoke,
): Promise<void> {
  return invokeFn<void>('connect_sonarr', { url, apiKey });
}

export function disconnectSonarr(invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('disconnect_sonarr');
}

export function getSonarrStatus(invokeFn: InvokeFn = tauriInvoke): Promise<SonarrStatus> {
  return invokeFn<SonarrStatus>('get_sonarr_status');
}

export function importSonarrSeries(invokeFn: InvokeFn = tauriInvoke): Promise<SonarrImportReport> {
  return invokeFn<SonarrImportReport>('import_sonarr_series');
}

export interface SonarrSeriesListRow {
  sonarr_id: number;
  title: string;
  poster_url: string | null;
  episode_count: number;
  anime_id: number | null;
  confidence: number | null;
  anime_title: string | null;
}

export function listSonarrSeries(invokeFn: InvokeFn = tauriInvoke): Promise<SonarrSeriesListRow[]> {
  return invokeFn<SonarrSeriesListRow[]>('list_sonarr_series');
}

export interface SonarrTagOption {
  id: number;
  label: string;
  series_count: number;
}

/** Tags defined in Sonarr, sorted by label, with how many series carry each. */
export function listSonarrTags(invokeFn: InvokeFn = tauriInvoke): Promise<SonarrTagOption[]> {
  return invokeFn<SonarrTagOption[]>('list_sonarr_tags');
}

export function testSonarrConnection(url: string, apiKey: string, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('test_sonarr_connection', { url, apiKey });
}

export function getSonarrAvailability(
  animeId: number,
  invokeFn: InvokeFn = tauriInvoke,
): Promise<SonarrAvailability | null> {
  return invokeFn<SonarrAvailability | null>('get_sonarr_availability', { animeId: animeId });
}

/// Library shows whose Sonarr series is unmonitored.
export function getUnmonitoredAnimeIds(invokeFn: InvokeFn = tauriInvoke): Promise<number[]> {
  return invokeFn<number[]>('get_unmonitored_anime_ids');
}

export function remapSonarr(
  sonarrId: number,
  animeId: number | null,
  invokeFn: InvokeFn = tauriInvoke,
): Promise<void> {
  return invokeFn<void>('remap_sonarr', { sonarrId: sonarrId, animeId: animeId });
}

export interface CalendarEntry {
  anime_id: number;
  title: string;
  image_url: string | null;
  episode_count: number | null;
  progress: number | null;
  next_episode: number | null;
  airing_at: number | null;
  time_until_airing: number | null;
  has_file: boolean;
  watched: boolean;
}

export interface WatchHistoryEntry {
  id: number;
  anime_id: number;
  anime_title: string;
  episode: number;
  file_path: string | null;
  player: string | null;
  watched_at: number;
  source: string;
}

export function getWatchHistory(query?: string, limit?: number, offset?: number, invokeFn: InvokeFn = tauriInvoke): Promise<WatchHistoryEntry[]> {
  return invokeFn<WatchHistoryEntry[]>('get_watch_history', { query: query ?? null, limit: limit ?? 100, offset: offset ?? 0 });
}

export function getCalendar(invokeFn: InvokeFn = tauriInvoke): Promise<CalendarEntry[]> {
  return invokeFn<CalendarEntry[]>('get_calendar');
}

/** Rebuild the calendar now instead of serving the cached one. */
export function refreshCalendar(invokeFn: InvokeFn = tauriInvoke): Promise<CalendarEntry[]> {
  return invokeFn<CalendarEntry[]>('refresh_calendar');
}

export interface ContinueWatchingEntry {
  anime_id: number;
  anime_title: string;
  image_url: string | null;
  watched_episodes: number;
  episode_count: number | null;
  last_watched_at: number;
}

export function searchSonarrEpisode(animeId: number, episode: number, invokeFn: InvokeFn = tauriInvoke): Promise<string> {
  return invokeFn<string>('search_sonarr_episode', { animeId, episode });
}

export type CoverageRow = {
  anime_id: number;
  title: string;
  image_url: string | null;
  list_status: string;
} & (
  | { state: 'covered'; sonarr_id: number; via: 'mapping' | 'link' | 'title' }
  | { state: 'missing' }
  | { state: 'ignored' }
);

export interface SonarrCoverageResponse {
  reachable: boolean;
  error: string | null;
  rows: CoverageRow[];
}

export interface SonarrCandidate {
  tvdb_id: number;
  title: string;
  year: number | null;
  season_count: number;
  poster_url: string | null;
  overview: string | null;
  in_sonarr: boolean;
  sonarr_id: number | null;
}

/** Coverage of every Watching/Planning show by a Sonarr series. */
export function getSonarrCoverage(invokeFn: InvokeFn = tauriInvoke): Promise<SonarrCoverageResponse> {
  return invokeFn<SonarrCoverageResponse>('get_sonarr_coverage');
}

export function getSonarrCoverageFor(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<CoverageRow | null> {
  return invokeFn<CoverageRow | null>('get_sonarr_coverage_for', { animeId });
}

export function lookupSonarrCandidates(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<SonarrCandidate[]> {
  return invokeFn<SonarrCandidate[]>('lookup_sonarr_candidates', { animeId });
}

/** The series behind a pasted TVDB ID or thetvdb.com link, for when the name search misses it. */
export function lookupSonarrByTvdb(input: string, invokeFn: InvokeFn = tauriInvoke): Promise<SonarrCandidate[]> {
  return invokeFn<SonarrCandidate[]>('lookup_sonarr_by_tvdb', { input });
}

export function linkSonarrCoverage(animeId: number, sonarrId: number, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('link_sonarr_coverage', { animeId, sonarrId });
}

export function ignoreSonarrCoverage(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('ignore_sonarr_coverage', { animeId });
}

export function unignoreSonarrCoverage(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('unignore_sonarr_coverage', { animeId });
}

/** Add the series to Sonarr with the AniList import list's settings; returns its Sonarr id. */
export function addToSonarr(animeId: number, tvdbId: number, invokeFn: InvokeFn = tauriInvoke): Promise<number> {
  return invokeFn<number>('add_to_sonarr', { animeId, tvdbId });
}

export interface UpdateInfo {
  current: string;
  latest: string;
  url: string;
  update_available: boolean;
}

export function checkForUpdate(invokeFn: InvokeFn = tauriInvoke): Promise<UpdateInfo> {
  return invokeFn<UpdateInfo>('check_for_update');
}

export interface ReadyToWatchEntry {
  anime_id: number;
  title: string;
  image_url: string | null;
  next_episode: number;
  ready_count: number;
  watched_episodes: number;
  episode_count: number | null;
}

export function getReadyToWatch(invokeFn: InvokeFn = tauriInvoke): Promise<ReadyToWatchEntry[]> {
  return invokeFn<ReadyToWatchEntry[]>('get_ready_to_watch');
}

export interface CollectionEntry {
  anime_id: number;
  title: string;
  image_url: string | null;
  status: string;
  watched_episodes: number;
  episode_count: number | null;
  downloaded_count: number;
  max_downloaded_episode: number;
  next_unwatched_episode: number | null;
  next_episode_path: string | null;
  new_count: number;
  last_indexed_at: number;
}

export function getCollection(invokeFn: InvokeFn = tauriInvoke): Promise<CollectionEntry[]> {
  return invokeFn<CollectionEntry[]>('get_collection');
}

export function getContinueWatching(invokeFn: InvokeFn = tauriInvoke): Promise<ContinueWatchingEntry[]> {
  return invokeFn<ContinueWatchingEntry[]>('continue_watching');
}

export interface ScoreBucket {
  range: string;
  count: number;
}

export interface AnimeStats {
  score_distribution: ScoreBucket[];
  total_anime: number;
  total_episodes_watched: number;
  total_rewatches: number;
  avg_score: number;
  episodes_today: number;
  episodes_this_week: number;
}

export function getStatistics(invokeFn: InvokeFn = tauriInvoke): Promise<AnimeStats> {
  return invokeFn<AnimeStats>('get_statistics');
}

export interface SeasonAnimeEntry {
  id: number;
  title: string;
  image_url: string | null;
  episodes: number | null;
  status: string | null;
  format: string | null;
  average_score: number | null;
  popularity: number | null;
}

export function searchAnime(query: string, invokeFn: InvokeFn = tauriInvoke): Promise<SeasonAnimeEntry[]> {
  return invokeFn<SeasonAnimeEntry[]>('search_anime', { query });
}

export function getSeasonAnime(season: string, year: number, genre?: string, invokeFn: InvokeFn = tauriInvoke): Promise<SeasonAnimeEntry[]> {
  return invokeFn<SeasonAnimeEntry[]>('get_season_anime', { season, year, genre: genre ?? null });
}

export interface FutureAnimeEntry extends SeasonAnimeEntry {
  season: string | null;
  season_year: number | null;
  start_year: number | null;
}

export function getFutureAnime(genre?: string, invokeFn: InvokeFn = tauriInvoke): Promise<FutureAnimeEntry[]> {
  return invokeFn<FutureAnimeEntry[]>('get_future_anime', { genre: genre ?? null });
}

/**
 * Season key for the Future Seasons page, which has no season/year of its own.
 * Must match the sentinel the backend stores under.
 */
export const FUTURE_SEASON_KEY = '__FUTURE__';

export interface SeasonDiff {
  /** No baseline recorded yet — the caller must flag nothing. */
  first_visit: boolean;
  /** Ids in the listing that were not previously recorded. */
  new_ids: number[];
}

/**
 * Compare a fetched season listing against what has been seen before.
 *
 * `record` must be false when a genre filter is active: that listing holds only
 * part of the season, and baselining it would mark everything else new next time.
 */
export function diffSeason(
  season: string,
  year: number,
  ids: number[],
  record: boolean,
  invokeFn: InvokeFn = tauriInvoke,
): Promise<SeasonDiff> {
  return invokeFn<SeasonDiff>('diff_season', { season, year, ids, record });
}

export function triggerSync(invokeFn: InvokeFn = tauriInvoke): Promise<SyncResult> {
  return invokeFn<SyncResult>('trigger_sync');
}

export function getSyncStatus(invokeFn: InvokeFn = tauriInvoke): Promise<AniListSyncStatus> {
  return invokeFn<AniListSyncStatus>('get_sync_status');
}

/** Put blocked AniList sync rows back in the queue; resolves to how many were reset. */
export function retryBlockedSync(invokeFn: InvokeFn = tauriInvoke): Promise<number> {
  return invokeFn<number>('retry_blocked_sync');
}

export function searchLibrary(
  query: string,
  statusFilter?: string | null,
  limit?: number,
  offset?: number,
  invokeFn: InvokeFn = tauriInvoke,
): Promise<LibraryEntry[]> {
  return invokeFn<LibraryEntry[]>('search_library', {
    query,
    statusFilter: statusFilter ?? null,
    limit: limit ?? 50,
    offset: offset ?? 0,
  });
}

export function getLibraryStats(invokeFn: InvokeFn = tauriInvoke): Promise<LibraryStats> {
  return invokeFn<LibraryStats>('get_library_stats');
}

// Full set of anime ids that have a list entry (any status) — unpaginated,
// for "is this anime in my library?" membership checks (season/search grids).
export function getLibraryIds(invokeFn: InvokeFn = tauriInvoke): Promise<number[]> {
  return invokeFn<number[]>('get_library_ids');
}

export function fetchAnimeDetail(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<AnimeDetail> {
  return invokeFn<AnimeDetail>('fetch_anime_detail', { animeId: animeId });
}

export interface NextAiring {
  episode: number;
  airing_at: number;
  time_until_airing: number;
}

export function getNextAiring(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<NextAiring | null> {
  return invokeFn<NextAiring | null>('get_next_airing', { animeId });
}

export interface RelationEntry {
  id: number;
  title: string;
  relation_type: string;
  format: string | null;
  status: string | null;
  image_url: string | null;
}

export function getAnimeRelations(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<RelationEntry[]> {
  return invokeFn<RelationEntry[]>('get_anime_relations', { animeId });
}

export function deleteAnime(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('delete_anime', { animeId });
}

export function updateListEntry(
  animeId: number,
  updates: { status?: string | null; watched_episodes?: number | null; score?: number | null },
  invokeFn: InvokeFn = tauriInvoke,
): Promise<void> {
  return invokeFn<void>('update_list_entry', {
    animeId: animeId,
    status: updates.status ?? null,
    watchedEpisodes: updates.watched_episodes ?? null,
    score: updates.score ?? null,
  });
}

export function getLibraryFolders(invokeFn: InvokeFn = tauriInvoke): Promise<string[]> {
  return invokeFn<string[]>('get_library_folders');
}

export function setLibraryFolders(folders: string[], invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('set_library_folders', { folders });
}

export function scanLibraryFolders(invokeFn: InvokeFn = tauriInvoke): Promise<LibraryScanReport> {
  return invokeFn<LibraryScanReport>('scan_library_folders');
}

export function rescanAnimeFiles(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<LibraryScanReport> {
  return invokeFn<LibraryScanReport>('rescan_anime_files', { animeId });
}

export function getEpisodeFiles(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<FileIndexEntry[]> {
  return invokeFn<FileIndexEntry[]>('get_episode_files', { animeId });
}

/** Episode files for many anime in one call. Anime with no files are absent. */
export async function getEpisodeFilesBulk(
  animeIds: number[],
  invokeFn: InvokeFn = tauriInvoke,
): Promise<Map<number, FileIndexEntry[]>> {
  if (animeIds.length === 0) return new Map();
  const byId = await invokeFn<Record<string, FileIndexEntry[]>>('get_episode_files_bulk', { animeIds });
  return new Map(Object.entries(byId).map(([id, files]) => [Number(id), files]));
}

export function getSeriesDiskSize(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<number> {
  return invokeFn<number>('get_series_disk_size', { animeId });
}

export function repairAnimeFileMappings(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<FileMappingRepairReport> {
  return invokeFn<FileMappingRepairReport>('repair_anime_file_mappings', { animeId });
}

export function openEpisodeFile(path: string, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('open_episode_file', { path });
}

export function openContainingFolder(path: string, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('open_containing_folder', { path });
}

export function pickFolder(invokeFn: InvokeFn = tauriInvoke): Promise<string | null> {
  return invokeFn<string | null>('pick_folder');
}

/** Files mapped, and subfolders that couldn't be read (their files weren't mapped). */
export interface MapFolderReport {
  mapped: number;
  unreadable: string[];
}

export function mapFolderToAnime(folder: string, animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<MapFolderReport> {
  return invokeFn<MapFolderReport>('map_folder_to_anime', { folder, animeId });
}

export interface UpNext {
  anime_id: number;
  title: string;
  image_url: string | null;
  episode: number;
  file_path: string;
}

export function getUpNext(animeId: number, after?: number, invokeFn: InvokeFn = tauriInvoke): Promise<UpNext | null> {
  return invokeFn<UpNext | null>('get_up_next', { animeId, after: after ?? null });
}

export function notifyUpNext(title: string, episode: number, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('notify_up_next', { title, episode });
}

// ── Cleanup after dropping a show, and undoing it ───────────────────────────

export interface CleanupSonarrSeries {
  sonarr_id: number;
  title: string;
  monitored: boolean;
  /** Other Watching/Planning shows this series also covers. */
  shared_with: string[];
  /** Every other library show in this series, whatever its status. */
  also_covers: string[];
}

export interface StatusChangePreview {
  anime_id: number;
  sonarr: CleanupSonarrSeries | null;
  /** Not in Sonarr and not ignored by the coverage check. */
  sonarr_missing: boolean;
  sonarr_error: string | null;
  file_count: number;
  total_bytes: number;
}

export interface DeleteFilesReport {
  deleted: string[];
  freed_bytes: number;
  failed: string[];
}

export function getStatusChangePreview(animeIds: number[], invokeFn: InvokeFn = tauriInvoke): Promise<StatusChangePreview[]> {
  return invokeFn<StatusChangePreview[]>('get_status_change_preview', { animeIds });
}

export function setSonarrMonitored(sonarrId: number, monitored: boolean, search: boolean, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('set_sonarr_monitored', { sonarrId, monitored, search });
}

export function removeFromSonarr(sonarrId: number, deleteFiles: boolean, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('remove_from_sonarr', { sonarrId, deleteFiles });
}

export function deleteAnimeFiles(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<DeleteFilesReport> {
  return invokeFn<DeleteFilesReport>('delete_anime_files', { animeId });
}

/** One item of Sonarr's download queue, for a show in the library. */
export interface DownloadEntry {
  anime_id: number;
  title: string;
  image_url: string | null;
  episode: number | null;
  percent: number;
  state: 'downloading' | 'queued' | 'paused' | 'importing' | 'attention';
  seconds_left: number | null;
}

export function getDownloadQueue(invokeFn: InvokeFn = tauriInvoke): Promise<DownloadEntry[]> {
  return invokeFn<DownloadEntry[]>('get_download_queue');
}

export interface UnlistedShow {
  anime_id: number;
  title: string;
  image_url: string | null;
  episode: number;
}

/** The show being played when it isn't on the list and is worth asking about. */
export function findUnlistedShow(file: string, windowTitle: string | null, invokeFn: InvokeFn = tauriInvoke): Promise<UnlistedShow | null> {
  return invokeFn<UnlistedShow | null>('find_unlisted_show', { file, windowTitle });
}

export function dismissUnlistedShow(animeId: number, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('dismiss_unlisted_show', { animeId });
}

export function notifyUnlistedShow(title: string, invokeFn: InvokeFn = tauriInvoke): Promise<void> {
  return invokeFn<void>('notify_unlisted_show', { title });
}

export interface TrackAsReport {
  /** The episode that had been recorded for the wrong show, now undone. */
  took_back: number | null;
  /** AniList may still list the wrong show; AniVault can't remove it there. */
  still_on_anilist: boolean;
}

/** Track a file as the given show. `episode` 0 means unknown. */
export function trackAs(
  file: string, animeId: number, episode: number, insteadOf: number | null, watched: boolean, invokeFn: InvokeFn = tauriInvoke,
): Promise<TrackAsReport> {
  return invokeFn<TrackAsReport>('track_as', { file, animeId, episode, insteadOf, watched });
}

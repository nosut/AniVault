<script lang="ts">
  import ErrorNotice from './ErrorNotice.svelte';
  import { explainError, explainFailures, type ExplainedError, type StepFailure } from './errors';
  import { activateOnKey } from './a11y';
  import { onMount, onDestroy, createEventDispatcher } from 'svelte';
  import {
    getLibraryStats, getContinueWatching, getReadyToWatch, getCalendar,
    getAniListConnectionStatus, getSyncStatus, getSonarrStatus, searchSonarrEpisode,
    getSonarrCoverage, ignoreSonarrCoverage, unignoreSonarrCoverage, type CoverageRow, type SonarrCoverageResponse,
    type LibraryStats, type ContinueWatchingEntry, type ReadyToWatchEntry,
    type CalendarEntry, type AniListSyncStatus, type EngineEvent,
  } from './api';
  import { episodeMarker } from './calendarUi';
  import { downloadLabel, downloads, downloadsFailed, findDownload, startDownloadPolling } from './downloads';
  import { airedAgoShort, isSameLocalDay, syncPill, todayRowLabel } from './homeUi';
  import RecognitionCard from './RecognitionCard.svelte';
  import SonarrAddDialog from './SonarrAddDialog.svelte';
  import { ignoredRows, missingRows } from './sonarrCoverageUi';

  const dispatch = createEventDispatcher<{ select: { anime_id: number }; navigate: { view: string } }>();

  export let events: EngineEvent[] = [];

  let stats: LibraryStats | null = null;
  let continueEntries: ContinueWatchingEntry[] = [];
  let readyEntries: ReadyToWatchEntry[] = [];
  let calendarEntries: CalendarEntry[] = [];
  let connected = false;
  let syncStatus: AniListSyncStatus | null = null;
  let sonarrConnected = false;
  let loading = true;

  let coverage: SonarrCoverageResponse | null = null;

  // Sources that failed on the last load (sections would otherwise just look
  // empty), and failures of buttons on this page.
  type ActionError = ExplainedError & { items?: string[]; retry?: () => void };
  let loadError: ActionError | null = null;
  // Sections whose source failed: they must not claim to be empty.
  let failedParts = { continue: false, calendar: false, ready: false };
  let actionError: ActionError | null = null;
  $: notInSonarr = coverage?.reachable ? missingRows(coverage.rows) : [];
  $: ignoredShows = coverage?.reachable ? ignoredRows(coverage.rows) : [];
  let addingFor: CoverageRow | null = null;
  let showIgnored = false;

  async function loadCoverage() {
    try {
      coverage = await getSonarrCoverage();
    } catch (e) {
      coverage = null;
      actionError = { ...explainError("AniVault couldn't check which shows are missing from Sonarr.", e), retry: loadCoverage };
    }
  }

  function setRowState(animeId: number, state: 'missing' | 'ignored') {
    if (coverage) {
      coverage = {
        ...coverage,
        rows: coverage.rows.map((r) => (r.anime_id === animeId ? { ...r, state } as CoverageRow : r)),
      };
    }
  }

  const coverageTitle = (animeId: number) => coverage?.rows.find((r) => r.anime_id === animeId)?.title ?? 'That show';

  async function ignoreShow(animeId: number) {
    actionError = null;
    try {
      await ignoreSonarrCoverage(animeId);
      setRowState(animeId, 'ignored');
    } catch (e) {
      actionError = { ...explainError(`"${coverageTitle(animeId)}" couldn't be ignored.`, e), retry: () => ignoreShow(animeId) };
    }
  }

  // An ignored show goes back to the missing list; if Sonarr has since gained
  // it, the next coverage load marks it covered instead.
  async function showAgain(animeId: number) {
    actionError = null;
    try {
      await unignoreSonarrCoverage(animeId);
      setRowState(animeId, 'missing');
    } catch (e) {
      actionError = { ...explainError(`"${coverageTitle(animeId)}" couldn't be shown again.`, e), retry: () => showAgain(animeId) };
    }
  }

  // Per-row state for the Get (Sonarr search) buttons on missing rows.
  let fetchState: Record<string, 'searching' | 'sent' | 'error'> = {};

  async function requestEpisode(animeId: number, episode: number) {
    const key = `${animeId}:${episode}`;
    fetchState = { ...fetchState, [key]: 'searching' };
    actionError = null;
    try {
      await searchSonarrEpisode(animeId, episode);
      fetchState = { ...fetchState, [key]: 'sent' };
    } catch (e) {
      fetchState = { ...fetchState, [key]: 'error' };
      const title = calendarEntries.find((c) => c.anime_id === animeId)?.title ?? 'that show';
      actionError = {
        ...explainError(`Sonarr couldn't search for episode ${episode} of "${title}".`, e),
        retry: () => requestEpisode(animeId, episode),
      };
    }
  }

  const fetchLabels = { searching: '…', sent: 'Sent ✓', error: 'Failed' } as const;

  let now = Math.floor(Date.now() / 1000);
  let ticker: ReturnType<typeof setInterval>;

  let loadGeneration = 0;

  // `quiet` refreshes in place (no skeleton flash) when an engine event arrives.
  async function load(quiet = false) {
    const generation = ++loadGeneration;
    if (!quiet) loading = true;
    // Each source is independent; a failure in one leaves the others alive.
    const [statsR, contR, readyR, calR, connR, syncR, sonarrR] = await Promise.allSettled([
      getLibraryStats(), getContinueWatching(), getReadyToWatch(), getCalendar(),
      getAniListConnectionStatus(), getSyncStatus(), getSonarrStatus(),
    ]);
    // A newer load started while this one was waiting: let it win.
    if (generation !== loadGeneration) return;
    if (statsR.status === 'fulfilled') stats = statsR.value;
    if (contR.status === 'fulfilled') continueEntries = contR.value;
    if (readyR.status === 'fulfilled') readyEntries = readyR.value;
    if (calR.status === 'fulfilled') calendarEntries = calR.value;
    if (connR.status === 'fulfilled') connected = connR.value;
    if (syncR.status === 'fulfilled') syncStatus = syncR.value;
    if (sonarrR.status === 'fulfilled') sonarrConnected = sonarrR.value.connected;
    const failed: StepFailure[] = [];
    const parts: [PromiseSettledResult<unknown>, string][] = [
      [statsR, 'Your library totals'], [contR, 'Jump back in'], [readyR, 'Ready to watch'],
      [calR, "Today's episodes"], [connR, 'Your AniList connection'], [syncR, 'Your AniList sync status'],
      [sonarrR, 'Your Sonarr connection'],
    ];
    for (const [result, label] of parts) {
      if (result.status === 'rejected') failed.push({ what: `${label} couldn't be loaded.`, error: result.reason });
    }
    failedParts = {
      continue: contR.status === 'rejected',
      calendar: calR.status === 'rejected',
      ready: readyR.status === 'rejected',
    };
    loadError = failed.length > 0
      ? { ...explainFailures("Part of your dashboard couldn't be loaded, so some sections may be empty or out of date.", failed), retry: () => load() }
      : null;
    if (sonarrConnected && !quiet) loadCoverage();
    loading = false;
  }

  onMount(() => {
    load();
    ticker = setInterval(() => { now = Math.floor(Date.now() / 1000); }, 1000);
  });
  onDestroy(() => clearInterval(ticker));
  onMount(startDownloadPolling);

  // Watching an episode or a library scan changes every section; refresh then.
  function reloadOnEngineEvents(evs: EngineEvent[]) {
    if (evs?.some((e) => 'ProgressAdvanced' in e || 'LibraryUpdated' in e || 'ListChanged' in e)) void load(true);
  }
  $: reloadOnEngineEvents(events);

  $: pill = syncPill(connected, syncStatus);

  $: todayEntries = calendarEntries
    .filter(e => e.airing_at != null && isSameLocalDay(e.airing_at, now))
    .sort((a, b) => (a.airing_at ?? 0) - (b.airing_at ?? 0));

  // Next upcoming episode after today, for the "nothing airs today" hint.
  $: nextUpcoming = calendarEntries
    .filter(e => e.airing_at != null && e.airing_at > now && !isSameLocalDay(e.airing_at, now))
    .sort((a, b) => (a.airing_at ?? 0) - (b.airing_at ?? 0))[0] ?? null;

  $: missingEntries = calendarEntries
    // Without a number there's no telling whether the episode is downloaded.
    .filter(e => e.airing_at != null && e.airing_at <= now && !e.has_file && !e.watched && e.next_episode != null)
    .sort((a, b) => (a.airing_at ?? 0) - (b.airing_at ?? 0))
    .slice(0, 8);

  // anime_id → ready info, for the "Ep N ready" label on continue cards.
  $: readyById = new Map(readyEntries.map(r => [r.anime_id, r]));
  // (anime_id, episode) aired without a file, for the "not downloaded" label.
  $: missingSet = new Set(
    calendarEntries
      .filter(e => e.airing_at != null && e.airing_at <= now && !e.has_file && !e.watched && e.next_episode != null)
      .map(e => `${e.anime_id}:${e.next_episode}`),
  );

  function nextEpLabel(entry: ContinueWatchingEntry): { text: string; ready: boolean } | null {
    const ready = readyById.get(entry.anime_id);
    if (ready) return { text: `Ep ${ready.next_episode} ready ▸`, ready: true };
    const next = entry.watched_episodes + 1;
    if (missingSet.has(`${entry.anime_id}:${next}`)) return { text: `Ep ${next} not downloaded`, ready: false };
    return null;
  }

  function select(animeId: number) {
    if (animeId > 0) dispatch('select', { anime_id: animeId });
  }

  const dayFmt = new Intl.DateTimeFormat(undefined, { weekday: 'long', month: 'long', day: 'numeric' });
  const shortDayFmt = new Intl.DateTimeFormat(undefined, { weekday: 'short' });
</script>

<div class="home">
  <header class="home-head">
    <h1>Home</h1>
    <div class="head-right">
      <button class="pill" on:click={() => dispatch('navigate', { view: 'settings' })}>
        AniList <span class="pill-state" class:ok={pill.ok} class:bad={!pill.ok}>● {pill.text}</span>
      </button>
      {#if stats}
        <span class="pill">{stats.total} in library</span>
      {/if}
    </div>
  </header>

  {#if loadError}
    <ErrorNotice {...loadError} on:dismiss={() => (loadError = null)} />
  {/if}
  {#if actionError}
    <ErrorNotice {...actionError} on:dismiss={() => (actionError = null)} />
  {/if}

  <RecognitionCard {events} />

  <section data-testid="jump-back-in">
    <h3>Jump back in</h3>
    {#if loading}
      <div class="skeleton-row"></div>
    {:else if continueEntries.length === 0 && !failedParts.continue}
      <p class="muted">No anime in progress. Start watching to see them here.</p>
    {:else}
      <div class="cw-grid">
        {#each continueEntries as entry (entry.anime_id)}
          {@const label = nextEpLabel(entry)}
          <div class="cw-card" tabindex="0" role="button" on:click={() => select(entry.anime_id)} on:keydown={activateOnKey(() => select(entry.anime_id))}>
            {#if entry.image_url}
              <img class="thumb" src={entry.image_url} alt={entry.anime_title} loading="lazy" />
            {:else}
              <div class="thumb placeholder"></div>
            {/if}
            <div class="cw-info">
              <p class="cw-title">{entry.anime_title}</p>
              <div class="bar"><i style="width: {entry.episode_count ? Math.min(100, entry.watched_episodes / entry.episode_count * 100) : 0}%"></i></div>
              <div class="cw-meta">
                <span>{entry.watched_episodes} / {entry.episode_count ?? '?'}</span>
                {#if label}
                  <span class:next-up={label.ready} class:muted={!label.ready}>{label.text}</span>
                {/if}
              </div>
            </div>
          </div>
        {/each}
      </div>
    {/if}
  </section>

  <section data-testid="airing-today">
    <h3>Airing today <span class="count">{dayFmt.format(new Date(now * 1000))}</span></h3>
    {#if loading}
      <div class="skeleton-row"></div>
    {:else if todayEntries.length === 0 && !failedParts.calendar}
      <p class="muted">
        Nothing airs today{#if nextUpcoming} — next: {nextUpcoming.title}, {shortDayFmt.format(new Date((nextUpcoming.airing_at ?? 0) * 1000))}{/if}
      </p>
    {:else}
      <div class="today-list">
        {#each todayEntries as entry (`${entry.anime_id}:${entry.next_episode}:${entry.airing_at}`)}
          {@const marker = episodeMarker(entry, now, !!findDownload($downloads, entry.anime_id, entry.next_episode))}
          <button class="today-row" on:click={() => select(entry.anime_id)}>
            <span class="dot {marker}"></span>
            <span class="today-title">{entry.title}</span>
            {#if entry.next_episode}<span class="today-ep">Ep {entry.next_episode}</span>{/if}
            {#if entry.airing_at != null}
              <span class="when" class:soon={entry.airing_at > now}>{todayRowLabel(entry.airing_at, now)}</span>
            {/if}
          </button>
        {/each}
      </div>
    {/if}
  </section>

  {#if $downloads.length > 0 || ($downloadsFailed && sonarrConnected)}
    <section data-testid="downloads">
      <h3>Downloading <span class="count">from Sonarr</span></h3>
      {#if $downloads.length === 0}
        <p class="muted">Sonarr didn't answer, so its downloads can't be shown right now.</p>
      {:else}
        <div class="today-list">
          {#each $downloads as d}
            <button class="today-row" on:click={() => select(d.anime_id)}>
              <span class="dot downloading"></span>
              <span class="today-title">{d.title}</span>
              {#if d.episode != null}<span class="today-ep">Ep {d.episode}</span>{/if}
              <span class="bar dl-bar"><i style="width: {d.percent}%"></i></span>
              <span class="when" class:attention={d.state === 'attention'}>{downloadLabel(d)}</span>
            </button>
          {/each}
        </div>
      {/if}
    </section>
  {/if}

  <div class="cols">
    <section data-testid="ready-to-watch">
      <h3>Ready to watch <span class="count">unwatched episodes in your library</span></h3>
      {#if loading}
        <div class="skeleton-row"></div>
      {:else if readyEntries.length === 0 && !failedParts.ready}
        <p class="muted">Nothing queued up — new downloads show here when the next unwatched episode is on disk.</p>
      {:else}
        <div class="ready-grid">
          {#each readyEntries as entry (entry.anime_id)}
            <div class="ready-card" tabindex="0" role="button" on:click={() => select(entry.anime_id)} on:keydown={activateOnKey(() => select(entry.anime_id))}>
              {#if entry.image_url}
                <img class="thumb" src={entry.image_url} alt={entry.title} loading="lazy" />
              {:else}
                <div class="thumb placeholder"></div>
              {/if}
              <div class="cw-info">
                <p class="cw-title">{entry.title}</p>
                <div class="cw-meta">
                  <span>{entry.ready_count === 1 ? 'Next unwatched' : `${entry.ready_count} episodes ready`}</span>
                </div>
              </div>
              <span class="ep-chip">Ep {entry.next_episode}</span>
            </div>
          {/each}
        </div>
      {/if}
    </section>

    <section data-testid="missing-downloads">
      <h3>Missing downloads <span class="count">aired, not in library</span></h3>
      {#if loading}
        <div class="skeleton-row"></div>
      {:else if missingEntries.length === 0 && !failedParts.calendar}
        <p class="muted">All caught up — every aired episode is in your library.</p>
      {:else}
        <div class="missing-list">
          {#each missingEntries as entry (`${entry.anime_id}:${entry.next_episode}`)}
            {@const state = fetchState[`${entry.anime_id}:${entry.next_episode}`]}
            {@const download = findDownload($downloads, entry.anime_id, entry.next_episode)}
            <div
              class="missing-row"
              role="button"
              tabindex="0"
              on:click={() => select(entry.anime_id)}
              on:keydown={activateOnKey(() => select(entry.anime_id))}
            >
              <span class="dot {download ? 'downloading' : 'missing'}"></span>
              <span class="missing-title">{entry.title}</span>
              {#if entry.next_episode}<span class="missing-ep">Ep {entry.next_episode}</span>{/if}
              {#if entry.airing_at != null}<span class="aired-ago">{airedAgoShort(entry.airing_at, now)}</span>{/if}
              {#if download}
                <span class="when">{download.state === 'downloading' ? `${download.percent}%` : downloadLabel(download)}</span>
              {:else if sonarrConnected && entry.next_episode}
                <button
                  class="get-btn"
                  class:sent={state === 'sent'}
                  class:failed={state === 'error'}
                  disabled={state === 'searching' || state === 'sent'}
                  title="Ask Sonarr to search for this episode"
                  on:click|stopPropagation={() => entry.next_episode && requestEpisode(entry.anime_id, entry.next_episode)}
                >{state ? fetchLabels[state] : 'Get'}</button>
              {/if}
            </div>
          {/each}
        </div>
      {/if}
    </section>

    {#if sonarrConnected && coverage && (!coverage.reachable || notInSonarr.length > 0 || ignoredShows.length > 0)}
      <section data-testid="not-in-sonarr">
        <h3>Not in Sonarr <span class="count">watching or planned, no Sonarr series</span></h3>
        {#if !coverage.reachable}
          <p class="muted">Sonarr unreachable, so coverage can't be checked right now.</p>
        {:else}
          <div class="missing-list">
            {#each notInSonarr as row (row.anime_id)}
              <div class="missing-row">
                <span class="dot missing"></span>
                <span class="missing-title">{row.title}</span>
                <button class="get-btn" on:click={() => (addingFor = row)}>Add</button>
                <button
                  class="get-btn"
                  data-testid="ignore-btn"
                  title="Don't flag this show again"
                  on:click={() => ignoreShow(row.anime_id)}
                >Ignore</button>
              </div>
              {#if addingFor?.anime_id === row.anime_id}
                <SonarrAddDialog
                  animeId={row.anime_id}
                  title={row.title}
                  on:close={() => (addingFor = null)}
                  on:done={() => { addingFor = null; loadCoverage(); }}
                />
              {/if}
            {/each}
          </div>
          {#if ignoredShows.length > 0}
            <button
              class="ignored-toggle"
              data-testid="ignored-toggle"
              aria-expanded={showIgnored}
              on:click={() => (showIgnored = !showIgnored)}
            >{showIgnored ? 'Hide ignored' : `Ignored (${ignoredShows.length})`}</button>
            {#if showIgnored}
              <div class="missing-list">
                {#each ignoredShows as row (row.anime_id)}
                  <div class="missing-row">
                    <span class="missing-title muted">{row.title}</span>
                    <button
                      class="get-btn"
                      data-testid="unignore-btn"
                      title="Flag this show again if Sonarr doesn't have it"
                      on:click={() => showAgain(row.anime_id)}
                    >Show again</button>
                  </div>
                {/each}
              </div>
            {/if}
          {/if}
        {/if}
      </section>
    {/if}
  </div>
</div>

<style>
  .home { display: flex; flex-direction: column; gap: 1.5rem; padding: 1.25rem; container-type: inline-size; }

  .home-head { display: flex; align-items: center; justify-content: space-between; gap: 1rem; flex-wrap: wrap; }
  .home-head h1 { margin: 0; font-size: 1.25rem; font-weight: 700; letter-spacing: -0.01em; }
  .head-right { display: flex; align-items: center; gap: 0.6rem; }
  .pill { font-size: 0.75rem; padding: 0.25rem 0.7rem; border-radius: 999px; border: 1px solid rgba(var(--color-accent-rgb),0.25); color: var(--color-muted); background: transparent; }
  button.pill { cursor: pointer; }
  button.pill:hover { background: rgba(var(--color-accent-rgb),0.1); }
  .pill-state.ok { color: var(--color-success); }
  .pill-state.bad { color: var(--color-warning); }

  h3 { font-size: 0.95rem; margin: 0 0 0.6rem; }
  .ignored-toggle { background: none; border: none; padding: 0.4rem 0 0; color: var(--color-muted); font-size: 0.8rem; cursor: pointer; }
  .ignored-toggle:hover { color: inherit; text-decoration: underline; }
  .count { color: var(--color-muted); font-weight: 400; font-size: 0.85rem; margin-left: 0.4rem; }
  .muted { color: var(--color-muted); font-size: 0.85rem; }

  .cw-grid, .ready-grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(15rem, 100%), 1fr)); gap: 0.7rem; }
  .cw-card, .ready-card { display: flex; gap: 0.7rem; padding: 0.55rem; border: 1px solid rgba(var(--color-accent-rgb),0.12); border-radius: 10px; background: rgba(255,255,255,0.03); cursor: pointer; transition: border-color 0.15s; }
  .cw-card:hover, .ready-card:hover { border-color: rgba(var(--color-accent-rgb),0.3); }
  .ready-card { border-color: rgba(var(--color-success-rgb),0.25); background: rgba(var(--color-success-rgb),0.05); }
  .ready-card:hover { border-color: rgba(var(--color-success-rgb),0.55); }

  .thumb { width: 3rem; height: 4.2rem; border-radius: 6px; object-fit: cover; flex-shrink: 0; }
  .thumb.placeholder { background: rgba(var(--color-accent-rgb),0.12); }
  .cw-info { min-width: 0; flex: 1; display: flex; flex-direction: column; gap: 0.3rem; justify-content: center; }
  .cw-title { font-size: 0.85rem; font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; margin: 0; }
  .bar { height: 0.3rem; border-radius: 2px; background: rgba(255,255,255,0.08); overflow: hidden; }
  .bar i { display: block; height: 100%; background: rgba(var(--color-accent-rgb),0.55); }
  .cw-meta { display: flex; justify-content: space-between; gap: 0.5rem; font-size: 0.72rem; color: var(--color-muted); }
  .next-up { color: var(--color-success); font-weight: 600; }
  .ep-chip { align-self: center; flex-shrink: 0; font-size: 0.72rem; font-weight: 700; color: var(--color-success); background: rgba(var(--color-success-rgb),0.15); border-radius: 999px; padding: 0.2rem 0.55rem; }

  .today-list, .missing-list { display: flex; flex-direction: column; gap: 0.45rem; }
  .today-row, .missing-row { display: flex; align-items: center; gap: 0.7rem; width: 100%; box-sizing: border-box; text-align: left; padding: 0.5rem 0.65rem; border: 1px solid rgba(var(--color-accent-rgb),0.1); border-radius: 10px; background: rgba(var(--color-accent-rgb),0.03); color: var(--color-text); font-size: 0.85rem; cursor: pointer; }
  .today-row:hover, .missing-row:hover { border-color: rgba(var(--color-accent-rgb),0.3); }
  .dot { width: 0.5rem; height: 0.5rem; border-radius: 50%; flex-shrink: 0; box-sizing: border-box; }
  .dot.have { background: var(--color-success); }
  .dot.downloading { background: var(--color-accent); }
  .when.attention { color: var(--color-warning); border-color: rgba(var(--color-warning-rgb),0.4); }
  .dl-bar { flex: 0 1 8rem; min-width: 2rem; }
  .dot.missing { background: transparent; border: 1.5px solid var(--color-warning); }
  .dot.future { background: rgba(var(--color-accent-rgb),0.25); }
  .today-title, .missing-title { flex: 1; min-width: 0; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .today-ep { color: var(--color-muted); flex-shrink: 0; }
  .when { flex-shrink: 0; font-size: 0.75rem; font-variant-numeric: tabular-nums; color: var(--color-muted); padding: 0.15rem 0.55rem; border-radius: 999px; border: 1px solid rgba(var(--color-accent-rgb),0.15); }
  .when.soon { color: var(--color-accent); border-color: rgba(var(--color-accent-rgb),0.4); }

  .missing-row { border-color: rgba(var(--color-warning-rgb),0.25); background: rgba(var(--color-warning-rgb),0.05); }
  .missing-row:hover { border-color: rgba(var(--color-warning-rgb),0.5); }
  .missing-ep { color: var(--color-warning); font-weight: 600; flex-shrink: 0; }
  .aired-ago { color: var(--color-muted); font-size: 0.72rem; flex-shrink: 0; }
  .get-btn {
    flex-shrink: 0; font-size: 0.72rem; font-weight: 600; cursor: pointer;
    border: 1px solid rgba(var(--color-accent-rgb),0.35); border-radius: 999px;
    padding: 0.15rem 0.6rem; background: rgba(var(--color-accent-rgb),0.12); color: var(--color-text);
  }
  .get-btn:hover:not(:disabled) { background: rgba(var(--color-accent-rgb),0.25); }
  .get-btn:disabled { cursor: default; opacity: 0.8; }
  .get-btn.sent { color: var(--color-success); border-color: rgba(var(--color-success-rgb),0.4); background: rgba(var(--color-success-rgb),0.1); }
  .get-btn.failed { color: var(--color-error); border-color: rgba(var(--color-error-rgb),0.4); }

  .cols { display: grid; grid-template-columns: 3fr 2fr; gap: 1.2rem; align-items: start; }
  /* Grid items default to min-width: auto, which lets nowrap titles widen a
     column past its track and push the row's buttons out of the clipped
     content pane. Let the sections shrink so the titles ellipsize instead. */
  .cols > section { min-width: 0; }

  .skeleton-row { height: 4.75rem; border-radius: 10px; background: rgba(255,255,255,0.04); animation: pulse 2s infinite; }
  @keyframes pulse { 0%, 100% { opacity: 1; } 50% { opacity: 0.4; } }

  /* Measured against the home pane, not the viewport: the sidebar takes a
     fixed slice of the window, so a viewport breakpoint kept two columns long
     after they stopped fitting. Below ~44rem the Missing downloads column is
     too narrow for a title plus its episode, age, and Get button. */
  @container (max-width: 44rem) {
    .cols { grid-template-columns: 1fr; }
  }
  @media (max-width: 480px) {
    .home { padding: 0.75rem; gap: 1rem; }
  }
</style>

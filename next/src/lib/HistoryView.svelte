<script lang="ts">
  import ErrorNotice from './ErrorNotice.svelte';
  import { explainError, type ExplainedError } from './errors';
  import { onMount } from 'svelte';
  import { getWatchHistory, type WatchHistoryEntry } from './api';

  export let entries: WatchHistoryEntry[] = [];
  export let query = '';
  export let offset = 0;
  export let hasMore = true;
  let loading = true;
  let error: ExplainedError | null = null;
  const pageSize = 50;

  // Reload what is already on show, newest first, so watches recorded since
  // the last visit appear without losing the place in a long list.
  let loadSeq = 0; // only the latest request may show its rows

  async function refresh() {
    const seq = ++loadSeq;
    loading = true;
    error = null;
    try {
      // One row more than is shown says whether there is anything left to load.
      const count = Math.max(offset, pageSize);
      const found = await getWatchHistory(query || undefined, count + 1, 0);
      if (seq !== loadSeq) return;
      hasMore = found.length > count;
      entries = found.slice(0, count);
      offset = entries.length;
    } catch (e) {
      if (seq === loadSeq) error = explainError("Your watch history couldn't be loaded.", e);
    } finally {
      if (seq === loadSeq) loading = false;
    }
  }

  async function load(reset = false) {
    const seq = ++loadSeq;
    if (reset) { offset = 0; entries = []; hasMore = true; }
    loading = true;
    error = null;
    try {
      const found = await getWatchHistory(query || undefined, pageSize + 1, offset);
      if (seq !== loadSeq) return;
      const newEntries = found.slice(0, pageSize);
      // Watches recorded since push older rows down, so a page can overlap
      // the one before it.
      const seen = new Set(entries.map((e) => e.id));
      entries = [...entries, ...newEntries.filter((e) => !seen.has(e.id))];
      hasMore = found.length > pageSize;
      offset += newEntries.length;
    } catch (e) {
      if (seq === loadSeq) error = explainError("Your watch history couldn't be loaded.", e);
    } finally {
      if (seq === loadSeq) loading = false;
    }
  }

  function formatDate(unix: number): string {
    const d = new Date(unix * 1000);
    return d.toLocaleDateString() + ' ' + d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  }

  function handleSearch() {
    load(true);
  }

  // entries/offset/query are restored from App.svelte's lifted state, so the
  // old rows stay on screen while they are refreshed.
  onMount(refresh);
</script>

<div class="history-view">
  <h2>Watch History</h2>

  <div class="controls">
    <input class="search" type="text" bind:value={query} placeholder="Filter by anime title…" on:keydown={(e) => e.key === 'Enter' && handleSearch()} />
    <button class="action-btn" on:click={handleSearch}>Search</button>
  </div>

  {#if loading && entries.length === 0}
    <div class="skeleton-list">
      {#each Array(8) as _}<div class="skeleton-row"></div>{/each}
    </div>
  {:else if error}
    <ErrorNotice {...error} actionLabel="Try again" on:action={() => load(true)} on:dismiss={() => (error = null)} />
  {:else if entries.length === 0}
    <p class="empty">No watch history yet. Start tracking anime to build history.</p>
  {:else}
    <div class="table-wrap">
      <table>
        <thead>
          <tr>
            <th>Anime</th>
            <th>Episode</th>
            <th>Player</th>
            <th>Date</th>
            <th>Source</th>
          </tr>
        </thead>
        <tbody>
          {#each entries as entry (entry.id)}
            <tr>
              <td class="title-cell">{entry.anime_title}</td>
              <td class="num-cell">{entry.episode}</td>
              <td class="muted-cell">{entry.player ?? '—'}</td>
              <td class="muted-cell">{formatDate(entry.watched_at)}</td>
              <td><span class="source-badge">{entry.source}</span></td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    {#if hasMore}
      <button class="load-more" on:click={() => load(false)} disabled={loading}>
        {loading ? 'Loading…' : 'Load more'}
      </button>
    {/if}
  {/if}
</div>

<style>
  .history-view { display: flex; flex-direction: column; gap: 1rem; }
  h2 { font-size: 1.3rem; font-weight: 700; }
  .controls { display: flex; gap: 0.5rem; align-items: center; }
  .search { flex: 1; border: 1px solid rgba(var(--color-accent-rgb),0.18); border-radius: 999px; padding: 0.5rem 1rem; background: rgba(255,255,255,0.04); color: var(--color-text); font-size: 0.9rem; outline: none; }
  .search:focus { border-color: var(--color-accent); }
  .action-btn { border: 1px solid rgba(var(--color-accent-rgb),0.35); border-radius: 999px; padding: 0.45rem 0.9rem; background: rgba(var(--color-accent-rgb),0.12); color: #e9eefc; cursor: pointer; font-size: 0.85rem; }
  .table-wrap { overflow-x: auto; }
  table { width: 100%; border-collapse: collapse; font-size: 0.9rem; }
  th { text-align: left; padding: 0.6rem 0.75rem; color: var(--color-muted); font-weight: 600; font-size: 0.8rem; border-bottom: 1px solid rgba(var(--color-accent-rgb),0.1); }
  td { padding: 0.5rem 0.75rem; border-bottom: 1px solid rgba(var(--color-accent-rgb),0.06); }
  tr:hover td { background: rgba(var(--color-accent-rgb),0.04); }
  .title-cell { font-weight: 500; max-width: 20rem; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .num-cell { font-variant-numeric: tabular-nums; text-align: right; }
  .muted-cell { color: var(--color-muted); font-size: 0.82rem; }
  .source-badge { font-size: 0.72rem; padding: 0.15rem 0.5rem; border-radius: 999px; background: rgba(var(--color-accent-rgb),0.12); color: var(--color-accent); }
  .load-more { display: block; margin: 0.5rem auto; border: 1px solid rgba(var(--color-accent-rgb),0.2); border-radius: 999px; padding: 0.5rem 1.5rem; background: transparent; color: var(--color-muted); cursor: pointer; font-size: 0.85rem; }
  .load-more:hover { background: rgba(var(--color-accent-rgb),0.08); color: var(--color-text); }
  .empty { color: var(--color-muted); text-align: center; padding: 2rem; }
  .skeleton-list { display: grid; gap: 0.5rem; }
  .skeleton-row { height: 2rem; border-radius: 6px; background: rgba(255,255,255,0.04); animation: pulse 2s infinite; }
  @keyframes pulse { 0%,100%{opacity:0.4} 50%{opacity:0.7} }
</style>

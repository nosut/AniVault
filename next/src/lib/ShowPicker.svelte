<script lang="ts" context="module">
  export interface PickedShow {
    anime_id: number;
    title: string;
    from_anilist: boolean;
  }
</script>

<script lang="ts">
  // Find a show in the library or on AniList and pick it.
  import { searchAnime, searchLibrary } from './api';
  import ErrorNotice from './ErrorNotice.svelte';
  import { explainError, type ExplainedError } from './errors';

  export let selected: PickedShow | null = null;
  /** What picking an AniList result does to the library. */
  export let anilistHint: string;

  let source: 'library' | 'anilist' = 'library';
  let query = '';
  let results: PickedShow[] = [];
  /** The search the results belong to, for the "nothing found" line. */
  let searched: string | null = null;
  let searching = false;
  let error: ExplainedError | null = null;

  function setSource(next: 'library' | 'anilist') {
    if (source === next) return;
    source = next;
    results = [];
    searched = null;
    selected = null;
    error = null;
    if (query.trim()) void search();
  }

  let searchSeq = 0;
  async function search() {
    const q = query.trim();
    if (!q) return;
    const seq = ++searchSeq;
    const anilist = source === 'anilist';
    searching = true;
    error = null;
    selected = null;
    try {
      const found = anilist
        ? (await searchAnime(q)).map((r) => ({ anime_id: r.id, title: r.title, from_anilist: true }))
        : (await searchLibrary(q, null, 25, 0)).map((r) => ({ anime_id: r.anime_id, title: r.title, from_anilist: false }));
      if (seq !== searchSeq) return;
      results = found;
      searched = q;
    } catch (e) {
      if (seq === searchSeq) error = explainError("The search didn't go through.", e);
    } finally {
      if (seq === searchSeq) searching = false;
    }
  }
</script>

<div class="map-source-toggle" role="group" aria-label="Search source">
  <button type="button" class="chip" class:active={source === 'library'} aria-pressed={source === 'library'} on:click={() => setSource('library')}>My library</button>
  <button type="button" class="chip" class:active={source === 'anilist'} aria-pressed={source === 'anilist'} on:click={() => setSource('anilist')}>AniList</button>
  {#if source === 'anilist'}<span class="map-source-hint">{anilistHint}</span>{/if}
</div>
<div class="map-search-row">
  <input
    class="form-input"
    type="text"
    aria-label={source === 'anilist' ? 'Search AniList' : 'Search your library'}
    placeholder={source === 'anilist' ? 'Search AniList…' : 'Search your library…'}
    bind:value={query}
    on:keydown={(ev) => ev.key === 'Enter' && search()}
  />
  <button type="button" class="action-btn" on:click={search} disabled={searching || !query.trim()}>{searching ? 'Searching…' : 'Search'}</button>
</div>
{#if error}
  <ErrorNotice compact message={error.message} details={error.details} actionLabel="Try again" on:action={search} on:dismiss={() => (error = null)} />
{:else if results.length > 0}
  <ul class="map-results">
    {#each results as r (r.anime_id)}
      <li>
        <button type="button" class="map-result" class:selected={selected?.anime_id === r.anime_id} aria-pressed={selected?.anime_id === r.anime_id} on:click={() => (selected = r)}>
          <span class="map-result-title">{r.title}</span>
          <span class="map-result-id">#{r.anime_id}</span>
        </button>
      </li>
    {/each}
  </ul>
{:else if searched && !searching}
  <p class="map-source-hint">Nothing found for “{searched}”{source === 'library' ? '. Try AniList.' : '.'}</p>
{/if}

<style>
  .chip {
    border: 1px solid rgba(var(--color-accent-rgb), 0.25); border-radius: 999px; padding: 0.3rem 0.7rem;
    font-size: 0.75rem; background: transparent; color: var(--color-muted); cursor: pointer; font-family: inherit;
  }
  .chip:hover { color: var(--color-text); }
  .chip.active { background: rgba(var(--color-accent-rgb), 0.2); color: #e9eefc; border-color: rgba(var(--color-accent-rgb), 0.5); }
  .map-source-toggle { display: flex; align-items: center; gap: 0.4rem; flex-wrap: wrap; }
  .map-source-hint { margin: 0; font-size: 0.72rem; color: var(--color-muted); }
  .map-search-row { display: flex; gap: 0.5rem; }
  .map-search-row .form-input { flex: 1; min-width: 0; }
  .map-results { list-style: none; padding: 0; margin: 0; display: grid; gap: 0.2rem; max-height: 14rem; overflow-y: auto; }
  .map-result {
    width: 100%; display: flex; justify-content: space-between; gap: 0.75rem; align-items: center;
    border: 1px solid rgba(var(--color-accent-rgb), 0.12); border-radius: 6px; padding: 0.4rem 0.6rem;
    background: rgba(255, 255, 255, 0.03); color: var(--color-text); cursor: pointer; font-family: inherit;
    font-size: 0.8rem; text-align: left;
  }
  .map-result:hover { border-color: rgba(var(--color-accent-rgb), 0.35); }
  .map-result.selected { background: rgba(var(--color-accent-rgb), 0.2); border-color: rgba(var(--color-accent-rgb), 0.55); }
  .map-result-title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .map-result-id { color: var(--color-muted); flex-shrink: 0; }
  .action-btn {
    border: 1px solid rgba(var(--color-accent-rgb), 0.35); border-radius: 999px; padding: 0.4rem 0.85rem;
    background: rgba(var(--color-accent-rgb), 0.12); color: #e9eefc; cursor: pointer; font-size: 0.8rem;
    font-family: inherit; white-space: nowrap;
  }
  .action-btn:hover:not(:disabled) { background: rgba(var(--color-accent-rgb), 0.22); }
  .action-btn:disabled { opacity: 0.45; cursor: default; }
  .form-input {
    border: 1px solid rgba(var(--color-accent-rgb), 0.25); border-radius: 8px; padding: 0.5rem 0.7rem;
    background: rgba(255, 255, 255, 0.06); color: var(--color-text); font-size: 0.85rem; font-family: inherit;
  }
  .form-input:focus { outline: 2px solid rgba(var(--color-accent-rgb), 0.4); outline-offset: 1px; }
</style>

<script lang="ts">
  // "Which show is this?": track what's playing as the show and episode the
  // user picks, moving over anything recorded for the wrong one.
  import { createEventDispatcher } from 'svelte';
  import ErrorNotice from './ErrorNotice.svelte';
  import { fileName } from './episodePlayback';
  import { explainError, type ExplainedError } from './errors';
  import { trackFiles, type Correction } from './nowTracking';
  import PromptDialog from './PromptDialog.svelte';
  import ShowPicker, { type PickedShow } from './ShowPicker.svelte';

  export let request: Correction;

  const dispatch = createEventDispatcher<{ close: void }>();
  // Several files when episodes went by before the question was answered; the
  // number shown is the latest one's, and the others move along with it.
  const latest = request.files[request.files.length - 1]!;
  let episode: number | null = latest.episode > 0 ? latest.episode : null;
  let selected: PickedShow | null = null;
  let busy = false;
  let error: ExplainedError | null = null;
  let leftOnAniList = false;

  async function apply() {
    if (!selected || busy) return;
    busy = true;
    error = null;
    // Empty is "unknown": the engine works it out for a movie, or says it can't.
    const wanted = episode && episode > 0 ? Math.floor(episode) : 0;
    const shift = wanted - latest.episode;
    const files = request.files
      .map((f) => ({ ...f, episode: f === latest ? wanted : f.episode + shift }))
      .filter((f) => f.file === latest.file || f.episode > 0);
    try {
      const report = await trackFiles(files, selected.anime_id, request.insteadOf?.animeId ?? null);
      if (report.still_on_anilist) leftOnAniList = true;
      else dispatch('close');
    } catch (e) {
      error = explainError(`This couldn't be tracked as ${selected.title}.`, e);
    } finally {
      busy = false;
    }
  }
</script>

<PromptDialog eyebrow={request.insteadOf ? 'Not this show?' : 'Now playing'} heading={leftOnAniList ? 'Corrected' : 'Which show is this?'} {busy} on:close>
  {#if leftOnAniList}
    <p class="text">
      This now counts for {selected?.title}. {request.insteadOf?.title} may already have been added to your AniList list.
      AniVault can't delete AniList entries, so remove it on AniList if it's there.
    </p>
    <div class="actions"><button type="button" class="primary" on:click={() => dispatch('close')}>OK</button></div>
  {:else}
    <p class="hint file" title={latest.file}>{fileName(latest.file)}</p>
    {#if request.insteadOf}
      <p class="hint">AniVault took this for {request.insteadOf.title}. If it already recorded the episode there, that is undone.</p>
    {/if}
    <ShowPicker bind:selected anilistHint="The show is added to your library as “Watching”." />
    <label class="episode">
      Episode
      <input type="number" min="1" step="1" bind:value={episode} />
    </label>
    <p class="hint">
      {selected ? `Tracks it as ${selected.title}.` : 'Search for the show, then pick it.'}
      To correct a whole folder at once, use Map folder on the show's page.
    </p>
    {#if error}
      <ErrorNotice compact message={error.message} details={error.details} actionLabel="Try again" on:action={apply} on:dismiss={() => (error = null)} />
    {/if}
    <div class="actions">
      <button type="button" disabled={busy} on:click={() => dispatch('close')}>Cancel</button>
      <button type="button" class="primary" disabled={busy || !selected} on:click={apply}>{busy ? 'Saving…' : 'Track this show'}</button>
    </div>
  {/if}
</PromptDialog>

<style>
  .text { margin: 0; font-size: 0.85rem; }
  .file { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .episode input {
    width: 5rem; border: 1px solid rgba(var(--color-accent-rgb), 0.25); border-radius: 8px; padding: 0.4rem 0.6rem;
    background: rgba(255, 255, 255, 0.06); color: var(--color-text); font: inherit;
  }
</style>

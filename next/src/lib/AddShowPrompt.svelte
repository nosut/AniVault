<script lang="ts">
  // Asks before a show that's playing but isn't in the library is added.
  // Doesn't block the page: it can wait until the episode is over.
  import ErrorNotice from './ErrorNotice.svelte';
  import { explainError, type ExplainedError } from './errors';
  import { acceptPrompt, addPrompt, chooseShow, neverAsk, notNow } from './nowTracking';

  let busy = false;
  let error: ExplainedError | null = null;

  async function run(action: () => Promise<void>, failure: string) {
    busy = true;
    error = null;
    try {
      await action();
    } catch (e) {
      error = explainError(failure, e);
    } finally {
      busy = false;
    }
  }
</script>

{#if $addPrompt}
  {@const show = $addPrompt.show}
  <div class="ask" role="dialog" aria-labelledby="ask-title">
    <div class="top">
      {#if show.image_url}<img src={show.image_url} alt="" />{/if}
      <div>
        <p class="eyebrow">Not in your library</p>
        <p class="title" id="ask-title">Add {show.title}?</p>
        <p class="note">You're playing it, but AniVault isn't tracking it yet.</p>
      </div>
    </div>
    {#if error}
      <ErrorNotice compact message={error.message} details={error.details} actionLabel={null} on:dismiss={() => (error = null)} />
    {/if}
    <div class="buttons">
      <button type="button" class="primary" disabled={busy} on:click={() => run(acceptPrompt, `${show.title} couldn't be added.`)}>Add and track</button>
      <button type="button" disabled={busy} on:click={chooseShow}>Different show…</button>
      <button type="button" disabled={busy} on:click={notNow}>Not now</button>
    </div>
    <button type="button" class="never" disabled={busy} on:click={() => run(neverAsk, "That couldn't be saved.")}>Don't ask about this again</button>
  </div>
{/if}

<style>
  .ask {
    position: fixed; right: 1.25rem; bottom: 1.25rem; z-index: 51; width: min(24rem, calc(100vw - 2.5rem)); box-sizing: border-box;
    display: grid; gap: 0.7rem; padding: 0.9rem 1rem; border-radius: 12px;
    border: 1px solid rgba(var(--color-accent-rgb), 0.35);
    background: rgba(16, 21, 32, 0.98); box-shadow: 0 12px 30px rgba(0, 0, 0, 0.5);
  }
  .top { display: flex; gap: 0.75rem; }
  .top > div { min-width: 0; }
  img { width: 48px; height: 68px; object-fit: cover; border-radius: 6px; flex-shrink: 0; }
  p { margin: 0; }
  .eyebrow { font-size: 0.66rem; font-weight: 800; letter-spacing: 0.12em; text-transform: uppercase; color: var(--color-accent); }
  .title { margin: 0.15rem 0; font-size: 0.92rem; color: var(--color-text); }
  .note { font-size: 0.75rem; color: var(--color-muted); }
  .buttons { display: flex; flex-wrap: wrap; gap: 0.4rem; }
  .buttons button {
    border: 1px solid rgba(255, 255, 255, 0.12); border-radius: 999px; padding: 0.35rem 0.8rem;
    background: transparent; color: var(--color-text); font: inherit; font-size: 0.78rem; cursor: pointer;
  }
  .buttons .primary { border-color: rgba(var(--color-accent-rgb), 0.35); background: rgba(var(--color-accent-rgb), 0.18); }
  .never { justify-self: start; border: 0; padding: 0; background: none; color: var(--color-muted); font: inherit; font-size: 0.74rem; cursor: pointer; }
  .never:hover { color: var(--color-text); text-decoration: underline; }
  button:disabled { opacity: 0.5; cursor: default; }
</style>

<script lang="ts">
  // How often the AniList list is read in the background.
  import { onMount } from 'svelte';
  import { getSetting, setSetting } from './api';
  import ErrorNotice from './ErrorNotice.svelte';
  import { explainError, type ExplainedError } from './errors';

  const KEY = 'anilist.auto_pull_minutes';
  const OPTIONS = [
    { value: 0, label: 'Off' },
    { value: 15, label: 'Every 15 minutes' },
    { value: 60, label: 'Every hour' },
    { value: 360, label: 'Every 6 hours' },
    { value: 1440, label: 'Once a day' },
  ];
  let minutes = 60;
  let error: (ExplainedError & { retry: () => void }) | null = null;

  async function load() {
    error = null;
    try {
      const saved = await getSetting<number>(KEY);
      if (typeof saved === 'number') minutes = saved;
    } catch (e) {
      error = { ...explainError("The automatic AniList check setting couldn't be loaded, so the default is shown.", e), retry: load };
    }
  }
  async function save() {
    try {
      await setSetting(KEY, minutes);
      error = null;
    } catch (e) {
      error = { ...explainError("The automatic AniList check setting couldn't be saved.", e), retry: save };
    }
  }
  onMount(load);
</script>

<section class="card">
  <div class="toggle-row">
    <span class="label">Check AniList automatically</span>
    <select aria-label="Check AniList automatically" bind:value={minutes} on:change={save}>
      {#each OPTIONS as opt}<option value={opt.value}>{opt.label}</option>{/each}
    </select>
  </div>
  <p class="hint">Brings in changes you make on the AniList website or in other apps. Shows you removed from AniVault stay removed; Import Library brings them back.</p>
  {#if error}
    <ErrorNotice compact message={error.message} details={error.details} actionLabel="Try again" on:action={error.retry} on:dismiss={() => (error = null)} />
  {/if}
</section>

<style>
  .card {
    border: 1px solid rgba(var(--color-accent-rgb), 0.18); border-radius: var(--radius-card);
    padding: 1.25rem; background: rgba(255, 255, 255, 0.04); display: grid; gap: 0.75rem;
  }
  .toggle-row { display: flex; align-items: center; justify-content: space-between; gap: 1rem; }
  .label { font-size: 0.9rem; color: var(--color-text); }
  .hint { margin: 0; font-size: 0.78rem; color: var(--color-muted); }
  select {
    border: 1px solid rgba(var(--color-accent-rgb), 0.2); border-radius: 999px; padding: 0.4rem 0.8rem;
    background: rgba(255, 255, 255, 0.06); color: var(--color-text); font-size: 0.85rem;
  }
  option { background: #141820; }
</style>

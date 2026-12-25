<script lang="ts">
  // An on/off setting read by the engine: on unless saved as false.
  import { onMount } from 'svelte';
  import { getSetting, setSetting } from './api';
  import ErrorNotice from './ErrorNotice.svelte';
  import { explainError, type ExplainedError } from './errors';

  export let key: string;
  export let label: string;
  export let hint: string;

  let on = true;
  let error: (ExplainedError & { retry: () => void }) | null = null;

  async function load() {
    error = null;
    try {
      on = (await getSetting<boolean>(key)) ?? true;
    } catch (e) {
      error = { ...explainError("This setting couldn't be loaded, so the default is shown.", e), retry: load };
    }
  }

  async function toggle() {
    on = !on;
    try {
      await setSetting(key, on);
      error = null;
    } catch (e) {
      on = !on;
      error = { ...explainError("This setting couldn't be saved, so it was switched back.", e), retry: toggle };
    }
  }

  onMount(load);
</script>

<div class="toggle-row">
  <span class="label">{label}</span>
  <button type="button" role="switch" aria-checked={on} aria-label={label} class="switch" on:click={toggle}>
    <span class="switch-thumb"></span>
  </button>
</div>
{#if hint}<p class="hint">{hint}</p>{/if}
{#if error}
  <ErrorNotice compact message={error.message} details={error.details} actionLabel="Try again" on:action={error.retry} on:dismiss={() => (error = null)} />
{/if}

<style>
  .toggle-row { display: flex; align-items: center; justify-content: space-between; gap: 1rem; }
  .label { font-size: 0.9rem; color: var(--color-text); }
  .hint { margin: 0; font-size: 0.78rem; color: var(--color-muted); }
  .switch {
    position: relative; width: 44px; height: 24px; border-radius: 999px; padding: 0; flex-shrink: 0; cursor: pointer;
    background: rgba(255, 255, 255, 0.15); border: 1px solid rgba(255, 255, 255, 0.2);
  }
  .switch[aria-checked='true'] { background: rgba(var(--color-accent-rgb), 0.35); border-color: rgba(var(--color-accent-rgb), 0.5); }
  .switch:focus-visible { outline: 2px solid rgba(var(--color-accent-rgb), 0.5); outline-offset: 2px; }
  .switch-thumb {
    position: absolute; top: 2px; left: 2px; width: 18px; height: 18px; border-radius: 50%;
    background: #fff; transition: transform 0.2s ease; pointer-events: none;
  }
  .switch[aria-checked='true'] .switch-thumb { transform: translateX(20px); }
</style>

<script lang="ts">
  import { onMount } from 'svelte';
  import { singleClick } from './a11y';
  import { listBackups, restoreDatabase, type BackupFile } from './api';
  import ErrorNotice from './ErrorNotice.svelte';
  import { explainError, type ExplainedError } from './errors';
  import { formatBytes } from './fileSize';

  let backups: BackupFile[] = [];
  let otherPath = '';
  // The backup waiting for a yes.
  let chosen: { path: string; label: string } | null = null;
  let restoring = false;
  let error: (ExplainedError & { retry: () => void }) | null = null;

  /** Call after a new backup was made. */
  export async function refresh() {
    try {
      backups = await listBackups();
    } catch (e) {
      error = { ...explainError("Your backups couldn't be listed.", e), retry: refresh };
    }
  }

  const when = (b: BackupFile) => new Date(b.taken_at * 1000).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' });

  function choose(path: string, label: string) {
    error = null;
    chosen = { path, label };
  }

  async function restore() {
    if (!chosen || restoring) return;
    restoring = true;
    error = null;
    try {
      // On success the app restarts before this returns.
      await restoreDatabase(chosen.path);
    } catch (e) {
      error = { ...explainError("The backup couldn't be restored.", e), retry: restore };
    } finally {
      restoring = false;
    }
  }

  onMount(refresh);
</script>

<p class="label">Restore a backup</p>
{#if backups.length === 0}
  <p class="note">No backups yet.</p>
{:else}
  <ul class="backups">
    {#each backups as b (b.path)}
      <li class="backup-row">
        <span class="when" title={b.path}>{when(b)}</span>
        <span class="note">{formatBytes(b.size_bytes)}{b.before_restore ? ' · Saved before a restore' : ''}</span>
        <button type="button" disabled={restoring} on:click={() => choose(b.path, `the backup from ${when(b)}`)}>Restore…</button>
      </li>
    {/each}
  </ul>
{/if}
<div class="other">
  <input type="text" bind:value={otherPath} aria-label="Path to another backup file" placeholder="Or enter the path to another backup file" />
  <button type="button" disabled={restoring || !otherPath.trim()} on:click={() => choose(otherPath.trim(), otherPath.trim())}>Restore…</button>
</div>

{#if chosen}
  <div class="confirm" role="alertdialog" aria-label="Confirm restore">
    <p>
      Restoring {chosen.label} replaces your current library, progress, file mappings and settings, and restarts AniVault.
      What you have now is saved first and appears in this list afterwards.
    </p>
    <div class="actions">
      <button type="button" class="danger" disabled={restoring} on:click={singleClick(restore)}>{restoring ? 'Restoring…' : 'Replace and restart'}</button>
      <button type="button" disabled={restoring} on:click={() => (chosen = null)}>Cancel</button>
    </div>
  </div>
{/if}
{#if error}
  <ErrorNotice compact {...error} on:dismiss={() => (error = null)} />
{/if}

<style>
  .label { margin: 1rem 0 0.4rem; font-size: 0.85rem; color: var(--color-muted); }
  .note { margin: 0; font-size: 0.82rem; color: var(--color-muted); }
  .backups { list-style: none; margin: 0 0 0.75rem; padding: 0; display: grid; gap: 0.35rem; }
  .backup-row { display: flex; align-items: center; gap: 0.75rem; font-size: 0.88rem; }
  .backup-row button { margin-left: auto; }
  .other, .actions { display: flex; gap: 0.5rem; }
  .other input {
    flex: 1;
    min-width: 0;
    padding: 0.45rem 0.7rem;
    border-radius: var(--radius-control);
    border: 1px solid rgba(var(--color-accent-rgb), 0.2);
    background: rgba(255, 255, 255, 0.05);
    color: var(--color-text);
  }
  button {
    padding: 0.35rem 0.8rem;
    border-radius: var(--radius-control);
    border: 1px solid rgba(var(--color-accent-rgb), 0.3);
    background: transparent;
    color: var(--color-text);
    font-size: 0.82rem;
    cursor: pointer;
  }
  button:hover:not(:disabled) { background: rgba(var(--color-accent-rgb), 0.12); }
  button:disabled { opacity: 0.5; cursor: default; }
  .danger { border-color: var(--color-error); color: var(--color-error); }
  .confirm { margin-top: 0.75rem; padding: 0.85rem 1rem; border: 1px solid var(--color-error); border-radius: var(--radius-control); }
  .confirm p { margin: 0 0 0.75rem; font-size: 0.88rem; }
</style>

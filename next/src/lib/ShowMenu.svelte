<script lang="ts">
  // The right-click menu for a show, shared by Library and Collection. The
  // page handles what changes its list; the rest happens here.
  import { createEventDispatcher, onDestroy, onMount, tick } from 'svelte';
  import { ChevronLeft, ChevronRight, Eraser, FolderOpen, Info, Play, Radar, RotateCw, Trash2 } from 'lucide-svelte';
  import { requestCleanup, requestRemonitor, REMOVAL_NOTE } from './dropCleanup';
  import { playFile, showInFolder } from './notify';

  export let x: number;
  export let y: number;
  export let show: { anime_id: number; title: string; status: string; watched_episodes: number };
  export let files: { episode: number | null; file_path: string }[];

  const dispatch = createEventDispatcher<{ close: void; details: void; status: string; rescan: void; remove: void }>();
  const STATUSES = [
    { value: 'watching', label: 'Watching' },
    { value: 'completed', label: 'Completed' },
    { value: 'on_hold', label: 'On Hold' },
    { value: 'dropped', label: 'Dropped' },
    { value: 'plan_to_watch', label: 'Plan to Watch' },
  ];
  /** Space kept between a menu and the window's edge. */
  const EDGE = 8;

  $: episodes = files
    .filter((f): f is { episode: number; file_path: string } => (f.episode ?? 0) > 0)
    .sort((a, b) => a.episode - b.episode);
  $: next = episodes.find((f) => f.episode === show.watched_episodes + 1) ?? episodes.find((f) => f.episode > show.watched_episodes);
  $: previous = episodes.filter((f) => f.episode <= show.watched_episodes).pop();

  let menu: HTMLElement;
  let left = x;
  let top = y;
  const opener = document.activeElement as HTMLElement | null;

  async function place() {
    await tick();
    if (!menu) return;
    const r = menu.getBoundingClientRect();
    left = Math.max(EDGE, Math.min(x, window.innerWidth - r.width - EDGE));
    top = Math.max(EDGE, Math.min(y, window.innerHeight - r.height - EDGE));
  }
  onMount(() => {
    menu.focus({ preventScroll: true });
    void place();
  });
  onDestroy(() => {
    // Only if nothing else (a dialog, another page) took the focus meanwhile.
    if (document.activeElement === document.body || menu?.contains(document.activeElement)) opener?.focus?.({ preventScroll: true });
  });

  type Sub = 'episode' | 'status';
  let openSub: Sub | null = null;
  function toggleSub(sub: Sub) { openSub = openSub === sub ? null : sub; }

  // Opens to the right, level with its item, unless the window ends first.
  function fit(el: HTMLElement) {
    const r = el.getBoundingClientRect();
    if (r.right > window.innerWidth - EDGE) el.classList.add('to-left');
    const over = r.bottom - (window.innerHeight - EDGE);
    if (over > 0) el.style.top = `${-over}px`;
  }

  // Closing last: the page drops the show when it does.
  function act(run: () => void) {
    run();
    dispatch('close');
  }
  const play = (f: { file_path: string } | undefined) => f && act(() => playFile(f.file_path));
  const target = () => [{ animeId: show.anime_id, title: show.title }];

  const itemsIn = (el: Element) => [...el.querySelectorAll<HTMLButtonElement>(':scope > .ctx-item, :scope > .ctx-sub > .ctx-item')].filter((b) => !b.disabled);

  async function onKeydown(e: KeyboardEvent) {
    const active = document.activeElement as HTMLElement | null;
    const sub = active?.closest('.ctx-submenu') ?? null;
    const items = itemsIn(sub ?? menu);
    const at = items.indexOf(active as HTMLButtonElement);
    const focus = (i: number) => items[(i + items.length) % items.length]?.focus();
    switch (e.key) {
      case 'ArrowDown': focus(at + 1); break;
      case 'ArrowUp': focus(at < 0 ? -1 : at - 1); break;
      case 'Home': focus(0); break;
      case 'End': focus(-1); break;
      case 'ArrowRight':
      case 'Enter':
      case ' ': {
        const kind = active?.dataset.sub as Sub | undefined;
        // Enter on a plain item is a normal click.
        if (!kind) {
          if (e.key === 'ArrowRight') break;
          return;
        }
        e.preventDefault();
        openSub = kind;
        await tick();
        menu.querySelector<HTMLElement>('.ctx-submenu .ctx-item')?.focus();
        return;
      }
      case 'ArrowLeft':
        if (sub) {
          sub.parentElement?.querySelector<HTMLElement>(':scope > .ctx-item')?.focus();
          openSub = null;
        }
        break;
      case 'Escape':
      case 'Tab':
        dispatch('close');
        break;
      default:
        return;
    }
    e.preventDefault();
    e.stopPropagation();
  }
</script>

<svelte:window on:resize={() => dispatch('close')} />
<div class="ctx-backdrop" on:click={() => dispatch('close')} on:contextmenu|preventDefault={() => dispatch('close')} role="presentation"></div>
<div class="ctx-menu" bind:this={menu} style="left: {left}px; top: {top}px;" role="menu" tabindex="-1" aria-label={show.title} on:keydown={onKeydown}>
  <button class="ctx-item" role="menuitem" disabled={!next} on:mouseenter={() => (openSub = null)} on:click={() => play(next)}>
    <Play size={13} /> Play next{#if next}{' '}<span class="ctx-dim">Ep {next.episode}</span>{/if}
  </button>
  <button class="ctx-item" role="menuitem" disabled={!previous} on:mouseenter={() => (openSub = null)} on:click={() => play(previous)}>
    <ChevronLeft size={13} /> Play previous{#if previous}{' '}<span class="ctx-dim">Ep {previous.episode}</span>{/if}
  </button>
  <div class="ctx-sub">
    <button class="ctx-item" role="menuitem" data-sub="episode" aria-haspopup="menu" aria-expanded={openSub === 'episode'} disabled={episodes.length === 0} on:mouseenter={() => (openSub = 'episode')} on:click={(e) => e.detail === 0 && toggleSub('episode')}>
      <Play size={13} /> Play episode <span class="ctx-arrow"><ChevronRight size={13} /></span>
    </button>
    {#if openSub === 'episode'}
      <div class="ctx-submenu" role="menu" aria-label="Play episode" use:fit>
        {#each episodes as f (f.file_path)}
          <button class="ctx-item" role="menuitem" on:click={() => play(f)}>Episode {f.episode}</button>
        {/each}
      </div>
    {/if}
  </div>

  <div class="ctx-sep"></div>
  <div class="ctx-sub">
    <button class="ctx-item" role="menuitem" data-sub="status" aria-haspopup="menu" aria-expanded={openSub === 'status'} on:mouseenter={() => (openSub = 'status')} on:click={(e) => e.detail === 0 && toggleSub('status')}>
      Set status <span class="ctx-arrow"><ChevronRight size={13} /></span>
    </button>
    {#if openSub === 'status'}
      <div class="ctx-submenu" role="menu" aria-label="Set status" use:fit>
        {#each STATUSES as s (s.value)}
          <button class="ctx-item" class:current={s.value === show.status} role="menuitemradio" aria-checked={s.value === show.status} on:click={() => act(() => dispatch('status', s.value))}>{s.label}</button>
        {/each}
      </div>
    {/if}
  </div>
  <button class="ctx-item" role="menuitem" on:mouseenter={() => (openSub = null)} on:click={() => act(() => dispatch('details'))}><Info size={13} /> Full details</button>
  <button class="ctx-item" role="menuitem" disabled={files.length === 0} on:click={() => files[0] && act(() => showInFolder((episodes[0] ?? files[0])!.file_path))}><FolderOpen size={13} /> Open folder</button>
  <button class="ctx-item" role="menuitem" on:click={() => act(() => dispatch('rescan'))}><RotateCw size={13} /> Rescan episodes</button>

  <div class="ctx-sep"></div>
  <button class="ctx-item" role="menuitem" on:click={() => act(() => requestRemonitor(target()))}><Radar size={13} /> Monitor and search in Sonarr…</button>
  <button class="ctx-item" role="menuitem" on:click={() => act(() => requestCleanup(target()))}><Eraser size={13} /> Clean up Sonarr and files…</button>
  <button class="ctx-item danger" role="menuitem" title={REMOVAL_NOTE} on:click={() => act(() => dispatch('remove'))}><Trash2 size={13} /> Remove from library…</button>
</div>

<style>
  .ctx-backdrop {
    position: fixed;
    inset: 0;
    z-index: 40;
  }

  .ctx-menu {
    position: fixed;
    z-index: 41;
    min-width: 11rem;
    max-width: 16rem;
    background: rgba(16, 21, 32, 0.98);
    border: 1px solid rgba(var(--color-accent-rgb), 0.25);
    border-radius: 10px;
    box-shadow: 0 10px 30px rgba(0, 0, 0, 0.5);
    padding: 0.35rem;
    display: grid;
    gap: 0.15rem;
  }

  .ctx-item {
    display: flex;
    align-items: center;
    gap: 0.4rem;
    width: 100%;
    text-align: left;
    border: none;
    background: transparent;
    color: var(--color-text);
    font-family: var(--font-ui);
    font-size: 0.82rem;
    padding: 0.4rem 0.55rem;
    border-radius: 6px;
    cursor: pointer;
    white-space: nowrap;
  }

  .ctx-item:hover:not(:disabled) {
    background: rgba(var(--color-accent-rgb), 0.15);
  }

  .ctx-item:disabled {
    opacity: 0.4;
    cursor: default;
  }

  .ctx-item.danger { color: var(--color-danger-text); }
  .ctx-item.danger:hover:not(:disabled) { background: rgba(var(--color-danger-rgb), 0.15); }

  .ctx-dim { color: var(--color-muted); font-size: 0.75rem; }

  .ctx-sep {
    height: 1px;
    background: rgba(var(--color-accent-rgb), 0.15);
    margin: 0.25rem 0.3rem;
  }

  .ctx-sub { position: relative; }

  .ctx-submenu {
    display: grid;
    position: absolute;
    left: 100%;
    margin-left: 2px;
    min-width: 8rem;
    max-height: 18rem;
    overflow-y: auto;
    background: rgba(16, 21, 32, 0.99);
    border: 1px solid rgba(var(--color-accent-rgb), 0.25);
    border-radius: 10px;
    box-shadow: 0 10px 30px rgba(0, 0, 0, 0.5);
    padding: 0.35rem;
    gap: 0.1rem;
  }
  .ctx-submenu:global(.to-left) { left: auto; right: 100%; margin: 0 2px 0 0; }
  .ctx-menu:focus { outline: none; }
  .ctx-item:focus-visible { outline: 2px solid var(--color-accent); outline-offset: -2px; }
  .ctx-item.current { color: var(--color-accent); }
  .ctx-arrow { margin-left: auto; display: inline-flex; }
</style>

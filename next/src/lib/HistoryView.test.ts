// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { flushSync, tick } from 'svelte';

vi.mock('./api', () => ({ getWatchHistory: vi.fn() }));

import { getWatchHistory } from './api';
import { createClassComponent } from 'svelte/legacy';
import HistoryView from './HistoryView.svelte';

const row = (id: number) => ({
  id, anime_id: 1, anime_title: `Show ${id}`, episode: id, player: 'mpv.exe', file_path: null, source: 'auto-detect', watched_at: id,
});
// Newest first, as the backend returns it.
let rows: ReturnType<typeof row>[] = [];
const newest = (count: number) => Array.from({ length: count }, (_, i) => row(count - i));

async function settle() {
  await tick();
  await new Promise((r) => setTimeout(r, 0));
  await tick();
  flushSync();
}

const shown = () => document.querySelectorAll('tbody tr').length;

describe('HistoryView', () => {
  beforeEach(() => {
    document.body.innerHTML = '<div id="app"></div>';
    vi.mocked(getWatchHistory).mockImplementation(async (_q, limit = 50, offset = 0) => rows.slice(offset, offset + limit) as never);
  });

  it('shows new watches when it is opened again', async () => {
    rows = newest(3);
    createClassComponent({
      component: HistoryView,
      target: document.getElementById('app')!,
      props: { entries: newest(2) as never, offset: 2, hasMore: false },
    });
    await settle();
    expect(shown()).toBe(3);
  });

  it('loads more without repeating rows when new watches arrived meanwhile', async () => {
    rows = newest(60);
    createClassComponent({ component: HistoryView, target: document.getElementById('app')! });
    await settle();
    expect(shown()).toBe(50);
    rows = newest(62);
    [...document.querySelectorAll('button')].find((b) => /load more/i.test(b.textContent ?? ''))!.click();
    await settle();
    expect(shown()).toBe(60);
  });

  it('offers no more once everything is shown, also when reopened', async () => {
    rows = newest(60);
    createClassComponent({
      component: HistoryView,
      target: document.getElementById('app')!,
      props: { entries: newest(60) as never, offset: 60, hasMore: false },
    });
    await settle();
    expect(shown()).toBe(60);
    expect(document.body.textContent).not.toMatch(/load more/i);
  });
});

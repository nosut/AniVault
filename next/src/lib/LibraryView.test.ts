// @vitest-environment jsdom
import { describe, expect, it, vi, beforeEach, afterEach } from 'vitest';
import { flushSync, tick } from 'svelte';

// Fake only Date so the countdowns are deterministic; timers stay real.
vi.useFakeTimers({ toFake: ['Date'] });
vi.setSystemTime(new Date(2026, 8, 19, 12, 0, 0));
const NOW = Math.floor(Date.now() / 1000);
const H = 3600, D = 86400;

function entry(anime_id: number, title: string, airing_status: string | null) {
  return {
    anime_id, title, status: 'plan_to_watch', watched_episodes: 0, episode_count: 12,
    score: null, image_url: null, season: 'FALL', season_year: 2026, airing_status,
  };
}

function cal(anime_id: number, next_episode: number, airing_at: number) {
  return {
    anime_id, title: '', image_url: null, episode_count: null, progress: null,
    next_episode, airing_at, time_until_airing: airing_at - NOW, has_file: false, watched: false,
  };
}

vi.mock('./api', () => ({
  searchLibrary: vi.fn(async () => [
    entry(1, 'Premieres This Week', 'NOT_YET_RELEASED'),
    entry(2, 'Premieres Next Month', 'NOT_YET_RELEASED'),
    entry(3, 'Already Airing', 'RELEASING'),
    entry(4, 'Finished Long Ago', 'FINISHED'),
  ]),
  getCalendar: vi.fn(async () => [
    cal(1, 1, NOW + 3 * D + 4 * H),
    cal(2, 1, NOW + 30 * D),
    cal(3, 5, NOW + 5 * H),
  ]),
  getLibraryStats: vi.fn(async () => ({ total: 4, watching: 0, completed: 0, on_hold: 0, dropped: 0, plan_to_watch: 4 })),
  getEpisodeFilesBulk: vi.fn(async () => new Map()),
  getEpisodeFiles: vi.fn(async () => []),
  updateListEntry: vi.fn(async () => {}),
  deleteAnime: vi.fn(async () => {}),
  getUnmonitoredAnimeIds: vi.fn(async () => []),
  openEpisodeFile: vi.fn(async () => {}),
  openContainingFolder: vi.fn(async () => {}),
  scanLibraryFolders: vi.fn(async () => {}),
}));

vi.mock('./dropCleanup', async (importOriginal) => ({
  ...(await importOriginal<typeof import('./dropCleanup')>()),
  offerRemovalCleanup: vi.fn(async () => true),
  requestRemonitor: vi.fn(),
}));

import { createClassComponent } from 'svelte/legacy';
import LibraryView from './LibraryView.svelte';
import { searchLibrary, updateListEntry, deleteAnime, getUnmonitoredAnimeIds } from './api';
import { offerRemovalCleanup, requestRemonitor } from './dropCleanup';
import { resetPrefs, setPref } from './prefs';

async function settle() {
  await tick();
  await new Promise((r) => setTimeout(r, 0));
  await tick();
  flushSync();
}

function chipsByTitle(rowSelector: string, titleSelector: string): Record<string, string | null> {
  const out: Record<string, string | null> = {};
  for (const row of document.querySelectorAll(rowSelector)) {
    const title = row.querySelector(titleSelector)?.textContent?.trim() ?? '';
    out[title] = row.querySelector('.airing-chip')?.textContent?.trim() ?? null;
  }
  return out;
}

describe('LibraryView plan-to-watch airing marker', () => {
  let component: { $destroy: () => void } | undefined;

  beforeEach(() => {
    document.body.innerHTML = '<div id="app"></div>';
    resetPrefs();
    setPref('anivault-library-filter', 'plan_to_watch');
  });

  afterEach(() => {
    component?.$destroy();
    component = undefined;
  });

  it('chips premieres inside a week and already-airing shows in the table', async () => {
    component = createClassComponent({ component: LibraryView, target: document.getElementById('app')! });
    await settle();

    expect(chipsByTitle('tr.data-row', '.title-text')).toEqual({
      'Premieres This Week': 'Premieres in 3d 4h',
      'Premieres Next Month': null,
      'Already Airing': 'Airing · Ep 5 in 5h 0m',
      'Finished Long Ago': null,
    });
  });

  it('accents a chip under a day away', async () => {
    component = createClassComponent({ component: LibraryView, target: document.getElementById('app')! });
    await settle();

    const soon = [...document.querySelectorAll('.airing-chip.soon')].map((n) => n.textContent?.trim());
    expect(soon).toEqual(['Airing · Ep 5 in 5h 0m']);
  });

  it('shows the chip on grid poster cards too', async () => {
    setPref('anivault-library-viewmode', 'grid');
    component = createClassComponent({ component: LibraryView, target: document.getElementById('app')! });
    await settle();

    const chips = [...document.querySelectorAll('.poster-info .airing-chip')].map((n) => n.textContent?.trim());
    expect(chips.sort()).toEqual(['Airing · Ep 5 in 5h 0m', 'Premieres in 3d 4h']);
  });
});

describe('LibraryView unmonitored shows', () => {
  let component: { $destroy: () => void } | undefined;

  beforeEach(() => {
    document.body.innerHTML = '<div id="app"></div>';
    resetPrefs();
    setPref('anivault-library-filter', 'plan_to_watch');
    vi.mocked(getUnmonitoredAnimeIds).mockResolvedValue([4]);
    vi.mocked(requestRemonitor).mockClear();
  });

  afterEach(() => {
    component?.$destroy();
    component = undefined;
    vi.mocked(getUnmonitoredAnimeIds).mockResolvedValue([]);
  });

  const titles = () => [...document.querySelectorAll('tr.data-row .title-text')].map((n) => n.textContent?.trim());

  it('marks them, and the mark asks Sonarr to monitor and search again', async () => {
    component = createClassComponent({ component: LibraryView, target: document.getElementById('app')! });
    await settle();

    const chips = [...document.querySelectorAll<HTMLButtonElement>('.unmonitored-chip')];
    expect(chips).toHaveLength(1);
    expect(chips[0]!.closest('tr')!.querySelector('.title-text')!.textContent).toBe('Finished Long Ago');

    chips[0]!.click();
    await settle();
    expect(requestRemonitor).toHaveBeenCalledWith([{ animeId: 4, title: 'Finished Long Ago' }]);
  });

  it('can narrow the list to just them', async () => {
    component = createClassComponent({ component: LibraryView, target: document.getElementById('app')! });
    await settle();
    expect(titles()).toHaveLength(4);

    const tab = document.querySelector<HTMLButtonElement>('.unmonitored-tab')!;
    expect(tab.textContent).toContain('(1)');
    tab.click();
    await settle();
    expect(titles()).toEqual(['Finished Long Ago']);

    tab.click();
    await settle();
    expect(titles()).toHaveLength(4);
  });
});

describe('LibraryView selection', () => {
  let component: { $destroy: () => void } | undefined;

  const fall = (id: number, title: string) => entry(id, title, 'FINISHED');
  const winter = (id: number, title: string) => ({ ...entry(id, title, 'FINISHED'), season: 'WINTER', season_year: 2027 });

  function mount() {
    component = createClassComponent({ component: LibraryView, target: document.getElementById('app')! });
  }

  const groupCheck = (label: string) =>
    document.querySelector<HTMLInputElement>(`input[aria-label="Select all of ${label}"]`)!;
  const rowCheck = (title: string) =>
    document.querySelector<HTMLInputElement>(`input[aria-label="Select ${title}"]`)!;
  const checkedTitles = () =>
    [...document.querySelectorAll<HTMLInputElement>('.data-row .col-check input, .poster-check input')]
      .filter((i) => i.checked)
      .map((i) => i.getAttribute('aria-label')!.replace('Select ', ''));
  const batchCount = () => document.querySelector('.batch-count')?.textContent?.trim() ?? null;

  async function click(el: HTMLElement) {
    el.click();
    await settle();
  }

  beforeEach(() => {
    document.body.innerHTML = '<div id="app"></div>';
    resetPrefs();
    setPref('anivault-library-filter', 'plan_to_watch');
    vi.mocked(searchLibrary).mockResolvedValue([
      fall(1, 'Fall One'), fall(2, 'Fall Two'), winter(3, 'Winter One'),
    ] as never);
  });

  afterEach(async () => {
    // The selection deliberately outlives the component, so empty it here or
    // it leaks into the next test.
    for (const box of document.querySelectorAll<HTMLInputElement>('.data-row .col-check input, .poster-check input')) {
      if (box.checked) await click(box);
    }
    component?.$destroy();
    component = undefined;
  });

  it('checks one season from its header without touching the others', async () => {
    mount();
    await settle();

    await click(groupCheck('Fall 2026'));

    expect(checkedTitles()).toEqual(['Fall One', 'Fall Two']);
    expect(batchCount()).toBe('2 selected');
    expect(groupCheck('Fall 2026').checked).toBe(true);
    expect(groupCheck('Winter 2027').checked).toBe(false);
  });

  it('shows a partly checked season as indeterminate, then fills and clears it', async () => {
    mount();
    await settle();

    await click(rowCheck('Fall Two'));
    expect(groupCheck('Fall 2026').indeterminate).toBe(true);
    expect(groupCheck('Fall 2026').checked).toBe(false);

    await click(groupCheck('Fall 2026'));
    expect(checkedTitles()).toEqual(['Fall One', 'Fall Two']);
    expect(groupCheck('Fall 2026').indeterminate).toBe(false);

    await click(groupCheck('Fall 2026'));
    expect(checkedTitles()).toEqual([]);
  });

  it('selects a collapsed season without expanding it', async () => {
    setPref('anivault-library-season-collapsed', JSON.stringify({ fall2026: true }));
    mount();
    await settle();

    await click(groupCheck('Fall 2026'));

    expect(batchCount()).toBe('2 selected');
    expect(rowCheck('Fall One')).toBeNull();

    await click(groupCheck('Fall 2026'));
    expect(batchCount()).toBeNull();
  });

  it('offers the season checkbox on the poster grid too', async () => {
    setPref('anivault-library-viewmode', 'grid');
    mount();
    await settle();

    await click(groupCheck('Winter 2027'));

    expect(checkedTitles()).toEqual(['Winter One']);
  });

  it('keeps checks across a detail round trip', async () => {
    mount();
    await settle();
    await click(groupCheck('Fall 2026'));

    component!.$destroy();
    mount();
    await settle();

    expect(checkedTitles()).toEqual(['Fall One', 'Fall Two']);
    expect(batchCount()).toBe('2 selected');
    expect(groupCheck('Fall 2026').checked).toBe(true);
  });

  it('drops checks for shows that left the list while the detail view was open', async () => {
    mount();
    await settle();
    await click(groupCheck('Fall 2026'));

    component!.$destroy();
    vi.mocked(searchLibrary).mockResolvedValue([fall(1, 'Fall One'), winter(3, 'Winter One')] as never);
    mount();
    await settle();

    expect(checkedTitles()).toEqual(['Fall One']);
    expect(batchCount()).toBe('1 selected');
  });
  it('keeps a show that failed to delete, still selected, and says why in plain words', async () => {
    vi.mocked(deleteAnime).mockImplementation(async (id: number) => {
      if (id === 2) throw new Error('error returned from database: (code: 5) database is locked');
    });
    mount();
    await settle();
    await click(groupCheck('Fall 2026'));

    const button = (label: string) =>
      [...document.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim().startsWith(label))!;
    await click(button('Delete'));
    expect(document.querySelector('.batch-bar')!.textContent).toContain('AniList');
    await click(button('Confirm delete'));

    const titles = [...document.querySelectorAll('tr.data-row .title-text')].map((n) => n.textContent?.trim());
    expect(titles).toContain('Fall Two');
    expect(titles).not.toContain('Fall One');
    expect(checkedTitles()).toEqual(['Fall Two']);
    const notice = document.querySelector('.error-notice')!;
    expect(notice.textContent).toContain("Some shows couldn't be removed from your library. They're still selected.");
    expect(notice.textContent).toContain('"Fall Two" couldn\'t be removed.');
    expect(notice.textContent).not.toContain('code: 5');
    vi.mocked(deleteAnime).mockReset().mockResolvedValue(undefined);
  });
  it('offers Sonarr and file clean-up first, and removes nothing if that is cancelled', async () => {
    vi.mocked(offerRemovalCleanup).mockResolvedValueOnce(false);
    vi.mocked(deleteAnime).mockClear();
    mount();
    await settle();
    await click(groupCheck('Fall 2026'));

    const button = (label: string) =>
      [...document.querySelectorAll<HTMLButtonElement>('button')].find((b) => b.textContent?.trim().startsWith(label))!;
    await click(button('Delete'));
    await click(button('Confirm delete'));

    expect(vi.mocked(offerRemovalCleanup).mock.calls.at(-1)![0].map((s) => s.title).sort()).toEqual(['Fall One', 'Fall Two']);
    expect(deleteAnime).not.toHaveBeenCalled();
    const titles = [...document.querySelectorAll('tr.data-row .title-text')].map((n) => n.textContent?.trim());
    expect(titles).toEqual(expect.arrayContaining(['Fall One', 'Fall Two']));
    expect(checkedTitles().sort()).toEqual(['Fall One', 'Fall Two']);
  });
});

describe('LibraryView grid', () => {
  it('offers the batch actions for shows checked in the grid', async () => {
    document.body.innerHTML = '<div id="app"></div>';
    resetPrefs();
    setPref('anivault-library-viewmode', 'grid');
    vi.mocked(searchLibrary).mockResolvedValue([entry(1, 'Fall One', 'FINISHED')] as never);
    const component = createClassComponent({ component: LibraryView, target: document.getElementById('app')! });
    await settle();
    const box = document.querySelector<HTMLInputElement>('.poster-check input')!;
    box.click();
    await settle();
    expect(document.querySelector('.batch-count')?.textContent?.trim()).toBe('1 selected');
    box.click();
    await settle();
    component.$destroy();
  });
});

describe('LibraryView completed shows', () => {
  let component: { $destroy: () => void } | undefined;
  afterEach(() => component?.$destroy());

  it('moves a show back to Watching when its progress is lowered', async () => {
    document.body.innerHTML = '<div id="app"></div>';
    resetPrefs();
    setPref('anivault-library-filter', 'completed');
    vi.mocked(searchLibrary).mockResolvedValue([
      { ...entry(1, 'Finished', 'FINISHED'), status: 'completed', watched_episodes: 12, episode_count: 12 },
      { ...entry(2, 'Counted Past The End', 'FINISHED'), status: 'completed', watched_episodes: 13, episode_count: 12 },
    ] as never);
    component = createClassComponent({ component: LibraryView, target: document.getElementById('app')! });
    await settle();
    for (const b of document.querySelectorAll<HTMLButtonElement>('tr.data-row [aria-label="Decrease"]')) b.click();
    await settle();
    expect([...document.querySelectorAll('tr.data-row .title-text')].map((n) => n.textContent?.trim())).toEqual(['Counted Past The End']);
  });
});

describe('LibraryView hidden shows and playback', () => {
  let component: { $destroy: () => void; $set: (p: object) => void } | undefined;
  const mount = () => {
    component = createClassComponent({ component: LibraryView, target: document.getElementById('app')! });
  };

  beforeEach(() => {
    document.body.innerHTML = '<div id="app"></div>';
    resetPrefs();
    setPref('anivault-library-filter', 'watching');
    vi.mocked(searchLibrary).mockImplementation(async (_q, status) => (
      status === 'dropped' ? [{ ...entry(2, 'Dropped One', 'FINISHED'), status: 'dropped' }]
        : [{ ...entry(1, 'Watching One', 'RELEASING'), status: 'watching' }]
    ) as never);
  });
  afterEach(async () => {
    document.querySelectorAll<HTMLInputElement>('.data-row .col-check input').forEach((b) => { if (b.checked) b.click(); });
    await settle();
    component?.$destroy();
  });

  it('unticks shows that the chosen tab does not list', async () => {
    mount();
    await settle();
    document.querySelector<HTMLInputElement>('input[aria-label="Select Watching One"]')!.click();
    await settle();
    [...document.querySelectorAll<HTMLButtonElement>('.status-tab')].find((b) => b.textContent!.includes('Dropped'))!.click();
    await settle();
    expect(document.querySelector('.batch-bar')).toBeNull();
  });

  it('lists a show that playback just moved to Watching', async () => {
    mount();
    await settle();
    vi.mocked(searchLibrary).mockResolvedValue([
      { ...entry(1, 'Watching One', 'RELEASING'), status: 'watching' },
      { ...entry(3, 'Just Started', 'RELEASING'), status: 'watching' },
    ] as never);
    component!.$set({ events: [{ StatusChanged: { anime_id: 3, title: 'Just Started', from: 'plan_to_watch', to: 'watching' } }] });
    await settle();
    expect(document.body.textContent).toContain('Just Started');
  });

  it('reloads when the list changed in the background', async () => {
    mount();
    await settle();
    vi.mocked(searchLibrary).mockClear();
    component!.$set({ events: [{ ListChanged: {} }] });
    await settle();
    expect(searchLibrary).toHaveBeenCalled();
  });

  it('clears the selection from the batch bar', async () => {
    mount();
    await settle();
    document.querySelector<HTMLInputElement>('input[aria-label="Select Watching One"]')!.click();
    await settle();
    [...document.querySelectorAll<HTMLButtonElement>('.batch-bar button')].find((b) => b.textContent!.trim() === 'Clear')!.click();
    await settle();
    expect(document.querySelector('.batch-bar')).toBeNull();
  });

  it('sets a status from the right-click menu', async () => {
    mount();
    await settle();
    vi.mocked(updateListEntry).mockClear();
    document.querySelector('.data-row')!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    await settle();
    const item = (text: string) => [...document.querySelectorAll<HTMLButtonElement>('.ctx-item')].find((b) => b.textContent!.trim().startsWith(text))!;
    expect(item('Full details')).toBeTruthy();
    item('Set status').click();
    await settle();
    item('On Hold').click();
    await settle();
    expect(updateListEntry).toHaveBeenCalledWith(1, { status: 'on_hold' });
    expect(document.querySelector('.ctx-menu')).toBeNull();
  });
});

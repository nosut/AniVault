// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { flushSync, mount, tick, unmount } from 'svelte';

const file = (name: string, animeId: number | null) => ({
  file_path: `D:/A/${name}.mkv`, anime_id: animeId, episode: 1, confidence: 100, indexed_at: 0, ignored: false, mapping_source: 'automatic',
});
vi.mock('./api', () => ({
  ALL_KNOWN_FILES: -1,
  listKnownFiles: vi.fn(async () => [file('Mapped - 01', 3), file('Loose - 01', null)]),
  setKnownFilesIgnored: vi.fn(async () => 1),
  setKnownFileMappings: vi.fn(async () => 1),
  searchLibrary: vi.fn(async () => [{ anime_id: 8, title: 'Right Show' }]),
  searchAnime: vi.fn(async () => []),
}));

import { setKnownFileMappings, setKnownFilesIgnored } from './api';
import FileManager from './FileManager.svelte';

async function settle() { await tick(); await new Promise((r) => setTimeout(r, 0)); flushSync(); }
const button = (text: string) => [...document.querySelectorAll('button')].find((b) => b.textContent!.trim().startsWith(text))!;
let app: ReturnType<typeof mount>;
beforeEach(async () => {
  vi.clearAllMocks();
  app = mount(FileManager, { target: document.body, props: { events: [] } });
  await settle();
  document.querySelector<HTMLInputElement>('.select-all-row input')!.click();
  flushSync();
});
afterEach(() => { unmount(app); document.body.innerHTML = ''; });

it('bulk actions leave out files the filter hides', async () => {
  button('Unmapped').click();
  await settle();
  expect(document.querySelector('.bulk-count')!.textContent).toBe('1 selected');
  [...document.querySelectorAll('button')].find((b) => b.textContent!.trim() === 'Ignore')!.click();
  await settle();
  expect(setKnownFilesIgnored).toHaveBeenCalledWith(['D:/A/Loose - 01.mkv'], true);
});

it('maps the selected files to the show picked', async () => {
  button('Map to anime').click();
  flushSync();
  const input = document.querySelector<HTMLInputElement>('.map-search-row input')!;
  input.value = 'right';
  input.dispatchEvent(new Event('input', { bubbles: true }));
  flushSync();
  button('Search').click();
  await settle();
  document.querySelector<HTMLButtonElement>('.map-result')!.click();
  flushSync();
  button('Apply to 2 files').click();
  await settle();
  expect(vi.mocked(setKnownFileMappings).mock.calls[0]![0]).toHaveLength(2);
  expect(vi.mocked(setKnownFileMappings).mock.calls[0]![0][0]).toMatchObject({ anime_id: 8, episode: 1 });
});

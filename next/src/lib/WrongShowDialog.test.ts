// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { flushSync, mount, tick, unmount } from 'svelte';

vi.mock('./api', () => ({
  searchLibrary: vi.fn(async () => [{ anime_id: 8, title: 'Right Show' }]),
  searchAnime: vi.fn(async () => [{ id: 9, title: 'From AniList' }]),
  trackAs: vi.fn(async () => ({ took_back: 4, still_on_anilist: false })),
  getTrackingStatus: vi.fn(async () => ({ active: true, watching: null })),
}));

import { trackAs } from './api';
import WrongShowDialog from './WrongShowDialog.svelte';
import type { Correction } from './nowTracking';

async function settle() {
  for (let i = 0; i < 4; i++) { await tick(); await new Promise((r) => setTimeout(r, 0)); }
  flushSync();
}
const wrong: Correction = { files: [{ file: 'D:/a.mkv', episode: 4, secs: 0 }], insteadOf: { animeId: 7, title: 'Wrong Show' } };
const closed = vi.fn();
let app: ReturnType<typeof mount> | null = null;
function render(request: Correction) {
  app = mount(WrongShowDialog, { target: document.body, props: { request }, events: { close: closed } });
}
const button = (text: string) => [...document.querySelectorAll('button')].find((b) => b.textContent!.trim() === text)!;
function type(input: HTMLInputElement, value: string) {
  input.value = value;
  input.dispatchEvent(new Event('input', { bubbles: true }));
}
async function pick(source: string | null, title: string) {
  if (source) button(source).click();
  type(document.querySelector<HTMLInputElement>('.map-search-row input')!, 'show');
  flushSync();
  button('Search').click();
  await settle();
  document.querySelector<HTMLButtonElement>('.map-result')!.click();
  flushSync();
  expect(document.body.textContent).toContain(title);
}

beforeEach(() => vi.clearAllMocks());
afterEach(() => { if (app) unmount(app); app = null; document.body.innerHTML = ''; });

it('tracks the file as the show and episode picked', async () => {
  render(wrong);
  expect(document.body.textContent).toContain('Wrong Show');
  expect(button('Track this show').disabled).toBe(true);
  await pick(null, 'Right Show');
  type(document.querySelector<HTMLInputElement>('input[type=number]')!, '5');
  flushSync();
  button('Track this show').click();
  await settle();
  expect(vi.mocked(trackAs).mock.calls[0]!.slice(0, 5)).toEqual(['D:/a.mkv', 8, 5, 7, false]);
  expect(closed).toHaveBeenCalled();
});

it('says when the wrong show may still be on AniList', async () => {
  vi.mocked(trackAs).mockResolvedValueOnce({ took_back: 4, still_on_anilist: true });
  render(wrong);
  await pick('AniList', 'From AniList');
  button('Track this show').click();
  await settle();
  expect(closed).not.toHaveBeenCalled();
  expect(document.body.textContent).toContain('remove it on AniList');
});

it('moves every episode played by the same amount as the one corrected', async () => {
  render({ files: [{ file: 'e13', episode: 13, secs: 300 }, { file: 'e14', episode: 14, secs: 20 }], insteadOf: null });
  await pick(null, 'Right Show');
  type(document.querySelector<HTMLInputElement>('input[type=number]')!, '2');
  flushSync();
  button('Track this show').click();
  await settle();
  expect(vi.mocked(trackAs).mock.calls.map((c) => c.slice(0, 5))).toEqual([
    ['e13', 8, 1, null, true],
    ['e14', 8, 2, null, false],
  ]);
});

it('keeps the dialog and shows the reason when it fails', async () => {
  vi.mocked(trackAs).mockRejectedValueOnce('Enter which episode this is.');
  render({ files: [{ file: 'D:/a.mkv', episode: 0, secs: 0 }], insteadOf: null });
  await pick(null, 'Right Show');
  button('Track this show').click();
  await settle();
  expect(closed).not.toHaveBeenCalled();
  expect(document.body.textContent).toContain("couldn't be tracked");
});

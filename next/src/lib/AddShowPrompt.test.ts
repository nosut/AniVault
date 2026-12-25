// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { flushSync, mount, tick, unmount } from 'svelte';
import { get } from 'svelte/store';

vi.mock('./api', () => ({
  dismissUnlistedShow: vi.fn(async () => {}),
  notifyUnlistedShow: vi.fn(async () => {}),
  findUnlistedShow: vi.fn(async () => null),
  trackAs: vi.fn(async () => ({ took_back: null, still_on_anilist: false })),
}));

import { trackAs } from './api';
import { addPrompt, resetNowTrackingForTests } from './nowTracking';
import AddShowPrompt from './AddShowPrompt.svelte';

let app: ReturnType<typeof mount>;
const button = (text: string) => [...document.querySelectorAll('button')].find((b) => b.textContent!.trim() === text)!;
beforeEach(() => {
  resetNowTrackingForTests();
  addPrompt.set({ show: { anime_id: 5, title: 'New Show', image_url: null, episode: 3 }, files: [{ file: 'e3', episode: 3, secs: 10 }] });
  app = mount(AddShowPrompt, { target: document.body });
  flushSync();
});
afterEach(() => { unmount(app); document.body.innerHTML = ''; });

it('asks about the show and adds it only on a yes', async () => {
  expect(document.body.textContent).toContain('New Show');
  expect(trackAs).not.toHaveBeenCalled();
  button('Add and track').click();
  await tick(); await new Promise((r) => setTimeout(r, 0));
  expect(trackAs).toHaveBeenCalledTimes(1);
  expect(get(addPrompt)).toBeNull();
});

it('stays open with the reason when adding fails', async () => {
  vi.mocked(trackAs).mockRejectedValueOnce(new Error('x'));
  button('Add and track').click();
  await tick(); await new Promise((r) => setTimeout(r, 0)); flushSync();
  expect(document.body.textContent).toContain("couldn't be added");
  expect(button('Add and track')).toBeTruthy();
});

it('offers the other answers', () => {
  for (const t of ['Different show…', 'Not now', "Don't ask about this again"]) expect(button(t)).toBeTruthy();
});

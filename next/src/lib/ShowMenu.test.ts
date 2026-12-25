// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { flushSync, mount, tick, unmount } from 'svelte';

vi.mock('./notify', () => ({ playFile: vi.fn(), showInFolder: vi.fn() }));
vi.mock('./dropCleanup', () => ({ requestCleanup: vi.fn(), requestRemonitor: vi.fn(), REMOVAL_NOTE: 'note' }));

import { requestCleanup } from './dropCleanup';
import { playFile } from './notify';
import ShowMenu from './ShowMenu.svelte';

const file = (episode: number) => ({ episode, file_path: `D:/${episode}.mkv` });
const on = { close: vi.fn(), details: vi.fn(), status: vi.fn(), rescan: vi.fn(), remove: vi.fn() };
let app: ReturnType<typeof mount> | null = null;
async function open(files = [file(1), file(2), file(4)]) {
  app = mount(ShowMenu, {
    target: document.body,
    props: { x: 10, y: 10, show: { anime_id: 3, title: 'A Show', status: 'watching', watched_episodes: 2 }, files },
    events: on,
  });
  await tick();
  flushSync();
}
const item = (text: string) => [...document.querySelectorAll<HTMLButtonElement>('.ctx-item')].find((b) => b.textContent!.trim().startsWith(text))!;
async function key(k: string) {
  document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key: k, bubbles: true, cancelable: true }));
  await tick();
  flushSync();
}
const focused = () => document.activeElement!.textContent!.trim();

beforeEach(() => vi.clearAllMocks());
afterEach(() => { if (app) unmount(app); app = null; document.body.innerHTML = ''; vi.restoreAllMocks(); });

it('has every action in one menu', async () => {
  await open();
  for (const t of ['Play next Ep 4', 'Play previous Ep 2', 'Play episode', 'Set status', 'Full details', 'Open folder', 'Rescan episodes', 'Monitor and search in Sonarr', 'Clean up Sonarr and files', 'Remove from library']) {
    expect(item(t), t).toBeTruthy();
  }
  item('Play next').click();
  expect(playFile).toHaveBeenCalledWith('D:/4.mkv');
  expect(on.close).toHaveBeenCalled();
});

it('cannot play or open what is not on disk', async () => {
  await open([]);
  for (const t of ['Play next', 'Play previous', 'Play episode', 'Open folder']) expect(item(t).disabled, t).toBe(true);
});

it('reports the choice to the page', async () => {
  await open();
  item('Set status').click();
  flushSync();
  item('Dropped').click();
  expect(on.status.mock.calls[0]![0].detail).toBe('dropped');
  item('Remove from library').click();
  expect(on.remove).toHaveBeenCalled();
  item('Clean up').click();
  expect(requestCleanup).toHaveBeenCalledWith([{ animeId: 3, title: 'A Show' }]);
});

it('works from the keyboard, submenus included', async () => {
  await open();
  await key('ArrowDown');
  expect(focused()).toContain('Play next');
  await key('ArrowDown'); await key('ArrowDown');
  expect(focused()).toContain('Play episode');
  await key('ArrowRight');
  expect(focused()).toBe('Episode 1');
  await key('ArrowDown');
  expect(focused()).toBe('Episode 2');
  await key('ArrowLeft');
  expect(focused()).toContain('Play episode');
  expect(document.querySelector('.ctx-submenu')).toBeNull();
  await key('Escape');
  expect(on.close).toHaveBeenCalled();
});

it('opens submenus towards the inside of the window', async () => {
  const real = HTMLElement.prototype.getBoundingClientRect;
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    if (!this.classList.contains('ctx-submenu')) return real.call(this);
    return { left: 0, top: 0, width: 200, height: 300, right: window.innerWidth + 50, bottom: window.innerHeight + 80, x: 0, y: 0, toJSON() {} };
  });
  await open();
  item('Set status').click();
  await tick(); flushSync();
  const sub = document.querySelector<HTMLElement>('.ctx-submenu')!;
  expect(sub.classList.contains('to-left')).toBe(true);
  expect(sub.style.top).toBe('-88px');
});

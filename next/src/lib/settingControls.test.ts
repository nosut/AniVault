// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { flushSync, mount, tick, unmount } from 'svelte';

vi.mock('./api', () => ({ getSetting: vi.fn(async () => null), setSetting: vi.fn(async () => {}) }));

import { getSetting, setSetting } from './api';
import AniListAutoPull from './AniListAutoPull.svelte';
import SettingToggle from './SettingToggle.svelte';

async function settle() { await tick(); await new Promise((r) => setTimeout(r, 0)); flushSync(); }
let app: ReturnType<typeof mount>;
beforeEach(() => vi.clearAllMocks());
afterEach(() => { unmount(app); document.body.innerHTML = ''; });
const sw = () => document.querySelector<HTMLButtonElement>('[role=switch]')!;

it('is on until turned off, and saves the change', async () => {
  app = mount(SettingToggle, { target: document.body, props: { key: 'k', label: 'A setting', hint: 'What it does' } });
  await settle();
  expect(sw().getAttribute('aria-checked')).toBe('true');
  sw().click();
  await settle();
  expect(setSetting).toHaveBeenCalledWith('k', false);
  expect(sw().getAttribute('aria-checked')).toBe('false');
});

it('switches back when saving fails', async () => {
  vi.mocked(setSetting).mockRejectedValueOnce(new Error('locked'));
  app = mount(SettingToggle, { target: document.body, props: { key: 'k', label: 'A setting', hint: '' } });
  await settle();
  sw().click();
  await settle();
  expect(sw().getAttribute('aria-checked')).toBe('true');
  expect(document.body.textContent).toContain("couldn't be saved");
});

it('checks AniList hourly by default and can be turned off', async () => {
  app = mount(AniListAutoPull, { target: document.body });
  await settle();
  const select = document.querySelector('select')!;
  expect(select.value).toBe('60');
  select.value = '0';
  select.dispatchEvent(new Event('change', { bubbles: true }));
  await settle();
  expect(getSetting).toHaveBeenCalledWith('anilist.auto_pull_minutes');
  expect(setSetting).toHaveBeenCalledWith('anilist.auto_pull_minutes', 0);
});

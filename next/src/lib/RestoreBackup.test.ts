// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from 'vitest';
import { flushSync, tick } from 'svelte';
import { createClassComponent } from 'svelte/legacy';

vi.mock('./api', () => ({
  listBackups: vi.fn(async () => [
    { path: 'C:/data/a.db.pre-restore.300', taken_at: 300, size_bytes: 2048, before_restore: true },
    { path: 'C:/data/a.db.backup.200', taken_at: 200, size_bytes: 1024, before_restore: false },
  ]),
  restoreDatabase: vi.fn(async () => 'ok'),
}));

import { restoreDatabase } from './api';
import RestoreBackup from './RestoreBackup.svelte';

async function settle() {
  await tick();
  await new Promise((r) => setTimeout(r, 0));
  flushSync();
}
const button = (label: string) =>
  [...document.querySelectorAll('button')].find((b) => b.textContent!.trim() === label);

beforeEach(() => {
  document.body.innerHTML = '<div id="app"></div>';
  vi.mocked(restoreDatabase).mockClear();
});

it('restores the chosen backup only after saying what is replaced', async () => {
  createClassComponent({ component: RestoreBackup, target: document.getElementById('app')! });
  await settle();
  expect(document.querySelectorAll('.backup-row')).toHaveLength(2);
  expect(document.body.textContent).toContain('Saved before a restore');

  document.querySelectorAll<HTMLButtonElement>('.backup-row button')[1]!.click();
  await settle();
  expect(restoreDatabase).not.toHaveBeenCalled();
  expect(document.body.textContent).toContain('replaces');

  button('Cancel')!.click();
  await settle();
  expect(button('Replace and restart')).toBeUndefined();

  document.querySelectorAll<HTMLButtonElement>('.backup-row button')[1]!.click();
  await settle();
  button('Replace and restart')!.click();
  await settle();
  expect(restoreDatabase).toHaveBeenCalledWith('C:/data/a.db.backup.200');
});

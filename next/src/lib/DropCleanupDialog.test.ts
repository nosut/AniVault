// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { flushSync, tick } from 'svelte';

vi.mock('./api', () => ({
  getSetting: vi.fn(async () => null),
  getStatusChangePreview: vi.fn(),
  removeFromSonarr: vi.fn(async () => {}),
  setSonarrMonitored: vi.fn(async () => {}),
  deleteAnimeFiles: vi.fn(async () => ({ deleted: [], freed_bytes: 0, failed: [] })),
}));

import { getStatusChangePreview, removeFromSonarr } from './api';
import { createClassComponent } from 'svelte/legacy';
import DropCleanupDialog from './DropCleanupDialog.svelte';

function preview(also_covers: string[]) {
  return [{
    anime_id: 2,
    sonarr: { sonarr_id: 10, title: 'Big Show', monitored: true, shared_with: [], also_covers },
    sonarr_missing: false,
    sonarr_error: null,
    file_count: 0,
    total_bytes: 0,
  }];
}

async function settle() {
  await tick();
  await new Promise((r) => setTimeout(r, 0));
  await tick();
  flushSync();
}

async function tickOption(label: string) {
  const el = [...document.querySelectorAll('label')].find((l) => l.textContent?.trim() === label);
  if (!el) throw new Error(`no option "${label}"`);
  el.querySelector('input')!.click();
  await settle();
}

const apply = () => [...document.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Apply')!;

async function chooseDeleteFiles() {
  createClassComponent({
    component: DropCleanupDialog,
    target: document.getElementById('app')!,
    props: { request: { kind: 'drop', status: 'dropped', shows: [{ animeId: 2, title: 'Season 2' }] } },
  });
  await settle();
  await tickOption('Remove the series from Sonarr');
  await tickOption('Also have Sonarr delete its files');
}

describe('deleting a Sonarr series that other shows use', () => {
  beforeEach(() => {
    document.body.innerHTML = '<div id="app"></div>';
    vi.mocked(removeFromSonarr).mockClear();
  });

  it('names the other shows and waits for a second confirmation', async () => {
    vi.mocked(getStatusChangePreview).mockResolvedValue(preview(['Season 1']));
    await chooseDeleteFiles();
    expect(apply().disabled).toBe(true);

    await tickOption('Delete the files for Season 1 too');
    expect(apply().disabled).toBe(false);
    apply().click();
    await settle();
    expect(removeFromSonarr).toHaveBeenCalledWith(10, true);
  });

  it('asks nothing more when the series covers only this show', async () => {
    vi.mocked(getStatusChangePreview).mockResolvedValue(preview([]));
    await chooseDeleteFiles();
    expect(apply().disabled).toBe(false);
  });
});

it('says a removed show stays on AniList', async () => {
  document.body.innerHTML = '<div id="app"></div>';
  vi.mocked(getStatusChangePreview).mockResolvedValue(preview([]));
  createClassComponent({
    component: DropCleanupDialog,
    target: document.getElementById('app')!,
    props: { request: { kind: 'remove', status: 'removed', shows: [{ animeId: 2, title: 'Season 2' }], settle: () => {} } },
  });
  await settle();
  expect(document.body.textContent).toContain('AniList');
});

it('asks before a removal that has nothing to clean up, when told to', async () => {
  document.body.innerHTML = '<div id="app"></div>';
  vi.mocked(getStatusChangePreview).mockResolvedValue([{ ...preview([])[0]!, sonarr: null }] as never);
  const settled = vi.fn();
  createClassComponent({
    component: DropCleanupDialog,
    target: document.getElementById('app')!,
    props: { request: { kind: 'remove', status: 'removed', shows: [{ animeId: 2, title: 'Season 2' }], settle: settled, alwaysAsk: true } },
  });
  await settle();
  expect(settled).not.toHaveBeenCalled();
  expect(document.body.textContent).toContain('Remove Season 2 from your library?');
  [...document.querySelectorAll('button')].find((b) => b.textContent?.trim() === 'Remove')!.click();
  expect(settled).toHaveBeenCalledWith(true);
});

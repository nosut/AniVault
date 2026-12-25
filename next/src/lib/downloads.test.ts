// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';

const item = { anime_id: 1, title: 'A', image_url: null, episode: 4, percent: 75, state: 'downloading', seconds_left: 90 } as const;
vi.mock('./api', () => ({ getDownloadQueue: vi.fn(async () => []) }));

import { getDownloadQueue } from './api';
import { downloadLabel, downloads, downloadsFailed, startDownloadPolling } from './downloads';

let hidden = false;
beforeEach(() => {
  vi.useFakeTimers();
  hidden = false;
  Object.defineProperty(document, 'hidden', { configurable: true, get: () => hidden });
  vi.mocked(getDownloadQueue).mockReset().mockResolvedValue([item]);
});
afterEach(() => vi.useRealTimers());

it('asks Sonarr while a page shows downloads and the window is visible', async () => {
  const stop = startDownloadPolling();
  await vi.advanceTimersByTimeAsync(0);
  expect(get(downloads)).toEqual([item]);
  await vi.advanceTimersByTimeAsync(10_000);
  expect(getDownloadQueue).toHaveBeenCalledTimes(2);
  hidden = true;
  await vi.advanceTimersByTimeAsync(60_000);
  expect(getDownloadQueue).toHaveBeenCalledTimes(2);
  hidden = false;
  stop();
  await vi.advanceTimersByTimeAsync(60_000);
  expect(getDownloadQueue).toHaveBeenCalledTimes(2);
});

it('drops the old list and says so when Sonarr stops answering', async () => {
  const stop = startDownloadPolling();
  await vi.advanceTimersByTimeAsync(0);
  vi.mocked(getDownloadQueue).mockRejectedValue(new Error('down'));
  await vi.advanceTimersByTimeAsync(10_000);
  expect(get(downloads)).toEqual([]);
  expect(get(downloadsFailed)).toBe(true);
  stop();
});

it('describes a download in a few words', () => {
  expect(downloadLabel(item)).toBe('75% · 2 min left');
  expect(downloadLabel({ ...item, seconds_left: 5400 })).toBe('75% · 1 h 30 min left');
  expect(downloadLabel({ ...item, seconds_left: null })).toBe('75%');
  expect(downloadLabel({ ...item, state: 'queued' })).toBe('Waiting');
  expect(downloadLabel({ ...item, state: 'paused' })).toBe('Paused at 75%');
  expect(downloadLabel({ ...item, state: 'importing' })).toBe('Importing');
  expect(downloadLabel({ ...item, state: 'attention' })).toBe('Needs attention in Sonarr');
});

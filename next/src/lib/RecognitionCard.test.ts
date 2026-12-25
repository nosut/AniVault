// @vitest-environment jsdom
import { expect, it, vi } from 'vitest';
import { flushSync, mount, tick } from 'svelte';

vi.mock('./api', () => ({ confirmIdentification: vi.fn(async () => {}) }));

import { confirmIdentification } from './api';
import RecognitionCard from './RecognitionCard.svelte';
import { correction } from './nowTracking';
import { get } from 'svelte/store';

it('leaves an unknown episode to the backend, and names the show it confirmed', async () => {
  mount(RecognitionCard, {
    target: document.body,
    props: { events: [{ PlaybackDetected: {
      player_name: 'mpv', file_path: 'D:/x.mkv', window_title: null, episode_guess: 0, detected_at_unix: 1,
      candidates: [{ anime_id: 9, title: 'A Movie', confidence: 45, match_source: 'title_match' }],
    } }] as never },
  });
  flushSync();
  const button = document.querySelector<HTMLButtonElement>('.rc-confirm')!;
  expect(button.textContent!.trim()).toBe('Confirm');
  button.click();
  await tick();
  await new Promise((r) => setTimeout(r, 0));
  expect(confirmIdentification).toHaveBeenCalledWith('D:/x.mkv', 9, 0);
  expect(document.body.textContent).toContain('A Movie');
});

it('lets the user pick another show or enter the episode', () => {
  document.body.innerHTML = '';
  mount(RecognitionCard, {
    target: document.body,
    props: { events: [{ PlaybackDetected: {
      player_name: 'mpv', file_path: 'D:/x.mkv', window_title: null, episode_guess: 0, detected_at_unix: 1,
      candidates: [{ anime_id: 9, title: 'A Movie', confidence: 45, match_source: 'title_match' }],
    } }] as never },
  });
  flushSync();
  [...document.querySelectorAll('button')].find((b) => b.textContent!.includes('Choose show and episode'))!.click();
  expect(get(correction)).toEqual({ files: [{ file: 'D:/x.mkv', episode: 0, secs: 0 }], insteadOf: null });
});

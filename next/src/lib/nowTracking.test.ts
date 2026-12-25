// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';

vi.mock('./api', () => ({
  findUnlistedShow: vi.fn(async () => null),
  dismissUnlistedShow: vi.fn(async () => {}),
  notifyUnlistedShow: vi.fn(async () => {}),
  trackAs: vi.fn(async () => ({ took_back: null, still_on_anilist: false })),
}));

import { dismissUnlistedShow, findUnlistedShow, notifyUnlistedShow, trackAs, type TrackingStatus } from './api';
import { acceptPrompt, addPrompt, chooseShow, correction, neverAsk, notNow, noteWatching, resetNowTrackingForTests } from './nowTracking';

const playing = (file: string | null): TrackingStatus => ({
  active: true,
  watching: file ? { player_name: 'mpv', file_path: file, window_title: null, episode_guess: 1 } : null,
});
const show = (episode: number) => ({ anime_id: 5, title: 'New Show', image_url: null, episode });

/** Play `file` from second `from` to `to`, polled every 2 seconds. */
async function play(file: string, from: number, to: number) {
  for (let t = from; t <= to; t += 2) await noteWatching(playing(file), t * 1000);
}

beforeEach(() => {
  vi.clearAllMocks();
  vi.mocked(findUnlistedShow).mockImplementation(async (file) => show(Number(/\d+/.exec(file)![0])));
  resetNowTrackingForTests();
});

describe('asking to add a show', () => {
  it('asks once per file, only after it has played for a few seconds', async () => {
    await play('e1', 0, 6);
    expect(findUnlistedShow).not.toHaveBeenCalled();
    await play('e1', 8, 60);
    expect(findUnlistedShow).toHaveBeenCalledTimes(1);
    expect(get(addPrompt)!.show.title).toBe('New Show');
    expect(notifyUnlistedShow).toHaveBeenCalledTimes(1);
  });

  it('records every episode watched long enough while the question was open', async () => {
    await play('e1', 0, 130);
    await play('e2', 140, 170);
    expect(notifyUnlistedShow).toHaveBeenCalledTimes(1);
    await acceptPrompt();
    expect(vi.mocked(trackAs).mock.calls.map((c) => c.slice(0, 5))).toEqual([
      ['e1', 5, 1, null, true],
      ['e2', 5, 2, null, false],
    ]);
    expect(get(addPrompt)).toBeNull();
  });

  it('keeps the question when adding fails', async () => {
    await play('e1', 0, 20);
    vi.mocked(trackAs).mockRejectedValueOnce(new Error('offline'));
    await expect(acceptPrompt()).rejects.toThrow('offline');
    expect(get(addPrompt)).not.toBeNull();
  });

  it('does not ask again after Not now, until AniVault restarts', async () => {
    await play('e1', 0, 20);
    notNow();
    await play('e2', 30, 60);
    expect(get(addPrompt)).toBeNull();
    expect(dismissUnlistedShow).not.toHaveBeenCalled();
  });

  it("saves Don't ask again", async () => {
    await play('e1', 0, 20);
    await neverAsk();
    expect(dismissUnlistedShow).toHaveBeenCalledWith(5);
    expect(get(addPrompt)).toBeNull();
  });

  it('hands the played files to the show picker', async () => {
    await play('e1', 0, 20);
    chooseShow();
    expect(get(correction)).toMatchObject({ insteadOf: null, files: [{ file: 'e1', episode: 1 }] });
    expect(get(addPrompt)).toBeNull();
  });

  it('looks a file up again a minute after a failed lookup, not on every poll', async () => {
    vi.mocked(findUnlistedShow).mockRejectedValueOnce(new Error('offline'));
    await play('e1', 0, 40);
    expect(findUnlistedShow).toHaveBeenCalledTimes(1);
    await play('e1', 42, 90);
    expect(findUnlistedShow).toHaveBeenCalledTimes(2);
    expect(get(addPrompt)).not.toBeNull();
  });

  it('keeps the first question waiting while a second show plays', async () => {
    vi.mocked(findUnlistedShow).mockImplementation(async (file) => ({ ...show(1), anime_id: file === 'a1' ? 5 : 6, title: file }));
    await play('a1', 0, 130);
    await play('b1', 140, 160);
    expect(get(addPrompt)!.show.title).toBe('a1');
    await acceptPrompt();
    expect(vi.mocked(trackAs).mock.calls[0]!.slice(0, 5)).toEqual(['a1', 5, 1, null, true]);
    expect(get(addPrompt)!.show.title).toBe('b1');
    notNow();
    expect(get(addPrompt)).toBeNull();
  });
});

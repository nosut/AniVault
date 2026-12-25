// Two questions about what's playing: "this is another show" and "this show
// isn't in your library, add it?". App.svelte shows both.
import { get, writable } from 'svelte/store';
import {
  dismissUnlistedShow,
  findUnlistedShow,
  notifyUnlistedShow,
  trackAs,
  type TrackAsReport,
  type TrackingStatus,
  type UnlistedShow,
} from './api';
import { currentShow, loadShow } from './playback';

export interface PlayedFile {
  /** Path, or the window title for players that give no path. */
  file: string;
  /** 0 when unknown. */
  episode: number;
  /** How long it has been playing, as far as this window saw. */
  secs: number;
}

export interface Correction {
  files: PlayedFile[];
  /** The show it was wrongly taken for. */
  insteadOf: { animeId: number; title: string } | null;
}

export interface AddPrompt {
  show: UnlistedShow;
  /** Every episode of it played since the question came up. */
  files: PlayedFile[];
}

/** Set to open the "Which show is this?" dialog. */
export const correction = writable<Correction | null>(null);
export const addPrompt = writable<AddPrompt | null>(null);

/** Played this long before asking, so a quick look at a file raises nothing. */
const ASK_AFTER_SECS = 10;
/** The engine's own bar for counting an episode as watched. */
const WATCHED_SECS = 120;
/** A hidden window's timers can slow down to one a minute; a longer gap is
 *  the computer sleeping. */
const MAX_GAP_MS = 90_000;
const RETRY_MS = 60_000;
const LOOK_AGAIN_MS = 30 * 60_000;

let last: { file: string; at: number } | null = null;
let played = new Map<string, number>();
let nextLookup = new Map<string, number>();
let notNowIds = new Set<number>();

/** Questions about other shows, behind the one on screen. */
let waiting: AddPrompt[] = [];

function updatePrompts(change: (p: AddPrompt) => AddPrompt) {
  waiting = waiting.map(change);
  const open = get(addPrompt);
  const next = open && change(open);
  if (next !== open) addPrompt.set(next);
}

/** The question on screen was answered: show the next. */
function nextPrompt() {
  addPrompt.set(waiting[0] ?? null);
  waiting = waiting.slice(1);
}

/** Called with every status poll. */
export async function noteWatching(status: TrackingStatus, nowMs: number): Promise<void> {
  const watching = status.watching;
  const file = watching?.file_path;
  if (!watching || !file) {
    last = null;
    return;
  }
  const gap = last?.file === file ? nowMs - last.at : 0;
  last = { file, at: nowMs };
  const secs = (played.get(file) ?? 0) + (gap <= MAX_GAP_MS ? gap / 1000 : 0);
  played.set(file, secs);
  updatePrompts((p) => (p.files.some((f) => f.file === file)
    ? { ...p, files: p.files.map((f) => (f.file === file ? { ...f, secs } : f)) }
    : p));
  if (secs < ASK_AFTER_SECS || (nextLookup.get(file) ?? 0) > nowMs) return;

  nextLookup.set(file, nowMs + LOOK_AGAIN_MS);
  let show: UnlistedShow | null;
  try {
    show = await findUnlistedShow(file, watching.window_title);
  } catch {
    // Usually no connection. Nothing was recorded, so asking later is fine.
    nextLookup.set(file, nowMs + RETRY_MS);
    return;
  }
  if (!show || notNowIds.has(show.anime_id)) return;
  const entry = { file, episode: show.episode, secs };
  const { anime_id } = show;
  if ([get(addPrompt), ...waiting].some((p) => p?.show.anime_id === anime_id)) {
    updatePrompts((p) => (p.show.anime_id === anime_id
      ? { ...p, files: [...p.files.filter((f) => f.file !== file), entry] }
      : p));
    return;
  }
  // One question at a time: an unanswered one keeps its place.
  if (get(addPrompt)) waiting = [...waiting, { show, files: [entry] }];
  else addPrompt.set({ show, files: [entry] });
  // The window may be in the tray or behind the player.
  if (!document.hasFocus()) notifyUnlistedShow(show.title).catch(() => {});
}

/** Track the files as `animeId`, in episode order. */
export async function trackFiles(files: PlayedFile[], animeId: number, insteadOf: number | null): Promise<TrackAsReport> {
  const total: TrackAsReport = { took_back: null, still_on_anilist: false };
  for (const f of [...files].sort((a, b) => a.episode - b.episode)) {
    const report = await trackAs(f.file, animeId, f.episode, insteadOf, f.secs >= WATCHED_SECS);
    total.took_back ??= report.took_back;
    total.still_on_anilist ||= report.still_on_anilist;
  }
  if (insteadOf != null && get(currentShow)?.animeId === insteadOf) void loadShow(animeId);
  return total;
}

export async function acceptPrompt(): Promise<void> {
  const prompt = get(addPrompt);
  if (!prompt) return;
  await trackFiles(prompt.files, prompt.show.anime_id, null);
  nextPrompt();
}

/** "Not this show?": what's playing was taken for `insteadOf`. */
export function askWhichShow(status: TrackingStatus, insteadOf: Correction['insteadOf']): void {
  const w = status.watching;
  if (!w?.file_path) return;
  correction.set({ files: [{ file: w.file_path, episode: w.episode_guess ?? 0, secs: 0 }], insteadOf });
}

/** Leave it for this session. */
export function notNow(): void {
  const prompt = get(addPrompt);
  if (prompt) notNowIds.add(prompt.show.anime_id);
  nextPrompt();
}

export async function neverAsk(): Promise<void> {
  const prompt = get(addPrompt);
  if (!prompt) return;
  await dismissUnlistedShow(prompt.show.anime_id);
  nextPrompt();
}

/** The guess is wrong: pick the show by hand. */
export function chooseShow(): void {
  const prompt = get(addPrompt);
  if (!prompt) return;
  correction.set({ files: prompt.files, insteadOf: null });
  nextPrompt();
}

export function resetNowTrackingForTests(): void {
  last = null;
  played = new Map();
  nextLookup = new Map();
  notNowIds = new Set();
  correction.set(null);
  addPrompt.set(null);
  waiting = [];
}

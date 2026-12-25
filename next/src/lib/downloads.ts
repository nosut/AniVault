// Sonarr's download queue, polled only while a page that shows it is open and
// the window is visible.
import { writable } from 'svelte/store';
import { getDownloadQueue, type DownloadEntry } from './api';

const POLL_MS = 10_000;

export const downloads = writable<DownloadEntry[]>([]);
/** Sonarr is connected but didn't answer. */
export const downloadsFailed = writable(false);

export function startDownloadPolling(): () => void {
  let stopped = false;
  let busy = false;
  async function poll() {
    if (busy || document.hidden) return;
    busy = true;
    try {
      const queue = await getDownloadQueue();
      if (!stopped) {
        downloads.set(queue ?? []);
        downloadsFailed.set(false);
      }
    } catch {
      if (!stopped) {
        downloads.set([]);
        downloadsFailed.set(true);
      }
    } finally {
      busy = false;
    }
  }
  void poll();
  const timer = setInterval(poll, POLL_MS);
  return () => {
    stopped = true;
    clearInterval(timer);
    downloads.set([]);
    downloadsFailed.set(false);
  };
}

export function findDownload(list: DownloadEntry[], animeId: number, episode: number | null): DownloadEntry | undefined {
  return episode == null ? undefined : list.find((d) => d.anime_id === animeId && d.episode === episode);
}

function timeLeft(seconds: number): string {
  const minutes = Math.round(seconds / 60);
  if (minutes < 1) return 'under a minute left';
  if (minutes < 60) return `${minutes} min left`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} h ${minutes % 60} min left`;
  return `${Math.floor(hours / 24)} d ${hours % 24} h left`;
}

export function downloadLabel(d: DownloadEntry): string {
  switch (d.state) {
    case 'queued': return 'Waiting';
    case 'paused': return `Paused at ${d.percent}%`;
    case 'importing': return 'Importing';
    case 'attention': return 'Needs attention in Sonarr';
    default: return d.seconds_left == null ? `${d.percent}%` : `${d.percent}% · ${timeLeft(d.seconds_left)}`;
  }
}

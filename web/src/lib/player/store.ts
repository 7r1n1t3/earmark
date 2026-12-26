// The one player: it outlives the pages, and knows the tracks they showed it.
// Only uploaded files get here; entries have links and nothing to play.
import { writable } from 'svelte/store';
import { api, fail } from '$lib/api/client';
import { adopt, beforeSignIn } from '$lib/session.svelte';
import type { Me } from '$lib/types/Me';
import { connectMediaSession } from './mediaSession';

export type Format = 'mp3' | 'original';

export interface Track {
  id: string;
  title: string;
  artist: string;
  color: string;
  status: 'preparing' | 'ready' | 'failed';
  duration: number | null;
  peaks: number[] | null;
}

export interface PlayerState {
  track: Track | null;
  playing: boolean;
  /** Seconds. */
  time: number;
  duration: number;
  format: Format;
  /** An error code, or `cannot_play`. */
  error: string | null;
}

interface Deps {
  audio: () => HTMLAudioElement;
  /** Keeps the chosen format with the account. */
  save: (format: Format) => Promise<unknown>;
  /** What the server answers for an address that did not play: a code, or null. */
  probe: (url: string) => Promise<string | null>;
}

export function createPlayer({ audio, save, probe }: Deps) {
  let state: PlayerState = {
    track: null,
    playing: false,
    time: 0,
    duration: 0,
    format: 'mp3',
    error: null
  };
  const store = writable(state);
  const set = (changes: Partial<PlayerState>) => store.set((state = { ...state, ...changes }));

  const tracks = new Map<string, Track>();
  let queue: string[] = [];
  let element: HTMLAudioElement | undefined;
  /** Seconds, or a fraction of the length, to go to once the file says how long it is. */
  let pending: ((duration: number) => number) | null = null;

  function el(): HTMLAudioElement {
    if (element) return element;
    element = audio();
    element.addEventListener('play', () => set({ playing: true }));
    element.addEventListener('pause', () => set({ playing: false }));
    element.addEventListener('timeupdate', () => {
      if (state.track && !pending) set({ time: element!.currentTime });
    });
    element.addEventListener('loadedmetadata', () => {
      if (pending) {
        element!.currentTime = pending(state.track?.duration ?? element!.duration);
        pending = null;
      }
      const duration = state.track?.duration ?? element!.duration;
      set({ duration: Number.isFinite(duration) ? duration : 0, time: element!.currentTime });
    });
    element.addEventListener('ended', () => skip(1));
    element.addEventListener('error', failed);
    return element;
  }

  async function failed() {
    const url = state.track && el().src;
    if (!url) return;
    const code = await probe(url);
    if (el().src === url) set({ error: code ?? 'cannot_play', playing: false });
  }

  function address(track: Track): string {
    // While it is being converted only the original is there, and asking for it
    // keeps the address meaning the same bytes once the MP3 exists.
    const format = track.status === 'preparing' ? 'original' : state.format;
    return `/api/items/${track.id}/stream?format=${format}`;
  }

  function start() {
    // A refusal shows up as an `error` event, or is the browser not allowing it.
    el()
      .play()
      ?.catch(() => {});
  }

  function load(track: Track, play: boolean) {
    pending = null;
    el().src = address(track);
    set({ track, time: 0, duration: track.duration ?? 0, error: null });
    if (play) start();
  }

  /** Plays what is on, anew if it failed. */
  function resume() {
    if (!state.track) return;
    if (state.error) load(state.track, true);
    else if (el().paused) start();
  }

  function pause() {
    if (state.track) el().pause();
  }

  function toggle() {
    if (state.track && !state.error && !el().paused) pause();
    else resume();
  }

  function play(id: string, list: string[]) {
    queue = list;
    if (id === state.track?.id) return toggle();
    const track = tracks.get(id);
    if (track) load(track, true);
  }

  function skip(by: number) {
    if (!state.track) return;
    let at = queue.indexOf(state.track.id);
    if (at < 0) return;
    // An id without a track is an item that has been removed since.
    for (at += by; at >= 0 && at < queue.length; at += by) {
      const next = tracks.get(queue[at]);
      if (next) return load(next, true);
    }
  }

  /** Goes to a fraction of the track, starting it if it is not the one on. */
  function seek(id: string, fraction: number, list: string[]) {
    if (id !== state.track?.id) play(id, list);
    if (id !== state.track?.id) return;
    const to = (duration: number) => Math.max(0, Math.min(1, fraction)) * duration;
    const duration = state.track.duration ?? el().duration;
    if (el().readyState && Number.isFinite(duration)) {
      el().currentTime = to(duration);
      set({ time: el().currentTime, duration });
    } else {
      pending = to;
    }
  }

  function useFormat(format: Format) {
    if (format === state.format) return;
    set({ format });
    const track = state.track;
    if (!track || el().src.endsWith(address(track))) return;
    // Until the file has said how long it is, as just after another switch, the
    // element is at the start and only the state knows the place. A place not
    // yet gone to is kept as it is.
    const at = el().readyState && !pending ? el().currentTime : state.time;
    const [playing, waiting] = [state.playing, pending];
    load(track, playing);
    if (!playing) set({ playing: false });
    pending = waiting ?? (() => at);
    set({ time: at });
  }

  function setFormat(format: Format) {
    useFormat(format);
    save(format).catch(() => {});
  }

  /** Lets go of the track that is on. */
  function unload() {
    if (!state.track) return;
    pending = null;
    set({ track: null, playing: false, time: 0, duration: 0, error: null });
    el().pause();
    el().removeAttribute('src');
  }

  return {
    subscribe: store.subscribe,
    play,
    resume,
    pause,
    toggle,
    skip,
    seek,
    setFormat,
    /** As `setFormat`, for a setting the account already has. */
    useFormat,
    /** Takes on what a page knows about tracks. */
    remember(list: Track[]) {
      for (const track of list) tracks.set(track.id, track);
      const on = state.track && list.find((track) => track.id === state.track!.id);
      if (on) set({ track: on, duration: on.duration ?? state.duration });
    },
    forget(id: string) {
      tracks.delete(id);
      if (state.track?.id === id) unload();
    },
    /** Silent and empty, as for someone who has signed out. */
    stop() {
      tracks.clear();
      queue = [];
      unload();
    }
  };
}

export const player = createPlayer({
  audio: () => new Audio(),
  save: async (format) => adopt(await api<Me>('PATCH', '/me', { stream_format: format })),
  async probe(url) {
    // The element gives no reason, so the first byte is asked for again.
    try {
      const response = await fetch(url, { headers: { range: 'bytes=0-0' } });
      if (response.ok) return null;
      const body = await response.json().catch(() => undefined);
      return fail(body?.code ?? 'internal').code;
    } catch {
      return 'network';
    }
  }
});

beforeSignIn(player.stop);
if (typeof navigator !== 'undefined' && 'mediaSession' in navigator) {
  connectMediaSession(player, navigator.mediaSession, MediaMetadata);
}

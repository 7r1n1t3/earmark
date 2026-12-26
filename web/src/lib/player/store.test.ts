import { describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { createPlayer, type Track } from './store';

/** As much of an audio element as the player uses. */
class FakeAudio extends EventTarget {
  src = '';
  currentTime = 0;
  duration = NaN;
  paused = true;
  readyState = 0;
  play = vi.fn(async () => {
    this.paused = false;
    this.dispatchEvent(new Event('play'));
  });
  pause = vi.fn(() => {
    this.paused = true;
    this.dispatchEvent(new Event('pause'));
  });
  load = vi.fn();
  removeAttribute() {
    this.src = '';
  }
  /** The file's header has arrived. */
  loaded(duration: number) {
    this.duration = duration;
    this.readyState = 1;
    this.dispatchEvent(new Event('loadedmetadata'));
  }
}

const track = (id: string, changes: Partial<Track> = {}): Track => ({
  id,
  title: id,
  artist: '',
  color: '#000000',
  status: 'ready',
  duration: 100,
  peaks: [1],
  ...changes
});

function setup() {
  const audio = new FakeAudio();
  const save = vi.fn(async () => {});
  const probe = vi.fn(async () => 'storage_unavailable' as string | null);
  const player = createPlayer({ audio: () => audio as unknown as HTMLAudioElement, save, probe });
  player.remember([track('a'), track('b'), track('c', { status: 'preparing', duration: null })]);
  return { player, audio, save, probe, state: () => get(player) };
}

describe('the player', () => {
  it('plays in the chosen format, and the original while preparing', () => {
    const { player, audio } = setup();
    player.play('a', ['a', 'b']);
    expect(audio.src).toBe('/api/items/a/stream?format=mp3');
    player.play('c', ['c']);
    expect(audio.src).toBe('/api/items/c/stream?format=original');
  });

  it('pauses and resumes the item that is on', () => {
    const { player, audio, state } = setup();
    player.play('a', ['a']);
    expect(state().playing).toBe(true);
    player.play('a', ['a']);
    expect(state().playing).toBe(false);
    player.play('a', ['a']);
    expect(state().playing).toBe(true);
    expect(audio.src).toBe('/api/items/a/stream?format=mp3');
  });

  it('goes through the queue, also when a track ends', () => {
    const { player, audio, state } = setup();
    player.play('a', ['a', 'b']);
    audio.dispatchEvent(new Event('ended'));
    expect(state().track?.id).toBe('b');
    player.skip(1);
    expect(state().track?.id).toBe('b');
    player.skip(-1);
    expect(state().track?.id).toBe('a');
  });

  it('keeps the place when the format changes', () => {
    const { player, audio, save, state } = setup();
    player.play('a', ['a']);
    audio.loaded(100);
    audio.currentTime = 42;
    player.setFormat('original');
    expect(save).toHaveBeenCalledWith('original');
    expect(audio.src).toBe('/api/items/a/stream?format=original');
    audio.currentTime = 0;
    audio.loaded(100);
    expect(audio.currentTime).toBe(42);
    expect(state().format).toBe('original');
    expect(state().playing).toBe(true);
  });

  it('stays paused over a change of format, and saves only a choice', () => {
    const { player, save, state } = setup();
    player.play('a', ['a']);
    player.toggle();
    player.useFormat('original');
    expect(save).not.toHaveBeenCalled();
    expect(state().playing).toBe(false);
  });

  it('seeks once the length is known', () => {
    const { player, audio } = setup();
    player.seek('b', 0.5, ['a', 'b']);
    expect(audio.src).toBe('/api/items/b/stream?format=mp3');
    audio.loaded(80);
    expect(audio.currentTime).toBe(50);
    player.seek('b', 0.1, ['b']);
    expect(audio.currentTime).toBe(10);
  });

  it('takes newer facts about the track that is on', () => {
    const { player, state } = setup();
    player.play('c', ['c']);
    player.remember([track('c', { peaks: [0.5] })]);
    expect(state().track?.peaks).toEqual([0.5]);
  });

  it('says why a track cannot be played', async () => {
    const { player, audio, probe, state } = setup();
    player.play('a', ['a']);
    audio.dispatchEvent(new Event('error'));
    await vi.waitFor(() => expect(state().error).toBe('storage_unavailable'));
    expect(probe).toHaveBeenCalledWith('/api/items/a/stream?format=mp3');
    probe.mockResolvedValueOnce(null);
    audio.dispatchEvent(new Event('error'));
    await vi.waitFor(() => expect(state().error).toBe('cannot_play'));
  });

  it('stops an item that is removed', () => {
    const { player, audio, state } = setup();
    player.play('a', ['a', 'b']);
    player.forget('a');
    expect(state().track).toBeNull();
    expect(audio.src).toBe('');
    audio.dispatchEvent(new Event('ended'));
    expect(state().track).toBeNull();
  });

  it('keeps the place over two quick changes of format', () => {
    const { player, audio, state } = setup();
    player.play('a', ['a']);
    audio.loaded(100);
    audio.currentTime = 42;
    audio.dispatchEvent(new Event('timeupdate'));
    player.setFormat('original');
    // The new file has said nothing yet, and the element is at the start.
    audio.currentTime = 0;
    audio.readyState = 0;
    player.setFormat('mp3');
    expect(state().time).toBe(42);
    audio.loaded(100);
    expect(audio.currentTime).toBe(42);
  });

  it('passes over an item that has been removed', () => {
    const { player, audio, state } = setup();
    player.play('a', ['a', 'b', 'c']);
    player.forget('b');
    audio.dispatchEvent(new Event('ended'));
    expect(state().track?.id).toBe('c');
    player.skip(-1);
    expect(state().track?.id).toBe('a');
  });
});

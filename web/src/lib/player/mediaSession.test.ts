import { describe, expect, it, vi } from 'vitest';
import { get } from 'svelte/store';
import { FakeAudio } from './fakeAudio';
import { connectMediaSession } from './mediaSession';
import { createPlayer, type Track } from './store';

/** As much of `navigator.mediaSession` as is used. */
class FakeSession {
  metadata: MediaMetadataInit | null = null;
  playbackState: MediaSessionPlaybackState = 'none';
  position: MediaPositionState | undefined;
  handlers = new Map<string, MediaSessionActionHandler>();
  setActionHandler(action: MediaSessionAction, handler: MediaSessionActionHandler | null) {
    if (handler) this.handlers.set(action, handler);
  }
  setPositionState(state?: MediaPositionState) {
    this.position = state;
  }
  press(action: MediaSessionAction, details: Partial<MediaSessionActionDetails> = {}) {
    this.handlers.get(action)!({ action, ...details });
  }
}

class Metadata {
  constructor(init: MediaMetadataInit) {
    Object.assign(this, init);
  }
}

const track = (id: string, changes: Partial<Track> = {}): Track => ({
  id,
  title: `Title ${id}`,
  artist: `Artist ${id}`,
  color: '#000000',
  status: 'ready',
  duration: 100,
  peaks: [1],
  ...changes
});

function setup() {
  const audio = new FakeAudio();
  const player = createPlayer({
    audio: () => audio as unknown as HTMLAudioElement,
    save: vi.fn(async () => {}),
    probe: vi.fn(async () => null)
  });
  const session = new FakeSession();
  connectMediaSession(
    player,
    session as unknown as MediaSession,
    Metadata as unknown as typeof MediaMetadata
  );
  player.remember([track('a'), track('b')]);
  return { player, audio, session, state: () => get(player) };
}

describe('the lock screen', () => {
  it('is empty while nothing is on', () => {
    const { session } = setup();
    expect(session.metadata).toBeNull();
    expect(session.playbackState).toBe('none');
    expect(session.position).toBeUndefined();
  });

  it('names the track, and follows the queue', () => {
    const { player, audio, session } = setup();
    player.play('a', ['a', 'b']);
    expect(session.metadata).toMatchObject({ title: 'Title a', artist: 'Artist a' });
    expect(session.metadata!.artwork!.length).toBeGreaterThan(0);
    expect(session.playbackState).toBe('playing');
    audio.dispatchEvent(new Event('ended'));
    expect(session.metadata).toMatchObject({ title: 'Title b' });
  });

  it('keeps the metadata object until what it says changes', () => {
    const { player, audio, session } = setup();
    player.play('a', ['a']);
    const shown = session.metadata;
    audio.loaded(100);
    player.setFormat('original');
    expect(session.metadata).toBe(shown);
    player.remember([track('a', { title: 'Renamed' })]);
    expect(session.metadata).toMatchObject({ title: 'Renamed' });
  });

  it('says where the track is, also over a change of format', () => {
    const { player, audio, session } = setup();
    player.play('a', ['a']);
    audio.loaded(100);
    audio.currentTime = 42;
    audio.dispatchEvent(new Event('timeupdate'));
    expect(session.position).toEqual({ duration: 100, position: 42, playbackRate: 1 });
    player.setFormat('original');
    expect(session.position).toEqual({ duration: 100, position: 42, playbackRate: 1 });
    // A length a little short of where the element is must not be refused.
    audio.loaded(100);
    audio.currentTime = 100.2;
    audio.dispatchEvent(new Event('timeupdate'));
    expect(session.position).toMatchObject({ position: 100 });
  });

  it('plays, pauses, goes back and forth and seeks', () => {
    const { player, audio, session, state } = setup();
    player.play('a', ['a', 'b']);
    audio.loaded(100);
    session.press('pause');
    session.press('pause');
    expect(state().playing).toBe(false);
    expect(session.playbackState).toBe('paused');
    session.press('play');
    session.press('play');
    expect(state().playing).toBe(true);
    session.press('seekto', { seekTime: 30 });
    expect(audio.currentTime).toBe(30);
    session.press('nexttrack');
    expect(state().track?.id).toBe('b');
    session.press('previoustrack');
    expect(state().track?.id).toBe('a');
  });

  it('is cleared when the player stops, as at sign-out', () => {
    const { player, audio, session, state } = setup();
    player.play('a', ['a', 'b']);
    player.stop();
    expect(audio.src).toBe('');
    expect(audio.paused).toBe(true);
    expect(session.metadata).toBeNull();
    expect(session.playbackState).toBe('none');
    expect(session.position).toBeUndefined();
    // Nothing of the user's is left to play.
    session.press('play');
    player.play('a', ['a']);
    expect(state().track).toBeNull();
  });
});

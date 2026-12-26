// The lock screen, and whatever else the device shows of what is playing, with
// its buttons.
import type { createPlayer, PlayerState } from './store';

type Player = Pick<
  ReturnType<typeof createPlayer>,
  'subscribe' | 'resume' | 'pause' | 'skip' | 'seek'
>;

const ARTWORK: MediaImage[] = [
  { src: '/icon-192.png', sizes: '192x192', type: 'image/png' },
  { src: '/icon-512.png', sizes: '512x512', type: 'image/png' }
];

/** Keeps `session` in step with the player, for as long as the page is open. */
export function connectMediaSession(
  player: Player,
  session: MediaSession,
  Metadata: typeof MediaMetadata
) {
  let state: PlayerState;
  let shown = '';

  player.subscribe((next) => {
    state = next;
    const { track, playing, time, duration } = next;
    // Only replaced when what it says changes: devices redraw on each.
    const says = track ? JSON.stringify([track.id, track.title, track.artist]) : '';
    if (says !== shown) {
      shown = says;
      session.metadata = track
        ? new Metadata({ title: track.title, artist: track.artist, artwork: ARTWORK })
        : null;
    }
    session.playbackState = !track ? 'none' : playing ? 'playing' : 'paused';
    // Without a length there is no position to tell. One past the end is refused.
    session.setPositionState(
      track && duration > 0
        ? { duration, position: Math.max(0, Math.min(time, duration)), playbackRate: 1 }
        : undefined
    );
  });

  // No `seekbackward` or `seekforward`: iOS would show them in place of the
  // previous and next buttons.
  const actions: [MediaSessionAction, MediaSessionActionHandler][] = [
    ['play', () => player.resume()],
    ['pause', () => player.pause()],
    ['previoustrack', () => player.skip(-1)],
    ['nexttrack', () => player.skip(1)],
    [
      'seekto',
      ({ seekTime }) => {
        if (state.track && state.duration > 0 && seekTime !== undefined) {
          // The queue stays as it is for the track that is on.
          player.seek(state.track.id, seekTime / state.duration, []);
        }
      }
    ]
  ];
  for (const [action, handler] of actions) {
    try {
      session.setActionHandler(action, handler);
    } catch {
      // A browser may not know every action.
    }
  }
}

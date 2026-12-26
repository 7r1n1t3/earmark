<!-- Plays or pauses one file, in its group's colour. -->
<script lang="ts">
  import { m } from '$lib/paraglide/messages.js';
  import { player } from './store';

  interface Props {
    id: string;
    title: string;
    color: string;
    /** What plays after it. Left out, the button keeps the queue there is. */
    queue?: () => string[];
  }

  let { id, title, color, queue }: Props = $props();

  const playing = $derived($player.track?.id === id && $player.playing);
</script>

<button
  class="play"
  type="button"
  style:--c={color}
  aria-label={playing ? m.pause({ title }) : m.play({ title })}
  onclick={() => (queue ? player.play(id, queue()) : player.toggle())}
>
  <svg viewBox="0 0 24 24" aria-hidden="true">
    <path d={playing ? 'M7 5h4v14H7zm6 0h4v14h-4z' : 'M8 5v14l11-7z'} />
  </svg>
</button>

<style>
  button {
    width: 48px;
    height: 48px;
    border-radius: 50%;
    flex: none;
    padding: 0;
    display: grid;
    place-items: center;
    background: var(--c);
    border: 0;
    color: #fff;
  }

  svg {
    width: 18px;
    height: 18px;
    fill: currentColor;
    filter: drop-shadow(0 0 2px #0006);
  }
</style>

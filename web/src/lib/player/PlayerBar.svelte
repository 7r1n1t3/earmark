<!-- What is playing, at the foot of every page. -->
<script lang="ts">
  import ErrorText from '$lib/components/ErrorText.svelte';
  import { duration } from '$lib/library/text';
  import { m } from '$lib/paraglide/messages.js';
  import PlayButton from './PlayButton.svelte';
  import { player, type Format } from './store';
  import Waveform from './Waveform.svelte';

  const track = $derived($player.track);
</script>

{#if track}
  <footer aria-label={m.player()}>
    <button class="ghost previous" type="button" aria-label={m.previous()} onclick={() => player.skip(-1)}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 5h2v14H6zm13 0v14l-10-7z" /></svg>
    </button>
    <PlayButton id={track.id} title={track.title} color={track.color} />
    <button class="ghost following" type="button" aria-label={m.next()} onclick={() => player.skip(1)}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M16 5h2v14h-2zM5 5l10 7-10 7z" /></svg>
    </button>
    <div class="now">
      <p class="title">{track.title}</p>
      <p class="sub">{track.artist}</p>
      {#if $player.error === 'cannot_play'}
        <p class="error" role="alert">{m.cannot_play()}</p>
      {:else}
        <ErrorText code={$player.error} />
      {/if}
    </div>
    <div class="wave">
      <Waveform
        peaks={track.peaks}
        duration={$player.duration}
        time={$player.time}
        color={track.color}
        label={m.seek({ title: track.title })}
        onseek={(fraction) => player.seek(track.id, fraction, [track.id])}
      />
    </div>
    <span class="time">{duration($player.time)} / {duration($player.duration)}</span>
    <select
      aria-label={m.playback_format()}
      value={$player.format}
      onchange={(event) => player.setFormat(event.currentTarget.value as Format)}
    >
      <option value="mp3">{m.format_mp3()}</option>
      <option value="original">{m.format_original()}</option>
    </select>
  </footer>
{/if}

<style>
  footer {
    grid-column: 1 / -1;
    border-top: 1px solid var(--line);
    background: var(--card);
    padding: 10px 18px;
    display: flex;
    gap: 14px;
    align-items: center;
  }

  svg {
    width: 18px;
    height: 18px;
    fill: currentColor;
    vertical-align: middle;
  }

  .now {
    width: 220px;
    min-width: 0;
  }

  .now p {
    margin: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .title {
    font-weight: 600;
  }

  .sub {
    color: var(--mute);
    font-size: 12.5px;
  }

  .wave {
    flex: 1;
    min-width: 0;
  }

  .wave :global(canvas) {
    height: 44px;
    margin: 0;
  }

  .time {
    font-variant-numeric: tabular-nums;
    color: var(--mute);
    font-size: 12px;
    white-space: nowrap;
  }

  /* Two rows on a phone: what is on, then the controls and the waveform. */
  @media (max-width: 720px) {
    footer {
      display: grid;
      /* Fixed, or a long title would widen the columns of the buttons. */
      grid-template-columns: 44px 48px 44px minmax(0, 1fr) auto;
      grid-template-areas:
        'now now now time format'
        'previous play next wave wave';
      gap: 6px;
      padding: 8px 10px;
    }

    .previous {
      grid-area: previous;
    }

    footer > :global(.play) {
      grid-area: play;
    }

    .following {
      grid-area: next;
    }

    .now {
      grid-area: now;
      width: auto;
    }

    .wave {
      grid-area: wave;
    }

    .time {
      grid-area: time;
      justify-self: end;
    }

    select {
      grid-area: format;
    }
  }
</style>

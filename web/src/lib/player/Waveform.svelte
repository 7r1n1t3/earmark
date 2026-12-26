<!-- The waveform of a file, which also seeks. After the prototype. -->
<script lang="ts">
  import { onMount } from 'svelte';

  interface Props {
    /** 0 to 1. */
    peaks: number[] | null;
    /** Seconds. */
    duration: number;
    time: number;
    color: string;
    label: string;
    /** A fraction of the length. */
    onseek: (fraction: number) => void;
  }

  let { peaks, duration, time, color, label, onseek }: Props = $props();

  let canvas = $state<HTMLCanvasElement>();
  // Bumped when the size or the colour scheme changes.
  let redraw = $state(0);

  const done = $derived(duration ? Math.min(1, time / duration) : 0);

  onMount(() => {
    const again = () => redraw++;
    const size = new ResizeObserver(again);
    size.observe(canvas!);
    const scheme = matchMedia('(prefers-color-scheme: dark)');
    scheme.addEventListener('change', again);
    return () => {
      size.disconnect();
      scheme.removeEventListener('change', again);
    };
  });

  $effect(() => {
    void redraw;
    const c = canvas;
    if (!c?.clientWidth) return;
    const width = c.clientWidth;
    const height = c.clientHeight;
    const ratio = devicePixelRatio || 1;
    if (c.width !== Math.round(width * ratio)) c.width = Math.round(width * ratio);
    if (c.height !== Math.round(height * ratio)) c.height = Math.round(height * ratio);
    const g = c.getContext('2d')!;
    g.setTransform(ratio, 0, 0, ratio, 0, 0);
    g.clearRect(0, 0, width, height);
    const rest = getComputedStyle(c).getPropertyValue('--wave');
    const bars = Math.floor(width / 3);
    for (let i = 0; i < bars; i++) {
      let loud = 0;
      if (peaks) {
        const from = Math.floor((i / bars) * peaks.length);
        const to = Math.max(from + 1, Math.floor(((i + 1) / bars) * peaks.length));
        for (let j = from; j < to; j++) loud = Math.max(loud, peaks[j]);
      }
      const bar = Math.max(2, loud * height);
      g.fillStyle = i / bars < done ? color : rest;
      g.fillRect(i * 3, (height - bar) / 2, 2, bar);
    }
  });

  function click(event: MouseEvent) {
    const box = canvas!.getBoundingClientRect();
    onseek((event.clientX - box.left) / box.width);
  }

  function key(event: KeyboardEvent) {
    const step = { ArrowRight: 5, ArrowLeft: -5 }[event.key];
    if (!step) return;
    event.preventDefault();
    onseek((time + step) / (duration || 1));
  }
</script>

<canvas
  bind:this={canvas}
  tabindex="0"
  role="slider"
  aria-label={label}
  aria-valuemin="0"
  aria-valuemax="100"
  aria-valuenow={Math.round(done * 100)}
  onclick={click}
  onkeydown={key}
></canvas>

<style>
  canvas {
    display: block;
    width: 100%;
    height: 48px;
    cursor: pointer;
    -webkit-tap-highlight-color: transparent;
    margin-top: 8px;
  }
</style>

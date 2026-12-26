<!-- Drawn here, so that the secret goes nowhere. -->
<script lang="ts">
  import qrcode from 'qrcode-generator';
  import { m } from '$lib/paraglide/messages.js';

  let { text }: { text: string } = $props();

  /** Light modules a scanner needs around the code. */
  const QUIET = 4;

  const drawing = $derived.by(() => {
    // Version 0 picks the smallest that holds the text.
    const qr = qrcode(0, 'M');
    qr.addData(text);
    qr.make();
    const count = qr.getModuleCount();
    let path = '';
    for (let row = 0; row < count; row++) {
      for (let column = 0; column < count; column++) {
        if (qr.isDark(row, column)) path += `M${column + QUIET} ${row + QUIET}h1v1h-1z`;
      }
    }
    return { size: count + 2 * QUIET, path };
  });
</script>

<!-- Black on white in every theme: scanners expect it. -->
<svg role="img" aria-label={m.qr_code()} viewBox="0 0 {drawing.size} {drawing.size}">
  <rect width={drawing.size} height={drawing.size} fill="#fff" />
  <path d={drawing.path} fill="#000" shape-rendering="crispEdges" />
</svg>

<style>
  svg {
    width: 200px;
    height: 200px;
    align-self: center;
    border-radius: 8px;
  }
</style>

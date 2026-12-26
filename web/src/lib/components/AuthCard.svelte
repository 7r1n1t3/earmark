<!-- The pages for those not signed in: one card in the middle. -->
<script lang="ts">
  import type { Snippet } from 'svelte';
  import { m } from '$lib/paraglide/messages.js';

  let { title, children }: { title: string; children: Snippet } = $props();
</script>

<main>
  <p class="brand">{m.app_name()}</p>
  <div class="card stack">
    <h1>{title}</h1>
    {@render children()}
  </div>
</main>

<style>
  main {
    min-height: 100dvh;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    padding: 24px 14px;
    gap: 14px;
  }

  .brand {
    font-size: 17px;
    font-weight: 600;
    letter-spacing: -0.025em;
    margin: 0;
  }

  .card {
    width: min(400px, 100%);
    background: var(--card);
    border: 1px solid var(--line);
    border-radius: 16px;
    padding: 22px;
  }

  h1 {
    font-size: 19px;
    margin: 0;
  }
</style>

<script lang="ts">
  import '@fontsource-variable/inter';
  import { m } from '$lib/paraglide/messages.js';
  import { getLocale } from '$lib/i18n';

  let { children } = $props();

  // `setLocale` reloads the page, so once per load is enough.
  document.documentElement.lang = getLocale();
</script>

<svelte:head>
  <title>{m.app_name()}</title>
</svelte:head>

{@render children()}

<style>
  :global(body) {
    font-family: 'Inter Variable', sans-serif;
  }

  /* Form controls do not inherit the font by default. */
  :global(button, input, select, textarea) {
    font-family: inherit;
  }
</style>

<script lang="ts">
  import '@fontsource-variable/inter';
  import '$lib/app.css';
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

<script lang="ts">
  import '@fontsource-variable/inter';

  let { children } = $props();
</script>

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

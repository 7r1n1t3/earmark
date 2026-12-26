<script lang="ts">
  import { errorText } from '$lib/api/errors';

  /** An error code, or nothing. */
  let { code }: { code: string | null } = $props();
</script>

{#if code}
  <p class="error" role="alert">{errorText(code)}</p>
{/if}

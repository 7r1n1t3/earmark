<script lang="ts">
  import { page } from '$app/state';
  import GroupView from '$lib/components/library/GroupView.svelte';
</script>

<!-- Made anew for each group. -->
{#key page.params.id}
  <GroupView id={page.params.id!} />
{/key}

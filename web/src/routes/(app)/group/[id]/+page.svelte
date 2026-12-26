<script lang="ts">
  import { page } from '$app/state';
  import { api, errorCode } from '$lib/api/client';
  import type { Group } from '$lib/types/Group';
  import ErrorText from '$lib/components/ErrorText.svelte';

  async function load(id: string): Promise<Group | undefined> {
    const groups = await api<Group[]>('GET', '/groups');
    return groups.find((group) => group.id === id);
  }
</script>

{#await load(page.params.id!) then group}
  {#if group}
    <h1>{group.name}</h1>
    <p class="mute">{group.note}</p>
  {:else}
    <ErrorText code="not_found" />
  {/if}
{:catch thrown}
  <ErrorText code={errorCode(thrown)} />
{/await}

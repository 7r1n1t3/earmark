<!-- The library: the groups at the top, those shared with the user among them. -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import ErrorText from '$lib/components/ErrorText.svelte';
  import GroupForm from '$lib/components/library/GroupForm.svelte';
  import { library, loadGroups } from '$lib/library/groups.svelte';
  import { colorOf, flatten } from '$lib/library/tree';
  import { m } from '$lib/paraglide/messages.js';

  let adding = $state(false);

  onMount(loadGroups);

  const top = $derived(flatten(library.groups ?? []).filter((row) => row.depth === 0));
</script>

<h1>{m.library()}</h1>

<ErrorText code={library.error} />

{#if library.groups}
  {#if top.length === 0}
    <div class="empty">
      <p>{m.library_start()}</p>
      <button class="primary" type="button" onclick={() => (adding = true)}>{m.new_group()}</button>
    </div>
  {:else}
    <ul>
      {#each top as { group } (group.id)}
        <li style:--c={colorOf(group)}>
          <a href="/group/{group.id}">
            <strong>{group.name}</strong>
            <span class="mute">{group.note}</span>
          </a>
        </li>
      {/each}
    </ul>
    <button type="button" onclick={() => (adding = true)}>{m.new_group()}</button>
  {/if}
{/if}

{#if adding}
  <GroupForm onsaved={(made) => goto(`/group/${made.id}`)} onclose={() => (adding = false)} />
{/if}

<style>
  .empty {
    border: 1.5px dashed var(--line);
    border-radius: 14px;
    padding: 44px 20px;
    text-align: center;
    color: var(--mute);
  }

  ul {
    list-style: none;
    margin: 0 0 12px;
    padding: 0;
  }

  li {
    background: var(--card);
    border: 1px solid var(--line);
    border-left: 4px solid var(--c);
    border-radius: 12px;
    margin-bottom: 8px;
    overflow-wrap: anywhere;
  }

  a {
    display: flex;
    flex-direction: column;
    padding: 12px 14px;
    text-decoration: none;
  }

  a span {
    white-space: pre-wrap;
  }
</style>

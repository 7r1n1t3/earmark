<!-- What was removed and may be brought back; owners may also empty it. -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { api, errorCode } from '$lib/api/client';
  import ConfirmDialog from '$lib/components/ConfirmDialog.svelte';
  import ErrorText from '$lib/components/ErrorText.svelte';
  import { library, loadGroups } from '$lib/library/groups.svelte';
  import { date, subtitle } from '$lib/library/text';
  import { colorOf } from '$lib/library/tree';
  import { m } from '$lib/paraglide/messages.js';
  import type { Trash } from '$lib/types/Trash';

  let trash = $state<Trash | null>(null);
  let error = $state<string | null>(null);
  let emptying = $state(false);
  let busy = $state(false);

  const groups = $derived(library.groups ?? []);
  const nothing = $derived(trash && trash.groups.length + trash.items.length === 0);
  // Trashed groups are listed to their owner only, and so are the items of a
  // group that is out of sight.
  const owns = $derived(
    !!trash &&
      !!library.groups &&
      (trash.groups.length > 0 ||
        trash.items.some((item) => {
          const group = groups.find((g) => g.id === item.group_id);
          return !group || group.role === 'owner';
        }))
  );

  async function load() {
    trash = await api<Trash>('GET', '/trash');
  }

  onMount(async () => {
    try {
      await load();
    } catch (thrown) {
      error = errorCode(thrown);
    }
  });

  async function restore(path: string) {
    busy = true;
    error = null;
    try {
      await api('POST', `${path}/restore`);
      await loadGroups();
      await load();
    } catch (thrown) {
      error = errorCode(thrown);
    }
    busy = false;
  }

  async function empty() {
    await api('DELETE', '/trash');
    await load();
  }
</script>

<header>
  <h1>{m.trash()}</h1>
  {#if owns}
    <button type="button" onclick={() => (emptying = true)}>{m.empty_trash()}</button>
  {/if}
</header>
<p class="mute">{m.trash_hint()}</p>
<ErrorText code={error} />

{#if nothing}
  <p class="empty">{m.trash_empty()}</p>
{/if}

{#each trash?.groups ?? [] as group (group.id)}
  <article style:--c={group.color ?? colorOf(groups.find((g) => g.id === group.parent_id))} aria-label={group.name}>
    <div>
      <p class="title">{group.name}</p>
      <p class="mute">{m.removed_on({ date: date(group.deleted_at) })}</p>
    </div>
    <button type="button" disabled={busy} onclick={() => restore(`/groups/${group.id}`)}>
      {m.restore()}
    </button>
  </article>
{/each}
{#each trash?.items ?? [] as item (item.id)}
  {const group = $derived(groups.find((g) => g.id === item.group_id))}
  <article style:--c={colorOf(group)} aria-label={item.title}>
    <div>
      <p class="title">{item.title}</p>
      <p class="mute">{[subtitle(item), group?.name].filter(Boolean).join(' · ')}</p>
      {#if item.deleted_at}
        <p class="mute">{m.removed_on({ date: date(item.deleted_at) })}</p>
      {/if}
    </div>
    <button type="button" disabled={busy} onclick={() => restore(`/items/${item.id}`)}>
      {m.restore()}
    </button>
  </article>
{/each}

{#if emptying}
  <ConfirmDialog
    title={m.empty_trash_title()}
    text={m.empty_trash_text()}
    action={m.empty_trash()}
    onconfirm={empty}
    onclose={() => (emptying = false)}
  />
{/if}

<style>
  header {
    display: flex;
    gap: 8px;
    align-items: center;
    margin-bottom: 18px;
  }

  h1 {
    flex: 1;
    margin: 0;
  }

  header + p {
    margin-bottom: 14px;
  }

  article {
    display: flex;
    gap: 12px;
    align-items: center;
    background: var(--card);
    border: 1px solid var(--line);
    border-left: 4px solid var(--c);
    border-radius: 12px;
    padding: 12px 14px;
    margin-bottom: 8px;
  }

  article div {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  article p {
    margin: 0;
  }

  .title {
    font-weight: 600;
  }

  .empty {
    border: 1.5px dashed var(--line);
    border-radius: 14px;
    padding: 44px 20px;
    text-align: center;
    color: var(--mute);
  }
</style>

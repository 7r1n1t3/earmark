<!-- A group and its subgroups, with their items. -->
<script lang="ts">
  import { onDestroy, onMount, untrack } from 'svelte';
  import { goto } from '$app/navigation';
  import { api, errorCode } from '$lib/api/client';
  import { library, loadGroups } from '$lib/library/groups.svelte';
  import { branch, colorOf, path } from '$lib/library/tree';
  import { uploads } from '$lib/library/uploads.svelte';
  import { player } from '$lib/player/store';
  import { m } from '$lib/paraglide/messages.js';
  import type { Item } from '$lib/types/Item';
  import ConfirmDialog from '../ConfirmDialog.svelte';
  import ErrorText from '../ErrorText.svelte';
  import AddDialog from './AddDialog.svelte';
  import GroupForm from './GroupForm.svelte';
  import ItemCard from './ItemCard.svelte';
  import MembersDialog from './MembersDialog.svelte';
  import ShareDialog from './ShareDialog.svelte';

  /** How often a page with a file being prepared looks again. */
  const POLL = 2000;

  let { id }: { id: string } = $props();

  const groups = $derived(library.groups ?? []);
  const group = $derived(groups.find((g) => g.id === id));
  const trail = $derived(path(groups, id));
  const sections = $derived(branch(groups, id));
  const ids = $derived(sections.map((g) => g.id).join());

  // By group.
  let items = $state<Record<string, Item[]> | null>(null);
  let error = $state<string | null>(null);
  let dialog = $state<'add' | 'edit' | 'subgroup' | 'delete' | 'share' | 'members' | null>(null);

  const total = $derived(sections.reduce((sum, g) => sum + (items?.[g.id]?.length ?? 0), 0));

  let timer: ReturnType<typeof setTimeout> | undefined;
  let latest = 0;
  let gone = false;

  async function load() {
    // Nothing to ask until the groups are there.
    if (sections.length === 0) return;
    const turn = ++latest;
    clearTimeout(timer);
    let preparing = Object.values(items ?? {})
      .flat()
      .some((item) => item.file?.status === 'preparing');
    try {
      const lists = await Promise.all(
        sections.map(async (g) => {
          return [g, await api<Item[]>('GET', `/groups/${g.id}/items`)] as const;
        })
      );
      // Only the answer to the newest question counts.
      if (turn !== latest || gone) return;
      items = Object.fromEntries(lists.map(([g, list]) => [g.id, list]));
      error = null;
      player.remember(
        lists.flatMap(([g, list]) =>
          list.flatMap((item) =>
            item.file
              ? [{ ...item.file, id: item.id, title: item.title, artist: item.artist, color: colorOf(g) }]
              : []
          )
        )
      );
      preparing = lists.some(([, list]) => list.some((item) => item.file?.status === 'preparing'));
    } catch (thrown) {
      if (turn !== latest || gone) return;
      const code = errorCode(thrown);
      if (code === 'not_found') {
        // A group has gone since the list was read: read it again.
        const asked = ids;
        await loadGroups();
        // With other groups to show, the effect below loads them.
        if (gone || !group || ids !== asked) return;
        if (turn !== latest) return;
      }
      error = code;
    }
    if (preparing) timer = setTimeout(load, POLL);
  }

  onMount(loadGroups);

  // On arrival, when the subgroups change, and when an upload is stored.
  $effect(() => {
    void ids;
    void uploads.stored;
    untrack(load);
  });

  onDestroy(() => {
    gone = true;
    clearTimeout(timer);
  });

  function queue(): string[] {
    return sections.flatMap((g) =>
      (items?.[g.id] ?? []).filter((item) => item.kind === 'file').map((item) => item.id)
    );
  }

  async function removeGroup() {
    const parent = group!.parent_id;
    await api('DELETE', `/groups/${id}`);
    for (const item of Object.values(items ?? {}).flat()) player.forget(item.id);
    await goto(parent ? `/group/${parent}` : '/');
    await loadGroups();
  }
</script>

{#if group}
  <p class="crumbs">
    {#each trail.slice(0, -1) as above (above.id)}
      <a href="/group/{above.id}">{above.name}</a> ›
    {/each}
  </p>
  <header>
    <h1 style:--c={colorOf(group)}>
      <span class="dot" aria-hidden="true"></span>{group.name}
    </h1>
    {#if group.role === 'owner'}
      <button class="ghost" type="button" onclick={() => (dialog = 'edit')}>{m.edit_group()}</button>
      <button class="ghost" type="button" onclick={() => (dialog = 'delete')}>
        {m.delete_group()}
      </button>
      <button class="ghost" type="button" onclick={() => (dialog = 'share')}>{m.share()}</button>
      <button class="ghost" type="button" onclick={() => (dialog = 'members')}>{m.members()}</button>
      <button type="button" onclick={() => (dialog = 'subgroup')}>{m.new_subgroup()}</button>
    {/if}
    {#if group.role !== 'reader'}
      <button class="primary" type="button" onclick={() => (dialog = 'add')}>{m.add()}</button>
    {/if}
  </header>
  {#if group.note}
    <p class="note">{group.note}</p>
  {/if}

  <ErrorText code={error} />

  {#if items}
    {#each sections as section (section.id)}
      {#if section.id !== id}
        <h2 style:--c={colorOf(section)}>
          <span class="dot" aria-hidden="true"></span>
          <a href="/group/{section.id}">
            {path(groups, section.id)
              .slice(trail.length)
              .map((g) => g.name)
              .join(' › ')}
          </a>
        </h2>
      {/if}
      {#each items[section.id] ?? [] as item (item.id)}
        <ItemCard {item} role={section.role} color={colorOf(section)} {queue} onchanged={load} />
      {/each}
    {/each}
    {#if total === 0}
      <p class="empty">{m.group_empty()}</p>
    {/if}
  {/if}

  {#if dialog === 'add'}
    <AddDialog {group} onadded={load} onclose={() => (dialog = null)} />
  {:else if dialog === 'edit'}
    <GroupForm {group} onsaved={() => {}} onclose={() => (dialog = null)} />
  {:else if dialog === 'subgroup'}
    <GroupForm
      parent={group.id}
      onsaved={(made) => goto(`/group/${made.id}`)}
      onclose={() => (dialog = null)}
    />
  {:else if dialog === 'delete'}
    <ConfirmDialog
      title={m.delete_group_title({ name: group.name })}
      text={m.delete_group_text()}
      action={m.delete()}
      onconfirm={removeGroup}
      onclose={() => (dialog = null)}
    />
  {:else if dialog === 'share'}
    <ShareDialog group={group.id} onclose={() => (dialog = null)} />
  {:else if dialog === 'members'}
    <MembersDialog group={group.id} onclose={() => (dialog = null)} />
  {/if}
{:else if library.groups}
  <ErrorText code="not_found" />
{/if}

<style>
  .crumbs {
    color: var(--mute);
    font-size: 12px;
    min-height: 18px;
    margin: 0;
  }

  .crumbs a {
    text-decoration: none;
  }

  header {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
    margin-bottom: 6px;
  }

  h1 {
    flex: 1;
    min-width: 200px;
    margin: 0;
    display: flex;
    align-items: center;
    gap: 12px;
    overflow-wrap: anywhere;
  }

  .dot {
    width: 10px;
    height: 10px;
    border-radius: 50%;
    background: var(--c);
    flex: none;
  }

  h1 .dot {
    width: 16px;
    height: 16px;
  }

  h2 {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  h2 a {
    text-decoration: none;
  }

  .note {
    color: var(--mute);
    margin: 0 0 18px;
    max-width: 65ch;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }

  .empty {
    border: 1.5px dashed var(--line);
    border-radius: 14px;
    padding: 44px 20px;
    text-align: center;
    color: var(--mute);
  }

  @media (max-width: 720px), (pointer: coarse) {
    .crumbs a,
    h2 a {
      display: inline-flex;
      align-items: center;
      min-height: 44px;
      min-width: 44px;
      overflow-wrap: anywhere;
    }

    h2 a {
      min-width: 0;
    }

    h1 {
      min-width: 0;
      flex-basis: 100%;
      font-size: 22px;
    }
  }
</style>

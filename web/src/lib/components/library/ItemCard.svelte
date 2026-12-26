<!-- One item: a file to play, or an entry with links out. -->
<script lang="ts">
  import { api, errorCode } from '$lib/api/client';
  import { library } from '$lib/library/groups.svelte';
  import { linkRow, safeUrl } from '$lib/library/links';
  import { subtitle, typeName } from '$lib/library/text';
  import { flatten } from '$lib/library/tree';
  import PlayButton from '$lib/player/PlayButton.svelte';
  import { player } from '$lib/player/store';
  import Waveform from '$lib/player/Waveform.svelte';
  import { session } from '$lib/session.svelte';
  import { m } from '$lib/paraglide/messages.js';
  import type { Item } from '$lib/types/Item';
  import type { Role } from '$lib/types/Role';
  import ConfirmDialog from '../ConfirmDialog.svelte';
  import Dialog from '../Dialog.svelte';
  import ErrorText from '../ErrorText.svelte';
  import Comments from './Comments.svelte';
  import EntryForm from './EntryForm.svelte';

  interface Props {
    item: Item;
    /** The user's role on the item's group. */
    role: Role;
    color: string;
    /** The files of the page, in order. */
    queue: () => string[];
    /** Something about the item changed. */
    onchanged: () => unknown;
  }

  let { item, role, color, queue, onchanged }: Props = $props();

  const edits = $derived(role !== 'reader');
  const removes = $derived(role === 'owner' || (edits && item.added_by === session.me!.id));
  const targets = $derived(
    flatten(library.groups ?? []).filter((row) => row.group.role !== 'reader')
  );
  const links = $derived(item.kind === 'entry' ? linkRow(item) : null);
  const cover = $derived(item.cover_url ? safeUrl(item.cover_url) : null);
  const on = $derived($player.track?.id === item.id);

  let dialog = $state<'edit' | 'remove' | null>(null);
  let error = $state<string | null>(null);
  let refreshing = $state(false);
  let broken = $state(false);

  async function run(action: () => Promise<unknown>) {
    error = null;
    try {
      await action();
      await onchanged();
    } catch (thrown) {
      error = errorCode(thrown);
    }
  }

  async function move(select: HTMLSelectElement) {
    const to = select.value;
    await run(() => api('PATCH', `/items/${item.id}`, { group_id: to }));
    if (error) select.value = item.group_id;
  }

  async function refresh() {
    refreshing = true;
    await run(() => api('POST', `/items/${item.id}/refresh-links`));
    refreshing = false;
  }

  async function remove() {
    await api('DELETE', `/items/${item.id}`);
    player.forget(item.id);
    await onchanged();
  }
</script>

<article style:--c={color} aria-label={item.title}>
  <div class="row">
    {#if item.kind === 'file'}
      <PlayButton id={item.id} title={item.title} {color} {queue} />
    {:else}
      <div class="art">
        {#if cover && !broken}
          <img src={cover} alt="" loading="lazy" referrerpolicy="no-referrer" onerror={() => (broken = true)} />
        {:else}
          {typeName(item)}
        {/if}
      </div>
    {/if}
    <div class="meta">
      <p class="title">{item.title}</p>
      <p class="sub">{subtitle(item)}</p>
    </div>
  </div>

  {#if item.kind === 'file'}
    {#if item.file?.status === 'preparing'}
      <p class="mute state" role="status">{m.preparing()}</p>
    {:else if item.file?.status === 'failed'}
      <p class="error state">{m.processing_failed()}</p>
    {:else if item.file}
      <Waveform
        peaks={item.file.peaks}
        duration={item.file.duration ?? 0}
        time={on ? $player.time : 0}
        {color}
        label={m.seek({ title: item.title })}
        onseek={(fraction) => player.seek(item.id, fraction, queue())}
      />
    {/if}
  {:else if links}
    <div class="links">
      {#each links.direct as link (link.url)}
        <a class="direct" href={safeUrl(link.url)} target="_blank" rel="noopener noreferrer"
          >{link.label}</a
        >
      {/each}
      <span class="mute">{m.search_on()}</span>
      {#each links.search as link (link.label)}
        <a href={safeUrl(link.url)} target="_blank" rel="noopener noreferrer">{link.label}</a>
      {/each}
    </div>
  {/if}

  <Comments {item} />

  {#if edits}
    <div class="controls">
      <button class="ghost" type="button" onclick={() => (dialog = 'edit')}>{m.edit()}</button>
      {#if item.mbid}
        <button class="ghost" type="button" disabled={refreshing} onclick={refresh}>
          {m.refresh_links()}
        </button>
      {/if}
      {#if removes}
        <select
          aria-label={m.move_to()}
          value={item.group_id}
          onchange={(event) => move(event.currentTarget)}
        >
          {#each targets as target (target.group.id)}
            <option value={target.group.id}>{' '.repeat(target.depth)}{target.group.name}</option>
          {/each}
        </select>
        <button class="ghost" type="button" onclick={() => (dialog = 'remove')}>{m.remove()}</button>
      {/if}
    </div>
  {/if}
  <ErrorText code={error} />
</article>

{#if dialog === 'edit'}
  <Dialog title={m.edit_details()} onclose={() => (dialog = null)}>
    <EntryForm
      group={item.group_id}
      {item}
      onsaved={async () => {
        await onchanged();
        dialog = null;
      }}
    />
    <div class="actions">
      <button type="button" onclick={() => (dialog = null)}>{m.cancel()}</button>
    </div>
  </Dialog>
{:else if dialog === 'remove'}
  <ConfirmDialog
    title={m.remove_item_title({ title: item.title })}
    text={m.remove_item_text()}
    action={m.remove()}
    onconfirm={remove}
    onclose={() => (dialog = null)}
  />
{/if}

<style>
  article {
    background: var(--card);
    border: 1px solid var(--line);
    border-left: 4px solid var(--c);
    border-radius: 12px;
    padding: 12px 14px;
    margin-bottom: 8px;
  }

  .row {
    display: flex;
    gap: 12px;
    align-items: center;
  }

  .art {
    width: 48px;
    height: 48px;
    border-radius: 8px;
    flex: none;
    background: color-mix(in srgb, var(--c) 22%, transparent);
    display: grid;
    place-items: center;
    font-size: 11px;
    font-weight: 600;
    overflow: hidden;
  }

  .art img {
    width: 100%;
    height: 100%;
    object-fit: cover;
  }

  .meta {
    flex: 1;
    min-width: 0;
  }

  .title,
  .sub,
  .state {
    margin: 0;
  }

  .title {
    font-weight: 600;
    overflow-wrap: anywhere;
  }

  .sub {
    color: var(--mute);
    font-size: 12.5px;
  }

  .state {
    margin-top: 8px;
    min-height: 48px;
  }

  .links,
  .controls {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-top: 10px;
    align-items: center;
  }

  .links a {
    font-size: 12px;
    text-decoration: none;
    border: 1px solid var(--line);
    border-radius: 99px;
    padding: 3px 10px;
  }

  .links a.direct {
    background: color-mix(in srgb, var(--c) 16%, transparent);
    border-color: var(--c);
    font-weight: 550;
  }

  .links span {
    font-size: 12px;
  }

  @media (max-width: 720px), (pointer: coarse) {
    .links a {
      display: inline-flex;
      align-items: center;
      justify-content: center;
      min-height: 44px;
      min-width: 44px;
      padding: 3px 14px;
    }

    /* Takes what room the buttons leave, however long the group's name. */
    .controls select {
      flex: 1 1 110px;
      width: 0;
    }
  }
</style>

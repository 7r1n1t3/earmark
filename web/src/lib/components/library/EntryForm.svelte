<!-- The fields of an entry, typed by hand: a new one, or a change to an item. -->
<script lang="ts">
  import { untrack } from 'svelte';
  import { api, errorCode } from '$lib/api/client';
  import { parseLinks, safeUrl } from '$lib/library/links';
  import { entryTypes } from '$lib/library/text';
  import { m } from '$lib/paraglide/messages.js';
  import type { Item } from '$lib/types/Item';
  import ErrorText from '../ErrorText.svelte';

  interface Props {
    group: string;
    item?: Item;
    onsaved: () => unknown;
  }

  let { group, item, onsaved }: Props = $props();

  // The dialog is made anew each time it opens, so these start from the item.
  const before = untrack(() => $state.snapshot(item));
  const isFile = before?.kind === 'file';
  const shownLinks = (before?.links ?? [])
    .filter((link) => link.direct && safeUrl(link.url))
    .map((link) => link.url)
    .join('\n');

  let title = $state(before?.title ?? '');
  let artist = $state(before?.artist ?? '');
  let year = $state(before?.year?.toString() ?? '');
  let type = $state(before?.type ?? 'Album');
  let links = $state(shownLinks);
  let busy = $state(false);
  let error = $state<string | null>(null);

  async function save(event: SubmitEvent) {
    event.preventDefault();
    error = null;
    const parsed = parseLinks(links, before?.links ?? []);
    if (!parsed) {
      error = 'bad_url';
      return;
    }
    busy = true;
    const fields = { title, artist, year: year.trim() === '' ? null : Number(year) };
    try {
      if (!item) {
        await api('POST', `/groups/${group}/items`, { ...fields, type, links: parsed });
      } else {
        await api('PATCH', `/items/${item.id}`, {
          ...fields,
          // A file's type is what it is, and it has no links here. Links are
          // only sent if they were edited: the others would be lost.
          ...(isFile ? {} : { type }),
          ...(isFile || links === shownLinks ? {} : { links: parsed })
        });
      }
      await onsaved();
    } catch (thrown) {
      error = errorCode(thrown);
      busy = false;
    }
  }
</script>

<form onsubmit={save}>
  <label>
    {m.title()}
    <input bind:value={title} maxlength="500" required />
  </label>
  <label>
    {m.artist()}
    <input bind:value={artist} maxlength="500" />
  </label>
  <label>
    {m.year()}
    <input bind:value={year} inputmode="numeric" maxlength="4" pattern="[0-9]*" />
  </label>
  {#if !isFile}
    <label>
      {m.type()}
      <select bind:value={type}>
        {#each Object.entries(entryTypes) as [value, label] (value)}
          <option {value}>{label()}</option>
        {/each}
        {#if !Object.hasOwn(entryTypes, type)}
          <option value={type}>{type}</option>
        {/if}
      </select>
    </label>
    <label>
      {m.your_links()}
      <textarea bind:value={links} rows="3" placeholder={m.your_links_hint()}></textarea>
    </label>
  {/if}
  <ErrorText code={error} />
  <div class="actions">
    <button class="primary" disabled={busy}>{item ? m.save() : m.add_entry()}</button>
  </div>
</form>

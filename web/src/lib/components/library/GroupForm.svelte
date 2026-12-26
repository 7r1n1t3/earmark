<!-- A new group or subgroup, or a change to one. -->
<script lang="ts">
  import { untrack } from 'svelte';
  import { api, errorCode } from '$lib/api/client';
  import { library, loadGroups } from '$lib/library/groups.svelte';
  import { branch, colorOf, flatten } from '$lib/library/tree';
  import { m } from '$lib/paraglide/messages.js';
  import type { Group } from '$lib/types/Group';
  import Dialog from '../Dialog.svelte';
  import ErrorText from '../ErrorText.svelte';

  const COLOURS = [
    '#e5484d',
    '#f76b15',
    '#e2a300',
    '#30a46c',
    '#12a594',
    '#0090ff',
    '#6e56cf',
    '#d6409f',
    '#8b8d98'
  ];

  interface Props {
    /** The group to change; none for a new one. */
    group?: Group;
    /** Where a new group goes. */
    parent?: string | null;
    onclose: () => void;
    onsaved: (group: Group) => unknown;
  }

  let { group, parent = null, onclose, onsaved }: Props = $props();

  // The dialog is made anew each time it opens, so these start from the props.
  const before = untrack(() => $state.snapshot({ group, parent }));
  const groups = library.groups ?? [];

  let name = $state(before.group?.name ?? '');
  let note = $state(before.group?.note ?? '');
  let parentId = $state(before.group ? before.group.parent_id : before.parent);
  // Null takes the parent's colour.
  let color = $state<string | null>(
    before.group
      ? before.group.color
      : before.parent
        ? null
        : COLOURS[groups.length % COLOURS.length]
  );
  let busy = $state(false);
  let error = $state<string | null>(null);

  const above = $derived(groups.find((g) => g.id === parentId));
  // Not under itself, and only under the user's own.
  const inside = new Set(before.group ? branch(groups, before.group.id).map((g) => g.id) : []);
  const parents = flatten(groups).filter(
    (row) => row.group.role === 'owner' && !inside.has(row.group.id)
  );
  const title = before.group ? m.edit_group() : before.parent ? m.new_subgroup() : m.new_group();

  async function save(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    error = null;
    try {
      // A parent that is not changed is not sent: it may be out of sight.
      const moved = group && parentId !== group.parent_id;
      const saved = group
        ? await api<Group>('PATCH', `/groups/${group.id}`, {
            name,
            note,
            color,
            ...(moved ? { parent_id: parentId } : {})
          })
        : await api<Group>('POST', '/groups', { name, note, color, parent_id: parentId });
      await loadGroups();
      onclose();
      await onsaved(saved);
    } catch (thrown) {
      error = errorCode(thrown);
      busy = false;
    }
  }
</script>

<Dialog {title} {onclose}>
  <form onsubmit={save}>
    <label>
      {m.name()}
      <input bind:value={name} maxlength="100" required />
    </label>
    <label>
      {m.description()}
      <textarea bind:value={note} rows="3" maxlength="2000" placeholder={m.description_hint()}
      ></textarea>
    </label>
    {#if group}
      <label>
        {m.parent_group()}
        <select bind:value={parentId}>
          <option value={null}>{m.top_level()}</option>
          {#each parents as row (row.group.id)}
            <option value={row.group.id}>{' '.repeat(row.depth)}{row.group.name}</option>
          {/each}
        </select>
      </label>
    {/if}
    <fieldset>
      <legend>{m.colour()}</legend>
      {#if above}
        <button
          type="button"
          class="swatch"
          style:--c={colorOf(above)}
          aria-pressed={color === null}
          aria-label={m.colour_parent()}
          title={m.colour_parent()}
          onclick={() => (color = null)}>↑</button
        >
      {/if}
      {#each COLOURS as each (each)}
        <button
          type="button"
          class="swatch"
          style:--c={each}
          aria-pressed={color === each}
          aria-label={m.colour_value({ value: each })}
          onclick={() => (color = each)}
        ></button>
      {/each}
      <input
        type="color"
        aria-label={m.colour_any()}
        title={m.colour_any()}
        value={color ?? colorOf(above)}
        onchange={(event) => (color = event.currentTarget.value)}
      />
    </fieldset>
    <ErrorText code={error} />
    <div class="actions">
      <button type="button" onclick={onclose}>{m.cancel()}</button>
      <button class="primary" disabled={busy}>{m.save()}</button>
    </div>
  </form>
</Dialog>

<style>
  fieldset {
    border: 0;
    margin: 0;
    padding: 0;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }

  legend {
    font-size: 12px;
    color: var(--mute);
    margin-bottom: 6px;
  }

  .swatch {
    width: 28px;
    height: 28px;
    border-radius: 50%;
    padding: 0;
    background: var(--c);
    border: 2px solid transparent;
    color: #fff;
  }

  .swatch[aria-pressed='true'] {
    box-shadow:
      0 0 0 2px var(--card),
      0 0 0 4px var(--ink);
  }

  input[type='color'] {
    width: 40px;
    height: 28px;
    padding: 1px;
  }
</style>

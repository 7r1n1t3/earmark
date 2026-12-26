<!-- The ways of putting something into a group. -->
<script lang="ts">
  import { addFiles } from '$lib/library/uploads.svelte';
  import { m } from '$lib/paraglide/messages.js';
  import type { Group } from '$lib/types/Group';
  import Dialog from '../Dialog.svelte';
  import EntryForm from './EntryForm.svelte';
  import SearchPane from './SearchPane.svelte';

  interface Props {
    group: Group;
    /** Something was added. */
    onadded: () => unknown;
    onclose: () => void;
  }

  let { group, onadded, onclose }: Props = $props();

  const tabs = [
    ['release', m.tab_albums],
    ['recording', m.tab_songs],
    ['custom', m.tab_custom],
    ['files', m.tab_files]
  ] as const;

  let tab = $state<(typeof tabs)[number][0]>('release');

  function choose(input: HTMLInputElement) {
    addFiles(group.id, input.files ?? []);
    onclose();
  }
</script>

<Dialog title={m.add_to({ name: group.name })} {onclose}>
  <div class="tabs">
    {#each tabs as [key, label] (key)}
      <button type="button" aria-pressed={tab === key} onclick={() => (tab = key)}>
        {label()}
      </button>
    {/each}
  </div>
  {#if tab === 'files'}
    <label>
      {m.choose_files()}
      <input
        type="file"
        multiple
        accept=".mp3,.flac,.wav"
        onchange={(event) => choose(event.currentTarget)}
      />
    </label>
  {:else if tab === 'custom'}
    <EntryForm
      group={group.id}
      onsaved={async () => {
        await onadded();
        onclose();
      }}
    />
  {:else}
    {#key tab}
      <SearchPane group={group.id} kind={tab} {onadded} />
    {/key}
  {/if}
  <div class="actions end">
    <button type="button" onclick={onclose}>{m.done()}</button>
  </div>
</Dialog>

<style>
  .tabs {
    display: flex;
    gap: 4px;
    margin-bottom: 14px;
    flex-wrap: wrap;
  }

  .tabs button[aria-pressed='true'] {
    background: var(--accent);
    color: var(--on);
  }

  .end {
    margin-top: 14px;
  }
</style>

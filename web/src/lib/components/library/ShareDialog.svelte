<!-- The share links of a group: make one, see which work, revoke. -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { api, errorCode } from '$lib/api/client';
  import { date, roleName } from '$lib/library/text';
  import { m } from '$lib/paraglide/messages.js';
  import type { Created } from '$lib/types/Created';
  import type { Share } from '$lib/types/Share';
  import Dialog from '../Dialog.svelte';
  import ErrorText from '../ErrorText.svelte';

  let { group, onclose }: { group: string; onclose: () => void } = $props();

  let shares = $state<Share[] | null>(null);
  let role = $state<'reader' | 'editor'>('reader');
  let expires = $state('');
  // The address just made. The server cannot give it again.
  let url = $state<string | null>(null);
  let copied = $state(false);
  let busy = $state(false);
  let error = $state<string | null>(null);

  async function run(action: () => Promise<unknown>) {
    busy = true;
    error = null;
    try {
      await action();
      shares = await api<Share[]>('GET', `/groups/${group}/shares`);
    } catch (thrown) {
      error = errorCode(thrown);
    }
    busy = false;
  }

  onMount(() => run(async () => {}));

  function create(event: SubmitEvent) {
    event.preventDefault();
    run(async () => {
      // The link works until the end of the chosen day, where the owner is.
      const expires_at = expires ? new Date(`${expires}T23:59:59`).toISOString() : null;
      url = (await api<Created>('POST', `/groups/${group}/shares`, { role, expires_at })).url;
      copied = false;
    });
  }

  async function copy() {
    try {
      await navigator.clipboard.writeText(url!);
      copied = true;
    } catch {
      // Not allowed here: the address is selected to be copied by hand.
    }
  }
</script>

<Dialog title={m.share_links()} {onclose}>
  <form onsubmit={create}>
    <label>
      {m.role()}
      <select bind:value={role}>
        <option value="reader">{m.role_reader()}</option>
        <option value="editor">{m.role_editor()}</option>
      </select>
    </label>
    <label>
      {m.expires_optional()}
      <input type="date" bind:value={expires} />
    </label>
    <button class="primary" disabled={busy}>{m.create_link()}</button>
  </form>

  {#if url}
    <div class="stack made">
      <label>
        {m.share_link()}
        <input readonly value={url} onfocus={(event) => event.currentTarget.select()} />
      </label>
      <p class="mute">{m.link_once()}</p>
      <button type="button" onclick={copy}>{m.copy()}</button>
      {#if copied}
        <p class="notice" role="status">{m.copied()}</p>
      {/if}
    </div>
  {/if}

  <ErrorText code={error} />
  {#if shares?.length === 0}
    <p class="mute">{m.no_share_links()}</p>
  {/if}
  <ul>
    {#each shares ?? [] as share (share.id)}
      <li>
        <span>
          {roleName(share.role)}
          <span class="mute">
            · {share.expires_at
              ? m.expires_on({ date: date(share.expires_at) })
              : m.no_expiry()}
          </span>
        </span>
        <button
          class="ghost"
          type="button"
          disabled={busy}
          onclick={() => run(() => api('DELETE', `/shares/${share.id}`))}>{m.revoke()}</button
        >
      </li>
    {/each}
  </ul>
  <div class="actions">
    <button type="button" onclick={onclose}>{m.close()}</button>
  </div>
</Dialog>

<style>
  .made {
    margin-top: 14px;
  }

  .made p {
    margin: 0;
  }

  ul {
    list-style: none;
    padding: 0;
  }

  li {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 10px;
    padding: 6px 0;
    border-bottom: 1px solid var(--line);
  }
</style>

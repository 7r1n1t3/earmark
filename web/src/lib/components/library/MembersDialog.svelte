<!-- Who has joined, and through which group. -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { api, errorCode } from '$lib/api/client';
  import { roleName } from '$lib/library/text';
  import { m } from '$lib/paraglide/messages.js';
  import type { Member } from '$lib/types/Member';
  import ConfirmDialog from '../ConfirmDialog.svelte';
  import Dialog from '../Dialog.svelte';
  import ErrorText from '../ErrorText.svelte';

  let { group, onclose }: { group: string; onclose: () => void } = $props();

  let members = $state<Member[] | null>(null);
  let removing = $state<Member | null>(null);
  let error = $state<string | null>(null);

  async function load() {
    try {
      members = await api<Member[]>('GET', `/groups/${group}/members`);
    } catch (thrown) {
      error = errorCode(thrown);
    }
  }

  onMount(load);

  async function remove(member: Member) {
    await api('DELETE', `/groups/${group}/members/${member.user_id}`);
    await load();
  }

  /** A membership of this group can be removed here; others, on theirs. */
  const direct = (member: Member) => member.via.some((via) => via.group_id === group);
</script>

<Dialog title={m.members()} {onclose}>
  <ErrorText code={error} />
  {#if members?.length === 0}
    <p class="mute">{m.no_members()}</p>
  {/if}
  <ul>
    {#each members ?? [] as member (member.user_id)}
      <li>
        <span>
          <strong>{member.name}</strong>
          <span class="mute">
            {roleName(member.role)}
            {#each member.via.filter((via) => via.group_id !== group) as via (via.group_id)}
              · {m.member_via({ group: via.name })}
            {/each}
          </span>
        </span>
        {#if direct(member)}
          <button class="ghost" type="button" onclick={() => (removing = member)}>
            {m.remove()}
          </button>
        {/if}
      </li>
    {/each}
  </ul>
  <div class="actions">
    <button type="button" onclick={onclose}>{m.close()}</button>
  </div>
</Dialog>

{#if removing}
  <ConfirmDialog
    title={m.remove_member_title({ name: removing.name })}
    text={m.remove_member_text()}
    action={m.remove()}
    onconfirm={() => remove(removing!)}
    onclose={() => (removing = null)}
  />
{/if}

<style>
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
    overflow-wrap: anywhere;
  }
</style>

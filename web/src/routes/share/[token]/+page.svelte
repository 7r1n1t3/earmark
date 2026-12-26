<!-- Joins the group a link shares. Signed out, it comes back here afterwards. -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { page } from '$app/state';
  import { api, errorCode } from '$lib/api/client';
  import type { Joined } from '$lib/types/Joined';
  import { rememberReturn } from '$lib/return';
  import { m } from '$lib/paraglide/messages.js';
  import AuthCard from '$lib/components/AuthCard.svelte';
  import ErrorText from '$lib/components/ErrorText.svelte';

  let error = $state<string | null>(null);

  onMount(async () => {
    try {
      const token = encodeURIComponent(page.params.token!);
      const { group_id } = await api<Joined>('POST', `/share/${token}/accept`);
      await goto(`/group/${group_id}`, { replaceState: true });
    } catch (thrown) {
      if (errorCode(thrown) === 'not_signed_in') {
        rememberReturn(page.url.pathname);
        await goto('/login', { replaceState: true });
      } else {
        error = errorCode(thrown);
      }
    }
  });
</script>

<AuthCard title={m.app_name()}>
  {#if error}
    <ErrorText code={error} />
    <a class="line" href="/">{m.to_library()}</a>
  {:else}
    <p class="mute">{m.share_opening()}</p>
  {/if}
</AuthCard>

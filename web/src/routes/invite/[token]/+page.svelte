<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { page } from '$app/state';
  import { api, errorCode } from '$lib/api/client';
  import type { Next } from '$lib/types/Next';
  import type { Providers } from '$lib/types/Providers';
  import { m } from '$lib/paraglide/messages.js';
  import AuthCard from '$lib/components/AuthCard.svelte';
  import ErrorText from '$lib/components/ErrorText.svelte';

  const token = $derived(encodeURIComponent(page.params.token!));

  let name = $state('');
  let password = $state('');
  let error = $state<string | null>(null);
  let google = $state(false);
  let busy = $state(false);

  onMount(async () => {
    try {
      google = (await api<Providers>('GET', '/auth/providers')).google;
    } catch {
      // Without an answer there is only the password.
    }
  });

  async function accept(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    error = null;
    try {
      const { next } = await api<Next>('POST', `/auth/invite/${token}`, { name, password });
      await goto(`/${next}`);
    } catch (thrown) {
      error = errorCode(thrown);
    }
    busy = false;
  }
</script>

<AuthCard title={m.invite_title()}>
  <form onsubmit={accept}>
    <label>
      {m.your_name()}
      <input bind:value={name} autocomplete="name" required />
    </label>
    <label>
      {m.password()}
      <input type="password" bind:value={password} autocomplete="new-password" required />
    </label>
    <ErrorText code={error} />
    <button class="primary" disabled={busy}>{m.create_account()}</button>
  </form>
  {#if google}
    <a class="button" href="/api/auth/google/start?invite={token}" rel="external">
      {m.sign_up_google()}
    </a>
  {/if}
</AuthCard>

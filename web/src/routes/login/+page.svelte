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

  let email = $state('');
  let password = $state('');
  // A sign-in with Google that failed comes back here with its code.
  let error = $state(page.url.searchParams.get('error'));
  let google = $state(false);
  let busy = $state(false);

  onMount(async () => {
    try {
      google = (await api<Providers>('GET', '/auth/providers')).google;
    } catch {
      // Without an answer there is only the password.
    }
  });

  async function signIn(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    error = null;
    try {
      const { next } = await api<Next>('POST', '/auth/login', { email, password });
      await goto(`/${next}`);
    } catch (thrown) {
      error = errorCode(thrown);
    }
    busy = false;
  }
</script>

<AuthCard title={m.sign_in()}>
  <form onsubmit={signIn}>
    <label>
      {m.email()}
      <input type="email" bind:value={email} autocomplete="username" required />
    </label>
    <label>
      {m.password()}
      <input type="password" bind:value={password} autocomplete="current-password" required />
    </label>
    <ErrorText code={error} />
    <button class="primary" disabled={busy}>{m.sign_in()}</button>
  </form>
  {#if google}
    <a class="button" href="/api/auth/google/start" rel="external">{m.sign_in_google()}</a>
  {/if}
  <a class="line" href="/reset">{m.forgot_password()}</a>
</AuthCard>

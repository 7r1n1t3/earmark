<script lang="ts">
  import { api, errorCode } from '$lib/api/client';
  import { m } from '$lib/paraglide/messages.js';
  import AuthCard from '$lib/components/AuthCard.svelte';
  import ErrorText from '$lib/components/ErrorText.svelte';

  let email = $state('');
  let sent = $state(false);
  let error = $state<string | null>(null);
  let busy = $state(false);

  async function request(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    error = null;
    try {
      await api<void>('POST', '/auth/reset', { email });
      sent = true;
    } catch (thrown) {
      error = errorCode(thrown);
    }
    busy = false;
  }
</script>

<AuthCard title={m.reset_title()}>
  {#if sent}
    <p class="notice" role="status">{m.reset_sent()}</p>
  {:else}
    <form onsubmit={request}>
      <label>
        {m.email()}
        <input type="email" bind:value={email} autocomplete="username" required />
      </label>
      <ErrorText code={error} />
      <button class="primary" disabled={busy}>{m.send_link()}</button>
    </form>
  {/if}
  <a class="line" href="/login">{m.back_to_sign_in()}</a>
</AuthCard>

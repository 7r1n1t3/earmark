<script lang="ts">
  import { page } from '$app/state';
  import { api, errorCode } from '$lib/api/client';
  import { m } from '$lib/paraglide/messages.js';
  import AuthCard from '$lib/components/AuthCard.svelte';
  import ErrorText from '$lib/components/ErrorText.svelte';

  let password = $state('');
  let done = $state(false);
  let error = $state<string | null>(null);
  let busy = $state(false);

  async function reset(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    error = null;
    try {
      const token = encodeURIComponent(page.params.token!);
      await api<void>('POST', `/auth/reset/${token}`, { password });
      done = true;
    } catch (thrown) {
      error = errorCode(thrown);
    }
    busy = false;
  }
</script>

<AuthCard title={m.reset_title()}>
  {#if done}
    <p class="notice" role="status">{m.password_changed()}</p>
    <a class="line" href="/login">{m.sign_in()}</a>
  {:else}
    <form onsubmit={reset}>
      <label>
        {m.new_password()}
        <input type="password" bind:value={password} autocomplete="new-password" required />
      </label>
      <ErrorText code={error} />
      <button class="primary" disabled={busy}>{m.set_password()}</button>
    </form>
    <a class="line" href="/reset">{m.request_reset_link()}</a>
  {/if}
</AuthCard>

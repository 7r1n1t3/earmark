<script lang="ts">
  import { api, errorCode } from '$lib/api/client';
  import { signedIn } from '$lib/session.svelte';
  import { m } from '$lib/paraglide/messages.js';
  import AuthCard from '$lib/components/AuthCard.svelte';
  import ErrorText from '$lib/components/ErrorText.svelte';

  let code = $state('');
  let error = $state<string | null>(null);
  let busy = $state(false);

  async function verify(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    error = null;
    try {
      await api<void>('POST', '/auth/totp/verify', { code });
      await signedIn();
    } catch (thrown) {
      error = errorCode(thrown);
    }
    busy = false;
  }
</script>

<AuthCard title={m.totp_title()}>
  <p class="mute">{m.totp_hint()}</p>
  <form onsubmit={verify}>
    <label>
      {m.code()}
      <input bind:value={code} autocomplete="one-time-code" required />
    </label>
    <ErrorText code={error} />
    <button class="primary" disabled={busy}>{m.confirm()}</button>
  </form>
  <a class="line" href="/login">{m.back_to_sign_in()}</a>
</AuthCard>

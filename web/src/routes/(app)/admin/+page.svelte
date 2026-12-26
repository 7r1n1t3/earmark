<script lang="ts">
  import { api, errorCode } from '$lib/api/client';
  import { session } from '$lib/session.svelte';
  import { getLocale, locales } from '$lib/i18n';
  import { languageName } from '$lib/languages';
  import { m } from '$lib/paraglide/messages.js';
  import ErrorText from '$lib/components/ErrorText.svelte';

  let email = $state('');
  let locale = $state<string>(getLocale());
  let sent = $state(false);
  let error = $state<string | null>(null);
  let busy = $state(false);

  async function invite(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    sent = false;
    error = null;
    try {
      await api<void>('POST', '/admin/invites', { email, locale });
      sent = true;
      email = '';
    } catch (thrown) {
      error = errorCode(thrown);
    }
    busy = false;
  }
</script>

<h1>{m.admin()}</h1>

{#if session.me!.is_admin}
  <section>
    <h2>{m.invite_someone()}</h2>
    <form onsubmit={invite}>
      <label>
        {m.email()}
        <input type="email" bind:value={email} autocomplete="off" required />
      </label>
      <label>
        {m.language()}
        <select bind:value={locale}>
          {#each locales as code (code)}
            <option value={code}>{languageName(code)}</option>
          {/each}
        </select>
      </label>
      <ErrorText code={error} />
      {#if sent}
        <p class="notice" role="status">{m.invitation_sent()}</p>
      {/if}
      <button class="primary" disabled={busy}>{m.send_invitation()}</button>
    </form>
  </section>
{:else}
  <ErrorText code="not_found" />
{/if}

<style>
  section {
    max-width: 420px;
  }
</style>

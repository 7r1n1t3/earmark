<!-- Sets up an authenticator, then shows the recovery codes, this once. Serves
     a sign-in that is waiting for it and a signed-in user alike. -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { api, errorCode } from '$lib/api/client';
  import type { Enrolment } from '$lib/types/Enrolment';
  import type { RecoveryCodes } from '$lib/types/RecoveryCodes';
  import { m } from '$lib/paraglide/messages.js';
  import ErrorText from './ErrorText.svelte';
  import QrCode from './QrCode.svelte';

  interface Props {
    /** Called once the codes have been saved. */
    ondone: () => unknown;
    /** Called on the way to Google, for a session that has to sign in again. */
    onreauth?: () => void;
  }

  let { ondone, onreauth }: Props = $props();

  let enrolment = $state<Enrolment | null>(null);
  let codes = $state<string[] | null>(null);
  let code = $state('');
  let error = $state<string | null>(null);
  let busy = $state(false);

  onMount(async () => {
    try {
      enrolment = await api<Enrolment>('POST', '/auth/totp/enroll');
    } catch (thrown) {
      error = errorCode(thrown);
    }
  });

  async function confirm(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    error = null;
    try {
      const answer = await api<RecoveryCodes>('POST', '/auth/totp/confirm', { code });
      codes = answer.recovery_codes;
    } catch (thrown) {
      error = errorCode(thrown);
    }
    busy = false;
  }
</script>

{#snippet failure()}
  <ErrorText code={error} />
  {#if error === 'reauth_required'}
    <a class="button" href="/api/auth/google/start?reauth=1" rel="external" onclick={onreauth}>
      {m.reauth_google()}
    </a>
  {/if}
{/snippet}

{#if codes}
  <h2>{m.recovery_title()}</h2>
  <p class="mute">{m.recovery_hint()}</p>
  <ul data-testid="recovery-codes">
    {#each codes as recovery (recovery)}
      <li>{recovery}</li>
    {/each}
  </ul>
  <button class="primary" type="button" onclick={ondone}>{m.recovery_saved()}</button>
{:else if enrolment}
  <p class="mute">{m.enrol_hint()}</p>
  <QrCode text={enrolment.otpauth_url} />
  <p class="key">
    <span class="mute">{m.secret_key()}</span>
    <code data-testid="totp-secret">{enrolment.secret.match(/.{1,4}/g)?.join(' ')}</code>
  </p>
  <form onsubmit={confirm}>
    <label>
      {m.code()}
      <input bind:value={code} inputmode="numeric" autocomplete="one-time-code" required />
    </label>
    {@render failure()}
    <button class="primary" disabled={busy}>{m.confirm()}</button>
  </form>
{:else}
  {@render failure()}
{/if}

<style>
  h2,
  p {
    margin: 0;
  }

  .key {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 2px;
    text-align: center;
  }

  code {
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
    user-select: all;
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 10px 12px;
    border: 1px solid var(--line);
    border-radius: 8px;
    font-variant-numeric: tabular-nums;
    user-select: all;
  }
</style>

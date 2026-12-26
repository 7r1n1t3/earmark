<script lang="ts">
  import { onMount } from 'svelte';
  import { page } from '$app/state';
  import { api, errorCode } from '$lib/api/client';
  import type { LinkUrl } from '$lib/types/LinkUrl';
  import type { Me } from '$lib/types/Me';
  import type { Providers } from '$lib/types/Providers';
  import { adopt, session } from '$lib/session.svelte';
  import { locales } from '$lib/i18n';
  import { languageName } from '$lib/languages';
  import { m } from '$lib/paraglide/messages.js';
  import Enrol from '$lib/components/Enrol.svelte';
  import ErrorText from '$lib/components/ErrorText.svelte';

  type Section = 'profile' | 'password' | 'google';

  // Set on the way to sign in with Google again, so that enrolment goes on
  // where it was left.
  const ENROLLING = 'enrolling';

  const me = $derived(session.me!);
  // Not where there is nothing to take it for: without a password Google
  // cannot be unlinked, and the switch is off.
  const takesCode = $derived(!me.google_linked || me.totp_on_google || me.has_password);

  let name = $state(session.me!.name);
  let locale = $state(session.me!.locale);
  // Follows the player's switch.
  let format = $derived(session.me!.stream_format);
  let currentPassword = $state('');
  let newPassword = $state('');
  // A 2FA or recovery code, for whatever in the Google section needs one.
  let code = $state('');
  let codeInput = $state<HTMLInputElement>();
  let google = $state(false);
  let enrolling = $state(false);
  let busy = $state(false);

  // What the last action came to, shown where it was taken. Linking Google
  // comes back here with the code of what went wrong.
  const linkError = page.url.searchParams.get('error');
  let error = $state<{ at: Section; code: string } | null>(
    linkError ? { at: 'google', code: linkError } : null
  );
  let notice = $state<{ at: Section; text: string } | null>(null);

  onMount(async () => {
    // Not after a failure: the box is there to try again.
    enrolling = takeEnrolling() && !linkError;
    try {
      google = (await api<Providers>('GET', '/auth/providers')).google;
    } catch (thrown) {
      error = { at: 'google', code: errorCode(thrown) };
    }
  });

  function keepEnrolling() {
    try {
      sessionStorage.setItem(ENROLLING, '1');
    } catch {
      // Storage access can be denied: the box then has to be ticked again.
    }
  }

  function takeEnrolling(): boolean {
    try {
      const kept = sessionStorage.getItem(ENROLLING) !== null;
      sessionStorage.removeItem(ENROLLING);
      return kept;
    } catch {
      return false;
    }
  }

  async function run(at: Section, action: () => Promise<unknown>) {
    busy = true;
    error = null;
    notice = null;
    try {
      await action();
    } catch (thrown) {
      error = { at, code: errorCode(thrown) };
    }
    busy = false;
  }

  async function change(changes: Record<string, unknown>) {
    // Reloads the page if the language changed.
    adopt(await api<Me>('PATCH', '/me', changes));
  }

  function save(event: SubmitEvent) {
    event.preventDefault();
    run('profile', async () => {
      await change({ name, locale, stream_format: format });
      name = me.name;
      notice = { at: 'profile', text: m.saved() };
    });
  }

  function changePassword(event: SubmitEvent) {
    event.preventDefault();
    run('password', async () => {
      await api<void>('POST', '/me/password', {
        current_password: currentPassword,
        new_password: newPassword
      });
      currentPassword = '';
      newPassword = '';
      notice = { at: 'password', text: m.password_changed() };
    });
  }

  // Only linking is done by submitting: Enter in the code field must not take
  // anything away, so unlinking is its button's own.
  function link(event: SubmitEvent) {
    event.preventDefault();
    if (me.google_linked) return;
    run('google', async () => {
      const { url } = await api<LinkUrl>('POST', '/me/google/link', { code });
      location.assign(url);
    });
  }

  function unlink() {
    if (codeInput && !codeInput.reportValidity()) return;
    run('google', async () => {
      await api<void>('DELETE', '/me/google', { code });
      code = '';
      adopt(await api<Me>('GET', '/me'));
    });
  }

  function askForCode(input: HTMLInputElement) {
    const on = input.checked;
    // Turning it off takes a code.
    if (!on && !codeInput?.reportValidity()) {
      input.checked = true;
      return;
    }
    run('google', async () => {
      try {
        await change({ totp_on_google: on, ...(on ? {} : { code }) });
        if (!on) code = '';
        notice = { at: 'google', text: m.saved() };
      } catch (thrown) {
        // The box shows what the server has, not what was clicked.
        input.checked = me.totp_on_google;
        if (errorCode(thrown) !== 'totp_not_enrolled') throw thrown;
        enrolling = true;
      }
    });
  }

  function enrolled() {
    enrolling = false;
    run('google', async () => {
      await change({ totp_on_google: true });
      notice = { at: 'google', text: m.saved() };
    });
  }
</script>

{#snippet outcome(at: Section)}
  {#if error?.at === at}
    <ErrorText code={error.code} />
  {/if}
  {#if notice?.at === at}
    <p class="notice" role="status">{notice.text}</p>
  {/if}
{/snippet}

<h1>{m.settings()}</h1>

<section>
  <h2>{m.profile()}</h2>
  <form onsubmit={save}>
    <label>
      {m.name()}
      <input bind:value={name} autocomplete="name" required />
    </label>
    <label>
      {m.language()}
      <select bind:value={locale}>
        {#each locales as code (code)}
          <option value={code}>{languageName(code)}</option>
        {/each}
      </select>
    </label>
    <label>
      {m.playback_format()}
      <select bind:value={format}>
        <option value="mp3">{m.format_mp3()}</option>
        <option value="original">{m.format_original()}</option>
      </select>
    </label>
    {@render outcome('profile')}
    <button class="primary" disabled={busy}>{m.save()}</button>
  </form>
</section>

<section>
  <h2>{m.password()}</h2>
  {#if me.has_password}
    <form onsubmit={changePassword}>
      <label>
        {m.current_password()}
        <input
          type="password"
          bind:value={currentPassword}
          autocomplete="current-password"
          required
        />
      </label>
      <label>
        {m.new_password()}
        <input type="password" bind:value={newPassword} autocomplete="new-password" required />
      </label>
      {@render outcome('password')}
      <button disabled={busy}>{m.change_password()}</button>
    </form>
  {:else}
    <div class="stack">
      <p class="mute">{m.no_password_hint()}</p>
      <a class="line" href="/reset">{m.request_reset_link()}</a>
    </div>
  {/if}
</section>

{#if google}
  <section>
    <h2>{m.google_account()}</h2>
    <div class="stack">
      {#if me.google_linked}
        <p class="mute">{m.google_linked()}</p>
      {/if}
      <form onsubmit={link}>
        {#if takesCode}
          <p class="mute">{m.totp_hint()}</p>
          <label>
            {m.code()}
            <input
              bind:this={codeInput}
              bind:value={code}
              autocomplete="one-time-code"
              required
            />
          </label>
        {/if}
        {#if me.google_linked}
          <button type="button" disabled={busy} onclick={unlink}>{m.google_unlink()}</button>
        {:else}
          <button disabled={busy}>{m.google_link()}</button>
        {/if}
      </form>
      <label class="check">
        <input
          type="checkbox"
          checked={me.totp_on_google}
          disabled={busy || enrolling}
          onchange={(event) => askForCode(event.currentTarget)}
        />
        {m.totp_on_google()}
      </label>
      {#if enrolling}
        <h2>{m.enrol_title()}</h2>
        <Enrol ondone={enrolled} onreauth={keepEnrolling} />
      {/if}
      {@render outcome('google')}
    </div>
  </section>
{:else if error?.at === 'google'}
  <ErrorText code={error.code} />
{/if}

<style>
  section {
    max-width: 420px;
  }
</style>

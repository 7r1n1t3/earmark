<!-- The pages for the signed in: the sidebar, and the page beside it. -->
<script lang="ts">
  import { onMount } from 'svelte';
  import { goto } from '$app/navigation';
  import { page } from '$app/state';
  import { api, errorCode } from '$lib/api/client';
  import type { Me } from '$lib/types/Me';
  import { rememberReturn, takeReturn } from '$lib/return';
  import { adopt, session, signOut, toSignIn } from '$lib/session.svelte';
  import { m } from '$lib/paraglide/messages.js';
  import ErrorText from '$lib/components/ErrorText.svelte';
  import Sidebar from '$lib/components/library/Sidebar.svelte';
  import { loadGroups } from '$lib/library/groups.svelte';
  import PlayerBar from '$lib/player/PlayerBar.svelte';
  import { player } from '$lib/player/store';

  let { children } = $props();

  let error = $state<string | null>(null);

  // The player follows the account's format, also when settings change it.
  $effect(() => {
    if (session.me) player.useFormat(session.me.stream_format);
  });

  onMount(async () => {
    try {
      if (!adopt(await api<Me>('GET', '/me'))) return;
    } catch (thrown) {
      if (errorCode(thrown) !== 'not_signed_in') {
        error = errorCode(thrown);
        return;
      }
      // The library is where a sign-in ends anyway, and must not replace a
      // target that is already waiting.
      if (page.url.pathname !== '/') rememberReturn(page.url.pathname + page.url.search);
      toSignIn();
      return;
    }
    // A sign-in with Google ends on the library, whatever was wanted.
    const target = takeReturn();
    if (target) await goto(target, { replaceState: true });
    await loadGroups();
  });

  async function leave() {
    error = null;
    try {
      await signOut();
    } catch (thrown) {
      error = errorCode(thrown);
    }
  }

  function current(path: string) {
    return page.url.pathname === path ? 'page' : undefined;
  }
</script>

{#if session.me}
  <div class="shell">
    <aside>
      <p class="brand">{m.app_name()}</p>
      <nav>
        <a href="/" aria-current={current('/')}>{m.library()}</a>
      </nav>
      <Sidebar />
      <nav class="foot">
        <a href="/trash" aria-current={current('/trash')}>{m.trash()}</a>
        <a href="/settings" aria-current={current('/settings')}>{m.settings()}</a>
        {#if session.me.is_admin}
          <a href="/admin" aria-current={current('/admin')}>{m.admin()}</a>
        {/if}
        <button class="ghost" type="button" onclick={leave}>{m.sign_out()}</button>
        <ErrorText code={error} />
      </nav>
    </aside>
    <main>
      {@render children()}
    </main>
    <PlayerBar />
  </div>
{:else}
  <ErrorText code={error} />
{/if}

<style>
  .shell {
    display: grid;
    grid-template-columns: 260px minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr) auto;
    height: 100dvh;
  }

  aside {
    background: var(--panel);
    border-right: 1px solid var(--line);
    padding: 18px 10px;
    overflow: auto;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .brand {
    font-size: 17px;
    font-weight: 600;
    letter-spacing: -0.025em;
    margin: 0 8px 14px;
  }

  nav {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: 2px;
  }

  nav a,
  nav button {
    display: block;
    padding: 7px 8px;
    border: 0;
    border-radius: 8px;
    text-align: left;
    text-decoration: none;
  }

  nav a[aria-current='page'] {
    background: var(--card);
    font-weight: 600;
  }

  .foot {
    margin-top: auto;
    padding-top: 16px;
  }

  main {
    overflow: auto;
    padding: 28px 32px 48px;
  }

  @media (max-width: 720px) {
    .shell {
      grid-template-columns: minmax(0, 1fr);
      grid-template-rows: auto minmax(0, 1fr) auto;
    }

    aside {
      max-height: 36vh;
      border-right: 0;
      border-bottom: 1px solid var(--line);
    }

    .foot {
      flex-direction: row;
      flex-wrap: wrap;
      padding-top: 8px;
    }

    main {
      padding: 18px 14px;
    }
  }
</style>

<!-- The groups, as a tree, and the files on their way. -->
<script lang="ts">
  import { goto } from '$app/navigation';
  import { page } from '$app/state';
  import { errorText } from '$lib/api/errors';
  import { library } from '$lib/library/groups.svelte';
  import { percent } from '$lib/library/text';
  import { colorOf, flatten } from '$lib/library/tree';
  import { dismiss, retry, uploads } from '$lib/library/uploads.svelte';
  import { m } from '$lib/paraglide/messages.js';
  import ErrorText from '../ErrorText.svelte';
  import GroupForm from './GroupForm.svelte';

  let adding = $state(false);
</script>

<nav aria-label={m.groups_nav()}>
  {#each flatten(library.groups ?? []) as { group, depth } (group.id)}
    <a
      href="/group/{group.id}"
      aria-current={page.url.pathname === `/group/${group.id}` ? 'page' : undefined}
      style:--c={colorOf(group)}
      style:padding-left="{8 + depth * 16}px"
    >
      <span class="dot" aria-hidden="true"></span>
      <span class="name">{group.name}</span>
    </a>
  {/each}
  <button type="button" class="ghost" onclick={() => (adding = true)}>+ {m.new_group()}</button>
  <ErrorText code={library.error} />
</nav>

{#each uploads.jobs as job (job.key)}
  <div class="upload">
    {#if job.state === 'failed'}
      <p class="error" role="alert">{m.upload_failed({ name: job.file.name })}</p>
      <p class="mute">{errorText(job.error!)}</p>
      <button type="button" onclick={() => retry(job)}>{m.retry()}</button>
      <button type="button" class="ghost" onclick={() => dismiss(job)}>{m.dismiss()}</button>
    {:else}
      <p class="mute" role="status">
        {job.state === 'sending'
          ? m.uploading({ name: job.file.name, percent: percent(job.progress) })
          : m.upload_waiting({ name: job.file.name })}
      </p>
    {/if}
  </div>
{/each}

{#if adding}
  <GroupForm onsaved={(made) => goto(`/group/${made.id}`)} onclose={() => (adding = false)} />
{/if}

<style>
  nav {
    display: flex;
    flex-direction: column;
    align-items: stretch;
    gap: 2px;
  }

  a,
  button {
    border-radius: 8px;
  }

  nav a,
  nav button {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 7px 8px;
    text-align: left;
    text-decoration: none;
  }

  a[aria-current='page'] {
    background: var(--card);
    font-weight: 600;
  }

  .dot {
    width: 10px;
    height: 10px;
    border-radius: 50%;
    background: var(--c);
    flex: none;
  }

  .name {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .upload {
    padding: 4px 8px;
    font-size: 12px;
    overflow-wrap: anywhere;
  }

  .upload p {
    margin: 0 0 4px;
  }

  @media (max-width: 720px), (pointer: coarse) {
    nav a,
    nav button {
      min-height: 44px;
    }
  }
</style>

<!-- Looks in the catalogue, and adds what is found. -->
<script lang="ts">
  import { api, errorCode } from '$lib/api/client';
  import { m } from '$lib/paraglide/messages.js';
  import type { Match } from '$lib/types/Match';
  import ErrorText from '../ErrorText.svelte';

  interface Props {
    group: string;
    kind: 'release' | 'recording';
    onadded: () => unknown;
  }

  let { group, kind, onadded }: Props = $props();

  let title = $state('');
  let artist = $state('');
  let found = $state<Match[] | null>(null);
  let searching = $state(false);
  let error = $state<string | null>(null);
  // By mbid: on its way, or done.
  let adding = $state<Record<string, 'busy' | 'done'>>({});

  async function search(event: SubmitEvent) {
    event.preventDefault();
    searching = true;
    error = null;
    found = null;
    try {
      const query = new URLSearchParams({ kind, title, artist });
      found = await api<Match[]>('GET', `/catalogue/search?${query}`);
    } catch (thrown) {
      error = errorCode(thrown);
    }
    searching = false;
  }

  async function add(match: Match) {
    adding[match.mbid] = 'busy';
    error = null;
    try {
      await api('POST', `/groups/${group}/items/from-catalogue`, {
        entity: match.entity,
        mbid: match.mbid
      });
      adding[match.mbid] = 'done';
      await onadded();
    } catch (thrown) {
      delete adding[match.mbid];
      error = errorCode(thrown);
    }
  }
</script>

<form class="search" onsubmit={search}>
  <input bind:value={title} aria-label={m.title()} placeholder={m.title()} required />
  <input bind:value={artist} aria-label={m.artist()} placeholder={m.artist_optional()} />
  <button class="primary" disabled={searching}>{m.search()}</button>
</form>
<p class="mute status" role="status">
  {#if searching}{m.searching()}{:else if found?.length === 0}{m.no_match()}{/if}
</p>
<ErrorText code={error} />
<ul>
  {#each found ?? [] as match (match.mbid)}
    <li>
      <div>
        <p class="name">{match.title}</p>
        <p class="mute">
          {[match.artist, match.year, match.type, match.extra].filter(Boolean).join(' · ')}
        </p>
      </div>
      <button type="button" disabled={!!adding[match.mbid]} onclick={() => add(match)}>
        {adding[match.mbid] === 'done' ? m.added() : m.add()}
      </button>
    </li>
  {/each}
</ul>
<p class="mute status">{m.catalogue_credit()}</p>

<style>
  .search {
    flex-direction: row;
    flex-wrap: wrap;
    gap: 8px;
  }

  .search input {
    flex: 1 1 180px;
  }

  .status {
    min-height: 20px;
    margin: 10px 0 0;
    font-size: 13px;
  }

  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }

  li {
    display: flex;
    gap: 10px;
    align-items: center;
    padding: 9px 0;
    border-bottom: 1px solid var(--line);
  }

  li div {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }

  .name {
    margin: 0;
    font-weight: 600;
  }
</style>

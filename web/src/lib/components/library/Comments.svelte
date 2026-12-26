<!-- Everyone's comments on an item, and one's own to write. -->
<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { api, errorCode } from '$lib/api/client';
  import { session } from '$lib/session.svelte';
  import { m } from '$lib/paraglide/messages.js';
  import type { Item } from '$lib/types/Item';
  import ErrorText from '../ErrorText.svelte';

  let { item }: { item: Item } = $props();

  const me = session.me!.id;
  // The card is this item's for as long as it lives.
  const first = untrack(() => $state.snapshot(item));
  const id = first.id;
  const others = $derived(item.comments.filter((comment) => comment.user_id !== me));
  // Kept here, so that a page that loads again does not replace what is typed.
  let saved = first.comments.find((comment) => comment.user_id === me)?.body ?? '';
  let body = $state(saved);
  let open = $state(untrack(() => saved !== ''));
  let error = $state<string | null>(null);

  let timer: ReturnType<typeof setTimeout> | undefined;
  // One after the other, so that the last to be typed is the last to arrive.
  let sending = Promise.resolve();

  function save() {
    clearTimeout(timer);
    const text = body;
    sending = sending.then(async () => {
      if (text === saved) return;
      try {
        await api('PUT', `/items/${id}/comment`, { body: text });
        saved = text;
        error = null;
      } catch (thrown) {
        error = errorCode(thrown);
      }
    });
  }

  function typed() {
    clearTimeout(timer);
    timer = setTimeout(save, 800);
  }

  function left() {
    save();
    if (!body.trim()) open = false;
  }

  onDestroy(save);

  function focus(element: HTMLElement) {
    if (!untrack(() => body)) element.focus();
  }
</script>

{#each others as comment (comment.user_id)}
  <p class="other"><strong>{comment.name}</strong> <span>{comment.body}</span></p>
{/each}
{#if open}
  <textarea
    bind:value={body}
    oninput={typed}
    onblur={left}
    {@attach focus}
    maxlength="5000"
    aria-label={m.your_comment({ title: item.title })}
    placeholder={m.comment_hint()}
  ></textarea>
{:else}
  <button class="ghost" type="button" onclick={() => (open = true)}>{m.add_note()}</button>
{/if}
<ErrorText code={error} />

<style>
  .other {
    margin: 10px 0 0;
    overflow-wrap: anywhere;
  }

  .other span {
    white-space: pre-wrap;
  }

  textarea {
    display: block;
    width: 100%;
    margin-top: 10px;
    resize: vertical;
    min-height: 52px;
    background: var(--bg);
  }

  button {
    margin-top: 6px;
  }
</style>

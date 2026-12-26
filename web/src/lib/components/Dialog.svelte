<!-- A modal dialog, open for as long as it is on the page. -->
<script lang="ts">
  import { onMount, type Snippet } from 'svelte';

  interface Props {
    title: string;
    onclose: () => void;
    children: Snippet;
  }

  let { title, onclose, children }: Props = $props();

  let element = $state<HTMLDialogElement>();

  onMount(() => element!.showModal());
</script>

<dialog bind:this={element} {onclose} aria-label={title}>
  <h2>{title}</h2>
  {@render children()}
</dialog>

<style>
  dialog {
    border: 1px solid var(--line);
    border-radius: 16px;
    background: var(--card);
    color: var(--ink);
    padding: 22px;
    width: min(620px, 94vw);
    max-height: 86vh;
  }

  dialog::backdrop {
    background: #0007;
  }

  h2 {
    margin: 0 0 14px;
    font-size: 19px;
    letter-spacing: -0.02em;
    overflow-wrap: anywhere;
  }

  dialog :global(.actions) {
    display: flex;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: 8px;
  }
</style>

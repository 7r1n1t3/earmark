<!-- Asks before something is taken away. -->
<script lang="ts">
  import { errorCode } from '$lib/api/client';
  import { m } from '$lib/paraglide/messages.js';
  import Dialog from './Dialog.svelte';
  import ErrorText from './ErrorText.svelte';

  interface Props {
    title: string;
    text: string;
    action: string;
    onconfirm: () => Promise<unknown>;
    onclose: () => void;
  }

  let { title, text, action, onconfirm, onclose }: Props = $props();

  let busy = $state(false);
  let error = $state<string | null>(null);

  async function confirm() {
    busy = true;
    error = null;
    try {
      await onconfirm();
      onclose();
    } catch (thrown) {
      error = errorCode(thrown);
      busy = false;
    }
  }
</script>

<Dialog {title} {onclose}>
  <p>{text}</p>
  <ErrorText code={error} />
  <div class="actions">
    <button type="button" onclick={onclose}>{m.cancel()}</button>
    <button class="primary" type="button" disabled={busy} onclick={confirm}>{action}</button>
  </div>
</Dialog>

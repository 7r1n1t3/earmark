<script lang="ts">
  import { signedIn } from '$lib/session.svelte';
  import { m } from '$lib/paraglide/messages.js';
  import AuthCard from '$lib/components/AuthCard.svelte';
  import Enrol from '$lib/components/Enrol.svelte';
</script>

<AuthCard title={m.enrol_title()}>
  <Enrol ondone={signedIn} />
  <a class="line" href="/login">{m.back_to_sign_in()}</a>
</AuthCard>

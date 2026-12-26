// The groups the user sees, shared by the sidebar and the pages.
import { api, errorCode } from '$lib/api/client';
import type { Group } from '$lib/types/Group';

export const library = $state<{ groups: Group[] | null; error: string | null }>({
  groups: null,
  error: null
});

export async function loadGroups() {
  try {
    library.groups = await api<Group[]>('GET', '/groups');
    library.error = null;
  } catch (thrown) {
    library.error = errorCode(thrown);
  }
}

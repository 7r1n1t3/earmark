// The groups the user sees, shared by the sidebar and the pages.
import { api, errorCode } from '$lib/api/client';
import type { Group } from '$lib/types/Group';

export const library = $state<{ groups: Group[] | null; error: string | null }>({
  groups: null,
  error: null
});

let latest = 0;

/** Others change the groups too, so a view that opens asks again. */
export async function loadGroups() {
  const turn = ++latest;
  try {
    const groups = await api<Group[]>('GET', '/groups');
    // An answer that was overtaken would bring back what has gone since.
    if (turn !== latest) return;
    library.groups = groups;
    library.error = null;
  } catch (thrown) {
    if (turn === latest) library.error = errorCode(thrown);
  }
}

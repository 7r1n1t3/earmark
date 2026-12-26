// Where to go once signed in. It waits in the tab's session storage, which
// lasts over the trip to Google and back. Only paths of this site are taken:
// anything else would let a link send people elsewhere after sign-in.

const KEY = 'return_to';

function ownPath(target: string | null): string | null {
  if (!target?.startsWith('/')) return null;
  try {
    const url = new URL(target, location.origin);
    const path = url.pathname + url.search + url.hash;
    // `/..//host` resolves to `//host`, which would be read as another site.
    return url.origin === location.origin && !path.startsWith('//') ? path : null;
  } catch {
    return null;
  }
}

export function rememberReturn(target: string) {
  const path = ownPath(target);
  if (path === null) return;
  try {
    sessionStorage.setItem(KEY, path);
  } catch {
    // Storage access can be denied: sign-in then ends at the library.
  }
}

/** The remembered path, forgotten by this. */
export function takeReturn(): string | null {
  try {
    const target = sessionStorage.getItem(KEY);
    sessionStorage.removeItem(KEY);
    return ownPath(target);
  } catch {
    return null;
  }
}

export function clearReturn() {
  takeReturn();
}

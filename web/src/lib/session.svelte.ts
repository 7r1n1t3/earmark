// The signed-in user. The `(app)` layout fills it before it shows a page, so
// those pages may take `session.me!`.
import { goto } from '$app/navigation';
import { api } from '$lib/api/client';
import type { Me } from '$lib/types/Me';
import { baseLocale, clearLocale, getLocale, setLocale, toLocale } from '$lib/i18n';
import { clearReturn, takeReturn } from '$lib/return';

export const session = $state<{ me: Me | null }>({ me: null });

/**
 * Takes on what the server says about the user. If their language is not the
 * one on screen, this reloads the page and returns false.
 */
export function adopt(me: Me): boolean {
  const locale = toLocale(me.locale) ?? baseLocale;
  const reloads = locale !== getLocale();
  setLocale(locale);
  if (!reloads) session.me = me;
  return !reloads;
}

/** Goes on after the last step of a sign-in. */
export function signedIn() {
  return goto(takeReturn() ?? '/', { replaceState: true });
}

/**
 * To the sign-in page. A full load, so that it is in the browser's language
 * again and nothing of the user's stays in memory.
 */
export function toSignIn() {
  clearLocale();
  location.replace('/login');
}

export async function signOut() {
  await api<void>('POST', '/auth/logout');
  clearReturn();
  toSignIn();
}

import { m } from '../paraglide/messages.js';

const messages = m as unknown as Record<string, () => string>;

/** What to tell the user about an error code, in their language. */
export function errorText(code: string): string {
  const key = `error_${code}`;
  return Object.hasOwn(messages, key) ? messages[key]() : m.error_unknown();
}

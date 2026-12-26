// The app's way in to the language: import from here, so that the rule below
// is in place before any message is rendered.
import {
  baseLocale,
  extractLocaleFromNavigator,
  localStorageKey,
  overwriteGetLocale,
  toLocale
} from './paraglide/runtime.js';

function setting() {
  try {
    return toLocale(localStorage.getItem(localStorageKey));
  } catch {
    // Storage access can be denied.
    return undefined;
  }
}

// Paraglide's own lookup stores whatever it finds first, which would turn the
// browser's language into a setting and ignore the browser from then on. Only
// `setLocale` may store one.
overwriteGetLocale(() => setting() ?? extractLocaleFromNavigator() ?? baseLocale);

/** Drops the setting, so that the next page load follows the browser again. */
export function clearLocale() {
  try {
    localStorage.removeItem(localStorageKey);
  } catch {
    // Storage access can be denied.
  }
}

export { baseLocale, getLocale, locales, setLocale, toLocale } from './paraglide/runtime.js';

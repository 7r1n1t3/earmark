import { existsSync, readdirSync, readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { baseLocale, locales } from './paraglide/runtime.js';

const codes = ['en', 'de', 'fr', 'es', 'it', 'pt', 'nl'] as const;
const dir = new URL('../../messages/', import.meta.url);

type Messages = Record<string, unknown>;

function read(code: string): Messages {
  const { $schema, ...messages } = JSON.parse(readFileSync(new URL(`${code}.json`, dir), 'utf8'));
  return messages;
}

/** Every `{name}` in a message, including those in all of its plural variants. */
function placeholders(value: unknown): string[] {
  const texts: string[] = [];
  const collect = (node: unknown) => {
    if (typeof node === 'string') texts.push(node);
    else if (Array.isArray(node)) node.forEach(collect);
    // `declarations` and `selectors` hold no braces, only `match` has text.
    else if (node && typeof node === 'object') Object.values(node).forEach(collect);
  };
  collect(value);
  const names = texts.flatMap((text) => [...text.matchAll(/\{([^{}]*)\}/g)].map((hit) => hit[1]));
  return [...new Set(names)].sort();
}

/** Where a locale differs from `en`. */
function problems(en: Messages, other: Messages): string[] {
  const found: string[] = [];
  for (const key of Object.keys(en)) {
    if (!(key in other)) found.push(`missing ${key}`);
    else if (String(placeholders(other[key])) !== String(placeholders(en[key])))
      found.push(`placeholders of ${key}`);
  }
  for (const key of Object.keys(other)) {
    if (!(key in en)) found.push(`extra ${key}`);
  }
  return found;
}

describe('message files', () => {
  it('exist for the seven locales of the design, and no others', () => {
    for (const code of codes) expect(existsSync(new URL(`${code}.json`, dir)), code).toBe(true);
    expect(readdirSync(dir).sort()).toEqual(codes.map((code) => `${code}.json`).sort());
    expect([...locales].sort()).toEqual([...codes].sort());
    expect(baseLocale).toBe('en');
  });

  it.each(codes)('%s has the keys and placeholders of en', (code) => {
    expect(problems(read('en'), read(code))).toEqual([]);
  });

  it('are compared by key and by placeholder, plural variants included', () => {
    const plural = (one: string, other: string) => [
      { match: { 'n=one': one, 'n=other': other } }
    ];
    const en = { a: 'Hi {name}', b: plural('{count} song', '{count} songs'), c: 'x' };
    const other = { a: 'Hallo {nom}', b: plural('ein Lied', '{count} Lieder'), d: 'x' };
    expect(problems(en, other)).toEqual(['placeholders of a', 'missing c', 'extra d']);
  });
});

describe('the language', () => {
  afterEach(() => vi.unstubAllGlobals());

  function browser(languages: string[]) {
    const stored = new Map<string, string>();
    const reload = vi.fn();
    vi.stubGlobal('window', { location: { reload, href: 'http://localhost/' } });
    vi.stubGlobal('navigator', { languages });
    vi.stubGlobal('localStorage', {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => stored.set(key, value),
      removeItem: (key: string) => stored.delete(key)
    });
    return { reload };
  }

  /** The modules as a newly loaded page has them. */
  async function page() {
    vi.resetModules();
    const { clearLocale, getLocale, setLocale } = await import('./i18n');
    const { m } = await import('./paraglide/messages.js');
    return { clearLocale, getLocale, setLocale, m };
  }

  it('follows the browser before a setting is made', async () => {
    browser(['de-AT', 'en']);
    const { getLocale, m } = await page();
    expect(getLocale()).toBe('de');
    expect(m.app_name()).toBe('Musikbibliothek');
  });

  it('keeps following the browser on later visits', async () => {
    browser(['de']);
    expect((await page()).getLocale()).toBe('de');
    vi.stubGlobal('navigator', { languages: ['nl'] });
    expect((await page()).getLocale()).toBe('nl');
  });

  it('is English when the browser asks for none of ours', async () => {
    browser(['ja']);
    expect((await page()).getLocale()).toBe('en');
  });

  it('follows the setting over the browser, also on later visits', async () => {
    const { reload } = browser(['de']);
    (await page()).setLocale('fr');
    expect(reload).toHaveBeenCalled();
    const { getLocale, m } = await page();
    expect(getLocale()).toBe('fr');
    expect(m.app_name()).toBe('Bibliothèque musicale');
  });

  it('follows the browser again once the setting is dropped', async () => {
    browser(['de']);
    (await page()).setLocale('fr');
    (await page()).clearLocale();
    expect((await page()).getLocale()).toBe('de');
  });

  it('follows the browser when storage is not allowed', async () => {
    browser(['it']);
    vi.stubGlobal('localStorage', {
      getItem: () => {
        throw new Error('denied');
      }
    });
    expect((await page()).getLocale()).toBe('it');
  });
});

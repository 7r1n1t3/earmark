import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { clearReturn, rememberReturn, takeReturn } from './return';

describe('the return target', () => {
  beforeEach(() => {
    const stored = new Map<string, string>();
    vi.stubGlobal('location', { origin: 'https://music.example.com' });
    vi.stubGlobal('sessionStorage', {
      getItem: (key: string) => stored.get(key) ?? null,
      setItem: (key: string, value: string) => stored.set(key, value),
      removeItem: (key: string) => stored.delete(key)
    });
  });
  afterEach(() => vi.unstubAllGlobals());

  it('is kept until it is taken, once', () => {
    rememberReturn('/share/abc');
    expect(takeReturn()).toBe('/share/abc');
    expect(takeReturn()).toBeNull();
  });

  it.each([
    'https://evil.example/',
    '//evil.example/x',
    '/\\evil.example',
    '/\t/evil.example',
    'javascript:alert(1)',
    'share/abc',
    '/..//evil.example',
    '/.//evil.example',
    ''
  ])('is never another site: %j', (target) => {
    rememberReturn(target);
    expect(takeReturn()).toBeNull();
  });

  it('is checked again when it is taken', () => {
    sessionStorage.setItem('return_to', '//evil.example');
    expect(takeReturn()).toBeNull();
  });

  it('can be dropped', () => {
    rememberReturn('/settings');
    clearReturn();
    expect(takeReturn()).toBeNull();
  });

  it('is nothing where storage is not allowed', () => {
    const denied = () => {
      throw new Error('denied');
    };
    vi.stubGlobal('sessionStorage', { getItem: denied, setItem: denied, removeItem: denied });
    rememberReturn('/settings');
    expect(takeReturn()).toBeNull();
    clearReturn();
  });
});

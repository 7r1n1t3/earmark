import { afterEach, describe, expect, it, vi } from 'vitest';
import { api, ApiError, onSignedOut } from './client';

function answer(status: number, body?: string) {
  const fetch = vi.fn(async () => new Response(body ?? null, { status }));
  vi.stubGlobal('fetch', fetch);
  return fetch;
}

async function codeOf(promise: Promise<unknown>): Promise<string> {
  const error = await promise.then(
    () => undefined,
    (error: unknown) => error
  );
  expect(error).toBeInstanceOf(ApiError);
  return (error as ApiError).code;
}

describe('api', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('sends JSON to /api and returns the answer', async () => {
    const fetch = answer(200, '{"next":"totp"}');
    await expect(api('POST', '/auth/login', { email: 'a@x.com' })).resolves.toEqual({
      next: 'totp'
    });
    expect(fetch).toHaveBeenCalledWith('/api/auth/login', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: '{"email":"a@x.com"}'
    });
  });

  it('sends no body and no content type without one', async () => {
    const fetch = answer(204);
    await expect(api('POST', '/auth/logout')).resolves.toBeUndefined();
    expect(fetch).toHaveBeenCalledWith('/api/auth/logout', { method: 'POST' });
  });

  it('takes an empty 200 as no answer', async () => {
    answer(200);
    await expect(api('POST', '/auth/reset', { email: 'a@x.com' })).resolves.toBeUndefined();
  });

  it('throws the code of an error', async () => {
    answer(401, '{"code":"bad_credentials"}');
    expect(await codeOf(api('POST', '/auth/login', {}))).toBe('bad_credentials');
  });

  it('reports an error without a code as internal', async () => {
    answer(500);
    expect(await codeOf(api('GET', '/me'))).toBe('internal');
    answer(502, '<html>Bad gateway</html>');
    expect(await codeOf(api('GET', '/me'))).toBe('internal');
  });

  it('reports a failed connection as network', async () => {
    vi.stubGlobal('fetch', async () => {
      throw new TypeError('offline');
    });
    expect(await codeOf(api('GET', '/me'))).toBe('network');
  });

  it('tells of a lost session, and only of that', async () => {
    const act = vi.fn();
    onSignedOut(act);
    answer(401, '{"code":"bad_credentials"}');
    await codeOf(api('POST', '/auth/login', {}));
    expect(act).not.toHaveBeenCalled();
    answer(401, '{"code":"not_signed_in"}');
    await codeOf(api('GET', '/groups'));
    expect(act).toHaveBeenCalledOnce();
    onSignedOut(() => {});
  });
});

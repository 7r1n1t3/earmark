import { afterEach, describe, expect, it, vi } from 'vitest';
import { uploadFile, UploadFailed } from './upload';

type Step = [string, number | 'drop', unknown?];

/** A server that answers as told, and notes what it was asked. */
function server(steps: Step[]) {
  const asked: string[] = [];
  vi.stubGlobal('fetch', async (url: string, init: RequestInit) => {
    const offset = (init.headers as Record<string, string> | undefined)?.['upload-offset'];
    const body = init.body instanceof Blob ? ` ${init.body.size}` : '';
    asked.push(`${init.method} ${url}${offset === undefined ? '' : ` @${offset}`}${body}`);
    const [method, status, answer] = steps.shift()!;
    expect(init.method).toBe(method);
    if (status === 'drop') throw new TypeError('connection lost');
    return new Response(answer === undefined ? '' : JSON.stringify(answer), { status });
  });
  return { asked, steps };
}

const file = () => new File([new Uint8Array(10)], 'a.wav');
const send = (options = {}) => uploadFile('g', file(), { chunk: 4, pause: 0, ...options });
const created: Step = ['POST', 201, { id: 'u' }];

afterEach(() => vi.unstubAllGlobals());

describe('an upload', () => {
  it('goes in chunks until the item is made', async () => {
    const { asked } = server([
      created,
      ['PATCH', 200, { received: 4 }],
      ['PATCH', 200, { received: 8 }],
      ['PATCH', 201, { id: 'item' }]
    ]);
    const progress: number[] = [];
    await send({ onProgress: (sent: number) => progress.push(sent) });
    expect(asked).toEqual([
      'POST /api/groups/g/uploads',
      'PATCH /api/uploads/u @0 4',
      'PATCH /api/uploads/u @4 4',
      'PATCH /api/uploads/u @8 2'
    ]);
    expect(progress).toEqual([0, 4, 8, 10]);
  });

  it('asks where to go on after a dropped connection', async () => {
    const { asked } = server([
      created,
      ['PATCH', 'drop'],
      ['GET', 200, { received: 6 }],
      ['PATCH', 201, { id: 'item' }]
    ]);
    await send();
    expect(asked.slice(2)).toEqual(['GET /api/uploads/u', 'PATCH /api/uploads/u @6 4']);
  });

  it('continues from the offset the server names', async () => {
    const { asked } = server([
      created,
      ['PATCH', 409, { code: 'offset_mismatch', received: 8 }],
      ['PATCH', 201, { id: 'item' }]
    ]);
    await send();
    expect(asked[2]).toBe('PATCH /api/uploads/u @8 2');
  });

  it('waits while the upload is busy', async () => {
    const { asked } = server([
      created,
      ['PATCH', 409, { code: 'upload_busy' }],
      ['GET', 200, { received: 4 }],
      ['PATCH', 200, { received: 8 }],
      ['PATCH', 201, { id: 'item' }]
    ]);
    await send();
    expect(asked[3]).toBe('PATCH /api/uploads/u @4 4');
  });

  it('retries the last step while the storage is away', async () => {
    const { asked } = server([
      created,
      ['PATCH', 409, { code: 'offset_mismatch', received: 8 }],
      ['PATCH', 503, { code: 'storage_unavailable' }],
      ['GET', 200, { received: 10 }],
      ['PATCH', 201, { id: 'item' }]
    ]);
    await send();
    expect(asked.at(-1)).toBe('PATCH /api/uploads/u @10 0');
  });

  it('gives up after several failures, and can be taken up again', async () => {
    const drops: Step[] = [];
    for (let i = 0; i < 5; i++) drops.push(['PATCH', 'drop'], ['GET', 200, { received: 4 }]);
    server([created, ...drops.slice(0, -1)]);
    const failed = await send().then(
      () => null,
      (thrown) => thrown as UploadFailed
    );
    expect(failed).toBeInstanceOf(UploadFailed);
    expect([failed!.code, failed!.upload]).toEqual(['network', 'u']);

    const { asked } = server([
      ['GET', 200, { received: 8 }],
      ['PATCH', 201, { id: 'item' }]
    ]);
    await send({ upload: 'u' });
    expect(asked).toEqual(['GET /api/uploads/u', 'PATCH /api/uploads/u @8 2']);
  });

  it('counts a missing upload after the last chunk as stored', async () => {
    server([
      created,
      ['PATCH', 409, { code: 'offset_mismatch', received: 8 }],
      ['PATCH', 'drop'],
      ['GET', 404, { code: 'not_found' }]
    ]);
    await expect(send()).resolves.toBeUndefined();
  });

  it('does not try again what cannot work', async () => {
    server([created, ['PATCH', 415, { code: 'unsupported_audio' }]]);
    await expect(send()).rejects.toMatchObject({ code: 'unsupported_audio', upload: null });
    server([['POST', 413, { code: 'file_too_large' }]]);
    await expect(send()).rejects.toMatchObject({ code: 'file_too_large', upload: null });
  });

  const last: Step[] = [created, ['PATCH', 409, { code: 'offset_mismatch', received: 8 }]];
  const failing = () =>
    send().then(
      () => null,
      (thrown) => thrown as UploadFailed
    );

  it('counts a 404 as stored after a gateway timeout on the last chunk', async () => {
    server([...last, ['PATCH', 504], ['GET', 404, { code: 'not_found' }]]);
    await expect(send()).resolves.toBeUndefined();
  });

  it('remembers over a retry that the last chunk was sent', async () => {
    const unreachable: Step[] = Array(4).fill(['GET', 'drop']);
    server([...last, ['PATCH', 504], ...unreachable]);
    const failed = await failing();
    expect([failed!.upload, failed!.sent]).toEqual(['u', true]);

    server([['GET', 404, { code: 'not_found' }]]);
    await expect(send({ upload: failed!.upload, sent: failed!.sent })).resolves.toBeUndefined();
  });

  it('does not take a 404 for success while the last chunk was never sent', async () => {
    server([['GET', 404, { code: 'not_found' }]]);
    await expect(send({ upload: 'u' })).rejects.toMatchObject({ code: 'not_found', upload: null });
  });

  it('nor after the server said that it did not store the file', async () => {
    const away: Step[] = [
      ['PATCH', 503, { code: 'storage_unavailable' }],
      ['GET', 404, { code: 'not_found' }]
    ];
    server([...last, ...away]);
    await expect(send()).rejects.toMatchObject({ code: 'not_found' });
  });

  it('waits for as long as the server is busy storing', async () => {
    const busy: Step[] = [];
    for (let i = 0; i < 20; i++) {
      busy.push(['PATCH', 409, { code: 'upload_busy' }], ['GET', 200, { received: 10 }]);
    }
    const { steps } = server([...last, ...busy, ['PATCH', 404, { code: 'not_found' }]]);
    await expect(send()).resolves.toBeUndefined();
    expect(steps).toEqual([]);
  });
});

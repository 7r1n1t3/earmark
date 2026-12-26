// The browser's side of the resumable upload: see server/src/api/uploads.rs.
import { ApiError, errorCode, fail } from '$lib/api/client';

const CHUNK = 8 * 1024 * 1024;
/** Attempts in a row that bring nothing before the upload is given up. */
const ATTEMPTS = 5;
/** Storing a large file takes a while: how often it is asked after, and how far apart. */
const BUSY_ATTEMPTS = 120;
const BUSY_PAUSE = 15_000;

/**
 * `upload` is what to take up again, or null if a retry could not work. `sent`
 * says that the last chunk went out and nothing has said what became of it.
 */
export class UploadFailed extends ApiError {
  constructor(
    code: string,
    readonly upload: string | null,
    readonly sent = false
  ) {
    super(code);
  }
}

interface Options {
  /** An upload that failed earlier. */
  upload?: string | null;
  /** Its `UploadFailed.sent`. */
  sent?: boolean;
  onProgress?: (sent: number, size: number) => void;
  chunk?: number;
  /** Milliseconds before the second attempt; each further one waits longer. */
  pause?: number;
}

interface Answer {
  status: number;
  body: { id?: string; received?: number; code?: string } | undefined;
}

async function request(method: string, url: string, init: RequestInit = {}): Promise<Answer> {
  try {
    const response = await fetch(url, { method, ...init });
    const text = await response.text();
    let body: Answer['body'];
    try {
      body = text ? JSON.parse(text) : undefined;
    } catch {
      body = undefined;
    }
    return { status: response.status, body };
  } catch {
    return { status: 0, body: { code: 'network' } };
  }
}

/** Codes after which trying the same upload again can still work. */
const passing = ['network', 'internal', 'storage_unavailable', 'upload_busy', 'offset_mismatch'];

/** Puts the file into the group as a new item, resuming as often as it takes. */
export async function uploadFile(group: string, file: File, options: Options = {}): Promise<void> {
  const { chunk = CHUNK, pause = 1000, onProgress } = options;
  let id = options.upload ?? null;

  const refused = (answer: Answer): UploadFailed => {
    const error = fail(answer.body?.code ?? 'internal', answer.body);
    const again = passing.includes(error.code) ? id : null;
    return new UploadFailed(error.code, again, again !== null && finishing);
  };

  if (id === null) {
    const answer = await request('POST', `/api/groups/${group}/uploads`, {
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ filename: file.name, size: file.size })
    });
    if (answer.status !== 201) {
      throw new UploadFailed(errorCode(fail(answer.body?.code ?? 'internal')), null);
    }
    id = answer.body!.id!;
  }

  const url = `/api/uploads/${id}`;
  let offset = 0;
  // Where the server is, unless the last answer said.
  let unknown = options.upload != null;
  let failures = 0;
  let busy = 0;
  // Once the last chunk is out, an upload that is gone has become the item.
  let finishing = options.sent ?? false;
  let failure: Answer = { status: 0, body: { code: 'network' } };

  while (failures < ATTEMPTS) {
    if (unknown) {
      const state = await request('GET', url);
      if (state.status === 200) {
        offset = state.body!.received!;
        unknown = false;
      } else if (state.status === 404 && finishing) {
        // The item was made and the answer lost.
        return;
      } else {
        failure = state;
        if (state.status !== 0 && state.status < 500) throw refused(state);
        failures++;
        await wait(pause * failures);
        continue;
      }
    }
    onProgress?.(offset, file.size);
    const body = file.slice(offset, offset + chunk);
    const last = offset + body.size >= file.size;
    const answer = await request('PATCH', url, {
      headers: { 'upload-offset': String(offset) },
      body
    });
    if (answer.status === 201) {
      onProgress?.(file.size, file.size);
      return;
    }
    if (answer.status === 200) {
      offset = answer.body!.received!;
      failures = 0;
      finishing = false;
      continue;
    }
    if (answer.status === 409 && answer.body?.code === 'offset_mismatch') {
      offset = answer.body.received!;
      finishing &&= offset >= file.size;
      failures++;
      failure = answer;
      continue;
    }
    if (answer.status === 404 && finishing) return;
    failure = answer;
    const code = answer.body?.code ?? 'internal';
    if (!passing.includes(code) && answer.status < 500) throw refused(answer);
    // This one answer says that the file is not stored. Any other failure of
    // the last chunk leaves it open: it may have arrived.
    if (code === 'storage_unavailable') finishing = false;
    else finishing ||= last;
    unknown = true;
    if (code === 'upload_busy' && finishing && busy < BUSY_ATTEMPTS) {
      busy++;
      await wait(Math.min(pause * busy, BUSY_PAUSE));
    } else {
      failures++;
      await wait(pause * failures);
    }
  }
  throw refused(failure);
}

function wait(ms: number) {
  return new Promise((done) => setTimeout(done, ms));
}

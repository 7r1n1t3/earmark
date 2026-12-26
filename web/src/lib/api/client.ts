/** A failed call. `code` is what `errorText` translates. */
export class ApiError extends Error {
  constructor(
    readonly code: string,
    /** The body of the answer, for the codes that say more. */
    readonly body?: unknown
  ) {
    super(code);
    this.name = 'ApiError';
  }
}

/** The code of whatever was thrown. */
export function errorCode(error: unknown): string {
  return error instanceof ApiError ? error.code : 'unknown';
}

/**
 * Calls the server. `path` is what follows `/api`, as in `/me`. An answer
 * without a body resolves to `undefined`, so ask for `void` there.
 */
export async function api<T>(method: string, path: string, body?: unknown): Promise<T> {
  let status: number;
  let text: string;
  try {
    const response = await fetch(`/api${path}`, {
      method,
      ...(body === undefined
        ? {}
        : { headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) })
    });
    status = response.status;
    text = await response.text();
  } catch {
    throw new ApiError('network');
  }
  let answer: unknown;
  try {
    answer = text ? JSON.parse(text) : undefined;
  } catch {
    throw new ApiError('internal');
  }
  if (status >= 200 && status < 300) return answer as T;
  const code = (answer as { code?: unknown } | undefined)?.code;
  throw new ApiError(typeof code === 'string' ? code : 'internal', answer);
}

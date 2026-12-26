import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { m } from '../paraglide/messages.js';
import { errorText } from './errors';

const server = fileURLToPath(new URL('../../../../server/src/', import.meta.url));

function sources(): string {
  return readdirSync(server, { recursive: true, encoding: 'utf8' })
    .filter((file) => file.endsWith('.rs') && !file.startsWith('bin'))
    .map((file) => readFileSync(join(server, file), 'utf8'))
    .join('\n');
}

/** How the server writes an error code, with the code as the first group. */
const forms = [
  // AppError(StatusCode::NOT_FOUND, "not_found"), also over several lines.
  /AppError\(\s*[\w:]+,\s*"(\w+)"/g,
  // The closures that take the code.
  /\b(?:invalid|refused)\(\s*"(\w+)"/g,
  // A body written by hand.
  /"code":\s*"(\w+)"/g
];

function serverCodes(text: string): string[] {
  const codes = forms.flatMap((form) => [...text.matchAll(form)].map((hit) => hit[1]));
  return [...new Set(codes)].sort();
}

const known = m as unknown as Record<string, unknown>;

describe('error codes', () => {
  const text = sources();

  it('are all found in the server, however they are written', () => {
    // A code passed some other way would escape the scan: a new form has to be
    // added to `forms` and here.
    const passed = [...text.matchAll(/AppError\(\s*[\w:]+,\s*([^"\s][^,)]*)/g)]
      .map((hit) => hit[1])
      // The declaration of the type, the body's field and the closures.
      .filter((argument) => !["&'static str", 'code'].includes(argument));
    expect(passed).toEqual([]);
    const closures = [...text.matchAll(/let (\w+) = \|code\|/g)].map((hit) => hit[1]);
    expect(closures.filter((name) => !['invalid', 'refused'].includes(name))).toEqual([]);
    expect(serverCodes(text)).toEqual(
      expect.arrayContaining([
        'bad_credentials',
        'invalid_name',
        'offset_mismatch',
        'unsupported_audio',
        'wrong_password',
        'google_in_use',
        'internal'
      ])
    );
  });

  it('each have a message', () => {
    const missing = serverCodes(text).filter((code) => !(`error_${code}` in known));
    expect(missing).toEqual([]);
  });

  it('are translated, with a general message for any other', () => {
    expect(errorText('bad_credentials')).toBe(m.error_bad_credentials());
    expect(errorText('network')).toBe(m.error_network());
    expect(errorText('no_such_code')).toBe(m.error_unknown());
    expect(errorText('constructor')).toBe(m.error_unknown());
  });
});

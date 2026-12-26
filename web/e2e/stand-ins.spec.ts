import { blocked, expect, test } from './fixtures';

/** Asks for an address that is not on this machine. */
const ask = (url: string) =>
  fetch(url, { mode: 'no-cors' }).then(
    () => 'answered',
    () => 'refused'
  );

test('no page reaches anything outside this machine', async ({ page, browser }) => {
  const made = await (await browser.newContext()).newPage();
  const own = await browser.newPage();
  for (const [index, each] of [page, made, own].entries()) {
    const url = `https://outside.invalid/${index}`;
    await each.goto('/login');
    expect(await each.evaluate(ask, url)).toBe('refused');
    // Refused by the tests, not merely unreachable.
    expect(blocked).toContain(url);
  }
  await made.context().close();
  await own.close();
});

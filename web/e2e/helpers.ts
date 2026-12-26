import { createHmac } from 'node:crypto';
import { expect, type APIRequestContext, type Page } from '@playwright/test';

/** Where the server's stand-ins answer: see `server/src/bin/e2e-server.rs`. */
export const STAND_INS = 'http://127.0.0.1:8766';
export const ADMIN = { email: 'admin@e2e.test', password: 'correct horse battery' };
export const PASSWORD = 'correct horse battery';

const BASE32 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';

function totp(secret: string, step: number): string {
  const bits = [...secret].map((c) => BASE32.indexOf(c).toString(2).padStart(5, '0')).join('');
  const key = Buffer.from(bits.match(/.{8}/g)!.map((byte) => parseInt(byte, 2)));
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(step));
  const hash = createHmac('sha1', key).update(counter).digest();
  const number = hash.readUInt32BE(hash[hash.length - 1] & 15) & 0x7fffffff;
  return String(number % 1_000_000).padStart(6, '0');
}

/** An authenticator app. The server takes each step's code only once. */
export class Authenticator {
  private used = 0;

  constructor(private secret: string) {}

  async code(): Promise<string> {
    const step = Math.max(Math.floor(Date.now() / 30_000), this.used + 1);
    // The server takes one step ahead of its clock.
    const wait = (step - 1) * 30_000 - Date.now();
    if (wait > 0) await new Promise((done) => setTimeout(done, wait + 500));
    this.used = step;
    return totp(this.secret, step);
  }
}

export async function addUser(request: APIRequestContext, email: string, name: string) {
  const response = await request.post(`${STAND_INS}/users`, {
    data: { email, name, password: PASSWORD }
  });
  expect(response.ok()).toBe(true);
}

/** Who Google will say signs in next. */
export async function atGoogle(request: APIRequestContext, email: string, name: string) {
  const response = await request.post(`${STAND_INS}/google/next`, {
    data: { sub: `google-${email}`, email, name }
  });
  expect(response.ok()).toBe(true);
}

/** The link in the newest mail to `to` that leads to `page`. */
export async function mailedLink(request: APIRequestContext, to: string, page: string) {
  let link: string | undefined;
  await expect
    .poll(
      async () => {
        const mails: { to: string; body: string }[] = await (
          await request.get(`${STAND_INS}/mail`)
        ).json();
        const pattern = new RegExp(`http://[^\\s]+/${page}/[^\\s]+`);
        link = mails.filter((mail) => mail.to === to).at(-1)?.body.match(pattern)?.[0];
        return link;
      },
      { timeout: 15_000 }
    )
    .toBeTruthy();
  return link!;
}

export async function givePassword(page: Page, email: string, password = PASSWORD) {
  await page.getByLabel('Email').fill(email);
  await page.getByLabel('Password', { exact: true }).fill(password);
  await page.getByRole('button', { name: 'Sign in', exact: true }).click();
}

export async function giveCode(page: Page, authenticator: Authenticator) {
  await expect(page).toHaveURL('/totp');
  await page.getByLabel('Code', { exact: true }).fill(await authenticator.code());
  await page.getByRole('button', { name: 'Confirm' }).click();
}

/** Inter is the only font: nothing on screen may fall back to another. */
export async function expectOnlyInter(page: Page) {
  const others = await page.locator('body *').evaluateAll((elements) =>
    elements
      .filter((element) => !['SCRIPT', 'STYLE'].includes(element.tagName))
      .map((element) => `${element.tagName}: ${getComputedStyle(element).fontFamily}`)
      .filter((entry) => !entry.includes(': "Inter Variable"'))
  );
  expect(others).toEqual([]);
}

/** Enrols an authenticator where the page asks for one, and passes its codes. */
export async function enrol(page: Page) {
  await expect(page.getByRole('img', { name: 'QR code' })).toBeVisible();
  await expectOnlyInter(page);
  const secret = (await page.getByTestId('totp-secret').innerText()).replace(/\s/g, '');
  const authenticator = new Authenticator(secret);
  await page.getByLabel('Code', { exact: true }).fill(await authenticator.code());
  await page.getByRole('button', { name: 'Confirm' }).click();
  const codes = page.getByTestId('recovery-codes').getByRole('listitem');
  await expect(codes).toHaveCount(10);
  await expectOnlyInter(page);
  const recovery = await codes.allInnerTexts();
  await page.getByRole('button', { name: 'I have saved the codes' }).click();
  return { authenticator, recovery };
}

/** Signs a new account in for the first time, and returns its authenticator. */
export async function firstSignIn(page: Page, email: string) {
  await page.goto('/login');
  await givePassword(page, email);
  await expect(page).toHaveURL('/enroll');
  const enrolled = await enrol(page);
  await expect(page).toHaveURL('/');
  return enrolled;
}

export async function signOut(page: Page) {
  await page.getByRole('button', { name: 'Sign out' }).click();
  await expect(page).toHaveURL('/login');
}

/** A call the page itself makes, with its cookies and origin. */
export async function call<T>(page: Page, path: string, body: unknown): Promise<T> {
  return page.evaluate(
    async ([path, body]) => {
      const response = await fetch(`/api${path}`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: body as string
      });
      if (!response.ok) throw new Error(`${path}: ${response.status}`);
      return response.json();
    },
    [path, JSON.stringify(body)]
  );
}

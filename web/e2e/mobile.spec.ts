// The app on a phone: 390 x 844, in German, which has the longest strings.
import { readFileSync } from 'node:fs';
import type { BrowserContextOptions, Locator, Page } from '@playwright/test';
import { expect, test } from './fixtures';
import { addUser, Authenticator, expectOnlyInter, PASSWORD } from './helpers';

const WIDTH = 390;
const HEIGHT = 844;
const PHONE: BrowserContextOptions = {
  viewport: { width: WIDTH, height: HEIGHT },
  isMobile: true,
  hasTouch: true,
  deviceScaleFactor: 3,
  locale: 'de-DE'
};

const de: Record<string, string> = JSON.parse(
  readFileSync(new URL('../messages/de.json', import.meta.url), 'utf8')
);
function t(key: string, values: Record<string, string> = {}) {
  return de[key].replace(/\{(\w+)\}/g, (_, name) => values[name]);
}

const OWNER = { email: 'mona@e2e.test', name: 'Maximiliane Donaudampfschifffahrtsgesellschaft' };
const FRIEND = { email: 'fritz@e2e.test', name: 'Friedrich Wilhelm von Hohenzollern' };
const GROUP = 'Regentagsnachmittagsbegleitmusiksammlung';
const SUBGROUP = 'Klavierkonzerte und Kammermusik für lange Winterabende';
const TRACK = 'Donauwellenwalzerzugabenmitschnitt';

/** Two minutes of a mono 16-bit tone. */
function wav(seconds: number, rate = 22_050): Buffer {
  const samples = seconds * rate;
  const data = Buffer.alloc(44 + samples * 2);
  data.write('RIFF', 0);
  data.writeUInt32LE(36 + samples * 2, 4);
  data.write('WAVEfmt ', 8);
  data.writeUInt32LE(16, 16);
  data.writeUInt16LE(1, 20);
  data.writeUInt16LE(1, 22);
  data.writeUInt32LE(rate, 24);
  data.writeUInt32LE(rate * 2, 28);
  data.writeUInt16LE(2, 32);
  data.writeUInt16LE(16, 34);
  data.write('data', 36);
  data.writeUInt32LE(samples * 2, 40);
  for (let i = 0; i < samples; i++) {
    const loud = (i / samples) * 12_000 + 500;
    data.writeInt16LE(Math.round(Math.sin((i / rate) * 440 * 2 * Math.PI) * loud), 44 + i * 2);
  }
  return data;
}

const main = (page: Page) => page.getByRole('main');
const dialog = (page: Page) => page.getByRole('dialog').last();
const player = (page: Page) => page.getByRole('contentinfo', { name: t('player') });
const button = (scope: Page | Locator, name: string) =>
  scope.getByRole('button', { name, exact: true });
const item = (page: Page, title: string) => page.getByRole('article', { name: title });

/** Saves a picture for the report, if a folder for them is named. */
async function picture(page: Page, name: string) {
  const folder = process.env.SCREENSHOTS;
  if (folder) await page.screenshot({ path: `${folder}/${name}.png`, scale: 'css' });
}

/**
 * Nothing is wider than the phone, neither the page nor anything that scrolls
 * or spills inside it, and what is there to be tapped can be.
 */
async function expectFits(page: Page, where: string) {
  const wrong = await page.evaluate((width) => {
    const found: string[] = [];
    const describe = (element: Element) =>
      `${element.tagName}.${element.className} "${element.textContent!.trim().slice(0, 40)}"`;
    if (document.documentElement.scrollWidth > width) {
      found.push(`the page is ${document.documentElement.scrollWidth} wide`);
    }
    const modal = document.querySelector('dialog:modal');
    for (const element of document.querySelectorAll<HTMLElement>('body *')) {
      const box = element.getBoundingClientRect();
      if (!box.width || !box.height || !element.checkVisibility()) continue;
      // SvelteKit's, for screen readers: one pixel, out of sight.
      if (element.id === 'svelte-announcer') continue;
      const style = getComputedStyle(element);
      if (box.right > width + 0.5 || box.left < -0.5) {
        // Cut off on purpose, as a long name with an ellipsis is.
        let cut = element.parentElement;
        while (cut && getComputedStyle(cut).textOverflow !== 'ellipsis') cut = cut.parentElement;
        if (!cut) found.push(`outside: ${describe(element)}`);
      }
      const scrolls = ['auto', 'scroll'].includes(style.overflowX);
      const holds = element.matches('button, .button, label, p, h1, h2, a, li, span, div');
      const clips = style.textOverflow === 'ellipsis';
      if (
        !element.matches('input, textarea') &&
        !clips &&
        element.clientWidth > 0 &&
        element.scrollWidth > element.clientWidth + 1 &&
        (scrolls || holds)
      ) {
        found.push(`wider than itself: ${describe(element)}`);
      }
      // Under an open dialog nothing can be tapped.
      if (modal && !modal.contains(element)) continue;
      const tapped =
        'a[href], button, select, textarea, [role=slider], label.check,' +
        'input:not([type=checkbox], [type=radio])';
      if (element.matches(tapped) && (box.height < 43.5 || box.width < 43.5)) {
        found.push(`small: ${describe(element)} ${box.width}x${box.height}`);
      }
    }
    return found;
  }, WIDTH);
  expect(wrong, where).toEqual([]);
}

async function signInGerman(page: Page, email: string) {
  await page.getByLabel(t('email')).fill(email);
  await page.getByLabel(t('password'), { exact: true }).fill(PASSWORD);
  await button(page, t('sign_in')).click();
}

/** The first sign-in of a new account, whose language then is German. */
async function firstSignInGerman(page: Page, email: string, look = false) {
  await page.goto('/login');
  await signInGerman(page, email);
  await expect(page).toHaveURL('/enroll');
  await expect(page.getByRole('img', { name: t('qr_code') })).toBeVisible();
  if (look) await expectFits(page, '/enroll');
  const secret = (await page.getByTestId('totp-secret').innerText()).replace(/\s/g, '');
  const authenticator = new Authenticator(secret);
  await page.getByLabel(t('code'), { exact: true }).fill(await authenticator.code());
  await button(page, t('confirm')).click();
  await expect(page.getByTestId('recovery-codes')).toBeVisible();
  if (look) await expectFits(page, 'the recovery codes');
  // A new account's language is English until it says otherwise.
  await page.evaluate(() =>
    fetch('/api/me', {
      method: 'PATCH',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ locale: 'de' })
    })
  );
  await button(page, t('recovery_saved')).click();
  await expect(main(page).getByRole('heading', { level: 1, name: t('library') })).toBeVisible();
  return authenticator;
}

/** Opens the menu, which on a phone holds the groups and the other pages. */
async function menu(page: Page, link: string) {
  await button(page, t('menu')).click();
  // The page beside the menu may link to the same place.
  await page.locator('aside').getByRole('link', { name: link, exact: true }).click();
  await expect(button(page, t('menu'))).toHaveAttribute('aria-expanded', 'false');
}

async function closeDialog(page: Page, name: string) {
  await button(dialog(page), name).click();
  await expect(page.getByRole('dialog')).toHaveCount(0);
}

test('the app can be installed to a home screen', async ({ page, request }) => {
  await page.goto('/login');
  const href = await page.locator('link[rel=manifest]').getAttribute('href');
  expect(href).toBe('/manifest.webmanifest');
  const response = await request.get(href!);
  expect(response.headers()['content-type']).toContain('application/manifest+json');
  const manifest = await response.json();
  expect(manifest).toMatchObject({
    name: 'Music library',
    short_name: 'Music',
    start_url: '/',
    scope: '/',
    display: 'standalone'
  });
  expect(manifest.description).toBeTruthy();
  expect(manifest.background_color).toMatch(/^#[0-9a-f]{6}$/);
  expect(manifest.theme_color).toMatch(/^#[0-9a-f]{6}$/);

  /** The sides of a PNG, from its header. */
  async function png(src: string) {
    const icon = await request.get(src);
    expect(icon.headers()['content-type']).toBe('image/png');
    const bytes = await icon.body();
    return `${bytes.readUInt32BE(16)}x${bytes.readUInt32BE(20)}`;
  }
  const icons: { src: string; sizes: string; purpose?: string }[] = manifest.icons;
  expect(icons.map((icon) => `${icon.sizes} ${icon.purpose ?? 'any'}`).sort()).toEqual([
    '192x192 any',
    '512x512 any',
    '512x512 maskable'
  ]);
  for (const icon of icons) expect(await png(icon.src)).toBe(icon.sizes);
  const ios = await page.locator('link[rel=apple-touch-icon]').getAttribute('href');
  expect(await png(ios!)).toBe('180x180');
  const favicon = await page.locator('link[rel=icon]').getAttribute('href');
  expect((await request.get(favicon!)).headers()['content-type']).toBe('image/svg+xml');
});

test.describe.serial('on a phone', () => {
  test.use(PHONE);

  let phone: Page;
  let friend: Page;
  let authenticator: Authenticator;

  test.beforeAll(async ({ browser, request }) => {
    await addUser(request, OWNER.email, OWNER.name);
    await addUser(request, FRIEND.email, FRIEND.name);
    const context = await browser.newContext(PHONE);
    // Keeps what the app gives the lock screen, to press its buttons.
    await context.addInitScript(() => {
      const handlers: Record<string, MediaSessionActionHandler> = {};
      const lock = { handlers, position: undefined as MediaPositionState | undefined };
      Object.assign(window, { lock });
      const session = navigator.mediaSession;
      const set = session.setActionHandler.bind(session);
      session.setActionHandler = (action, handler) => {
        if (handler) handlers[action] = handler;
        set(action, handler);
      };
      const place = session.setPositionState.bind(session);
      session.setPositionState = (state) => {
        lock.position = state;
        place(state);
      };
    });
    phone = await context.newPage();
  });

  test.afterAll(async () => {
    for (const page of [phone, friend]) await page?.context().close();
  });

  test('the signed-out pages fit', async ({ browser }) => {
    const context = await browser.newContext(PHONE);
    const page = await context.newPage();
    await page.goto('/login');
    await expect(button(page, t('sign_in'))).toBeVisible();
    await expect(page.getByRole('link', { name: t('sign_in_google') })).toBeVisible();
    await expectFits(page, '/login');
    await picture(page, 'login');
    await signInGerman(page, 'niemand@e2e.test');
    await expect(page.getByRole('alert')).toHaveText(t('error_bad_credentials'));
    await expectFits(page, '/login with an error');

    await page.goto('/reset');
    await expectFits(page, '/reset');
    await page.getByLabel(t('email')).fill('niemand@e2e.test');
    await button(page, t('send_link')).click();
    await expect(page.getByText(t('reset_sent'))).toBeVisible();
    await expectFits(page, '/reset, sent');

    await page.goto('/reset/nothing');
    await page.getByLabel(t('new_password')).fill(PASSWORD);
    await button(page, t('set_password')).click();
    await expect(page.getByRole('alert')).toHaveText(t('error_reset_invalid'));
    await expectFits(page, '/reset/[token]');

    await page.goto('/invite/nothing');
    await page.getByLabel(t('your_name')).fill('Niemand');
    await page.getByLabel(t('password'), { exact: true }).fill(PASSWORD);
    await button(page, t('create_account')).click();
    await expect(page.getByRole('alert')).toHaveText(t('error_invite_invalid'));
    await expectFits(page, '/invite/[token]');

    // Signed out, a share link leads to the sign-in.
    await page.goto('/share/nothing');
    await expect(page).toHaveURL('/login');
    await expectFits(page, '/share/[token], signed out');
    await context.close();
  });

  test('setting up an authenticator, and giving a code, fit', async () => {
    authenticator = await firstSignInGerman(phone, OWNER.email, true);
    await expectFits(phone, 'an empty library');
    await button(phone, t('menu')).click();
    await button(phone, t('sign_out')).click();
    await expect(phone).toHaveURL('/login');
    await signInGerman(phone, OWNER.email);
    await expect(phone).toHaveURL('/totp');
    await expectFits(phone, '/totp');
    await phone.getByLabel(t('code'), { exact: true }).fill(await authenticator.code());
    await button(phone, t('confirm')).click();
    await expect(main(phone).getByRole('heading', { level: 1 })).toHaveText(t('library'));
  });

  test('groups are made and changed in dialogs that fit', async () => {
    await button(main(phone), t('new_group')).click();
    await expectFits(phone, 'the new-group dialog');
    await dialog(phone).getByLabel(t('name')).fill(GROUP);
    await dialog(phone).getByLabel(t('description')).fill(`${GROUP}${GROUP} und mehr`);
    await button(dialog(phone), t('save')).click();
    await expect(main(phone).getByRole('heading', { level: 1, name: GROUP })).toBeVisible();

    await button(main(phone), t('new_subgroup')).click();
    await dialog(phone).getByLabel(t('name')).fill(SUBGROUP);
    await expectFits(phone, 'the new-subgroup dialog');
    await button(dialog(phone), t('save')).click();
    await expect(main(phone).getByRole('heading', { level: 1, name: SUBGROUP })).toBeVisible();
    await expectFits(phone, 'an empty subgroup');
    await button(main(phone), t('edit_group')).click();
    await expectFits(phone, 'the edit-group dialog');
    await closeDialog(phone, t('cancel'));
    await button(main(phone), t('delete_group')).click();
    await expectFits(phone, 'the delete-group dialog');
    await closeDialog(phone, t('cancel'));

    await button(phone, t('menu')).click();
    await expect(phone.locator('aside').getByRole('link', { name: GROUP, exact: true })).toBeVisible();
    await expectFits(phone, 'the menu');
    await picture(phone, 'menu');
    await button(phone, t('menu')).click();
    await expect(phone.locator('aside').getByRole('link', { name: GROUP, exact: true })).toBeHidden();
    await menu(phone, GROUP);
  });

  test('items are added in dialogs that fit', async () => {
    await button(main(phone), t('add')).click();
    const add = dialog(phone);
    await expectFits(phone, 'adding albums');
    await add.getByLabel(t('title')).fill('kind of blue');
    await button(add, t('search')).click();
    await expect(add.getByText('Miles Davis · 1959 · Album')).toBeVisible();
    await expectFits(phone, 'the albums found');
    await button(add, t('add')).click();
    await expect(button(add, t('added'))).toBeVisible();
    await button(add, t('tab_songs')).click();
    await expectFits(phone, 'adding songs');
    await button(add, t('tab_custom')).click();
    await expectFits(phone, 'adding an entry');
    await add.getByLabel(t('title')).fill(`${GROUP}${GROUP}`);
    await add.getByLabel(t('artist')).fill(OWNER.name);
    await add.getByLabel(t('your_links')).fill('https://example.com/mix');
    await button(add, t('add_entry')).click();
    await expect(phone.getByRole('dialog')).toHaveCount(0);

    for (const name of [`${TRACK} eins`, `${TRACK} zwei`]) {
      await button(main(phone), t('add')).click();
      await button(dialog(phone), t('tab_files')).click();
      await expectFits(phone, 'adding files');
      await dialog(phone)
        .getByLabel(t('choose_files'))
        .setInputFiles({ name: `${name}.wav`, mimeType: 'audio/wav', buffer: wav(120) });
      await expect(
        item(phone, name).getByRole('slider', { name: t('seek', { title: name }) })
      ).toBeVisible({ timeout: 30_000 });
    }
    await expectFits(phone, 'a group with items');
  });

  test('the player and seeking are within reach, and on the lock screen', async () => {
    const [one, two] = [`${TRACK} eins`, `${TRACK} zwei`];
    await button(item(phone, one), t('play', { title: one })).click();
    const bar = player(phone);
    const seek = bar.getByRole('slider', { name: t('seek', { title: one }) });
    for (const control of [
      button(bar, t('previous')),
      button(bar, t('pause', { title: one })),
      button(bar, t('next')),
      seek,
      bar.getByLabel(t('playback_format'))
    ]) {
      await expect(control).toBeInViewport({ ratio: 1 });
    }
    const box = (await seek.boundingBox())!;
    expect(box.width).toBeGreaterThan(180);
    await seek.tap({ position: { x: box.width / 2, y: box.height / 2 } });
    await expect(bar.getByText(/^1:0\d \/ 2:00$/)).toBeVisible();
    await expectFits(phone, 'a group with the player');
    await picture(phone, 'group');

    const shown = () =>
      phone.evaluate(() => {
        const { metadata, playbackState } = navigator.mediaSession;
        return metadata && { title: metadata.title, artist: metadata.artist, playbackState };
      });
    const position = () =>
      phone.evaluate(
        () => (window as unknown as { lock: { position?: MediaPositionState } }).lock.position
      );
    const press = (action: MediaSessionAction, seekTime?: number) =>
      phone.evaluate(
        ([action, seekTime]) => {
          const { handlers } = (
            window as unknown as {
              lock: { handlers: Record<string, MediaSessionActionHandler> };
            }
          ).lock;
          handlers[action!]({ action: action as MediaSessionAction, seekTime: seekTime as number });
        },
        [action, seekTime] as const
      );

    await expect.poll(shown).toMatchObject({ title: one, playbackState: 'playing' });
    expect((await position())!.duration).toBe(120);
    await press('pause');
    await expect.poll(shown).toMatchObject({ playbackState: 'paused' });
    await expect(button(bar, t('play', { title: one }))).toBeVisible();
    await press('seekto', 30);
    await expect(bar.getByText('0:30 / 2:00')).toBeVisible();
    await expect.poll(async () => Math.round((await position())!.position)).toBe(30);
    await press('play');
    await expect.poll(shown).toMatchObject({ playbackState: 'playing' });
    await bar.getByLabel(t('playback_format')).selectOption('original');
    await expect.poll(shown).toMatchObject({ title: one, playbackState: 'playing' });
    expect((await position())!.position).toBeGreaterThanOrEqual(30);
    await press('nexttrack');
    await expect.poll(shown).toMatchObject({ title: two });
    await press('previoustrack');
    await expect.poll(shown).toMatchObject({ title: one });
    await button(bar, t('pause', { title: one })).click();
  });

  test('the dialogs of an item and of sharing fit', async ({ browser }) => {
    const card = item(phone, `${TRACK} eins`);
    await button(card, t('edit')).click();
    await expectFits(phone, 'editing a file');
    await closeDialog(phone, t('cancel'));
    await button(item(phone, 'Kind of Blue'), t('edit')).click();
    await expectFits(phone, 'editing an entry');
    await closeDialog(phone, t('cancel'));
    await button(card, t('remove')).click();
    await expectFits(phone, 'removing an item');
    await closeDialog(phone, t('cancel'));
    await button(item(phone, 'Kind of Blue'), t('add_note')).click();
    await item(phone, 'Kind of Blue').getByRole('textbox').fill(`${GROUP}${GROUP}`);
    await expectFits(phone, 'a comment');

    await button(main(phone), t('share')).click();
    await dialog(phone).getByLabel(t('expires_optional')).fill('2999-01-31');
    await button(dialog(phone), t('create_link')).click();
    const link = dialog(phone).getByLabel(t('share_link'), { exact: true });
    await expect(link).toBeVisible();
    await button(dialog(phone), t('copy')).click();
    await expectFits(phone, 'the share dialog');
    await picture(phone, 'share-dialog');
    const address = await link.inputValue();
    await closeDialog(phone, t('close'));

    friend = await (await browser.newContext(PHONE)).newPage();
    await firstSignInGerman(friend, FRIEND.email);
    await friend.goto(address);
    await expect(main(friend).getByRole('heading', { level: 1, name: GROUP })).toBeVisible();
    await expectFits(friend, "a reader's group");
    await friend.goto('/');
    await expect(main(friend).getByRole('link', { name: GROUP })).toBeVisible();
    await expectFits(friend, "a reader's library");
    await friend.goto('/share/nothing');
    await expect(friend.getByRole('alert')).toHaveText(t('error_share_invalid'));
    await expectFits(friend, '/share/[token]');

    await button(main(phone), t('members')).click();
    await expect(dialog(phone).getByRole('listitem')).toContainText(FRIEND.name);
    await expectFits(phone, 'the members dialog');
    await button(dialog(phone), t('remove')).click();
    await expectFits(phone, 'removing a member');
    await button(dialog(phone), t('cancel')).click();
    await closeDialog(phone, t('close'));
  });

  test('the trash, the settings and the admin page fit', async () => {
    await button(item(phone, `${TRACK} zwei`), t('remove')).click();
    await button(dialog(phone), t('remove')).click();
    await expect(item(phone, `${TRACK} zwei`)).toHaveCount(0);
    await menu(phone, t('trash'));
    await expect(item(phone, `${TRACK} zwei`)).toBeVisible();
    await expectFits(phone, '/trash');
    await button(main(phone), t('empty_trash')).click();
    await expectFits(phone, 'emptying the trash');
    await closeDialog(phone, t('cancel'));

    await menu(phone, t('settings'));
    await expect(main(phone).getByRole('heading', { name: t('google_account') })).toBeVisible();
    await expectFits(phone, '/settings');
    await expectOnlyInter(phone);

    // Nobody here is an admin: the page is told that this one is.
    await phone.route('**/api/me', async (route) => {
      const response = await route.fetch();
      await route.fulfill({ response, json: { ...(await response.json()), is_admin: true } });
    });
    await phone.goto('/admin');
    await expect(button(main(phone), t('send_invitation'))).toBeVisible();
    await expectFits(phone, '/admin');
    await button(phone, t('menu')).click();
    await expectFits(phone, 'the menu of an admin');
    await phone.unroute('**/api/me');
  });

  test('the library with the player fits, and signing out empties the lock screen', async () => {
    await phone.goto('/');
    await menu(phone, GROUP);
    const one = `${TRACK} eins`;
    await button(item(phone, one), t('play', { title: one })).click();
    await menu(phone, t('library'));
    await expect(main(phone).getByRole('link', { name: GROUP })).toBeVisible();
    await expect(player(phone)).toBeVisible();
    await expectFits(phone, 'the library with the player');
    await picture(phone, 'library');
    await button(phone, t('menu')).click();
    await button(phone, t('sign_out')).click();
    await expect(phone).toHaveURL('/login');
    expect(await phone.evaluate(() => navigator.mediaSession.metadata)).toBeNull();
    await expect(player(phone)).toHaveCount(0);
  });
});

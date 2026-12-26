import type { Locator, Page } from '@playwright/test';
import { blocked, expect, test } from './fixtures';
import { addUser, call, expectOnlyInter, firstSignIn } from './helpers';

/** A mono 16-bit WAV with a tone that swells, so that its waveform has a shape. */
function wav(seconds: number, rate = 44_100): Buffer {
  const samples = Math.round(seconds * rate);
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

const audio = (name: string, seconds: number) => ({
  name,
  mimeType: 'audio/wav',
  buffer: wav(seconds)
});

const item = (page: Page, title: string) => page.getByRole('article', { name: title });
const dialog = (page: Page, name: string) => page.getByRole('dialog', { name });
const player = (page: Page) => page.getByRole('contentinfo', { name: 'Player' });
const main = (page: Page) => page.getByRole('main');

/** Where the player is in its two-minute track, in seconds. */
async function position(page: Page): Promise<number> {
  const text = await player(page).getByText(/ \/ 2:00$/).innerText();
  const [minutes, seconds] = text.split(' /')[0].split(':').map(Number);
  return minutes * 60 + seconds;
}

/** Waits for the player to be further than `from`, and returns where it is. */
async function playsPast(page: Page, from: number): Promise<number> {
  await expect.poll(() => position(page)).toBeGreaterThan(from);
  return position(page);
}

/** To another page, so that the next `openGroup` opens the group anew. */
async function leaveGroup(page: Page) {
  await page.getByRole('link', { name: 'Settings' }).click();
  await expect(main(page).getByRole('heading', { level: 1, name: 'Settings' })).toBeVisible();
}

/** The group's own page, by way of the sidebar. */
async function openGroup(page: Page, name: string) {
  await page.getByRole('navigation', { name: 'Groups' }).getByRole('link', { name }).click();
  await expect(main(page).getByRole('heading', { level: 1, name })).toBeVisible();
}

async function newGroup(page: Page, open: Locator, name: string, description = '') {
  await open.click();
  const form = page.getByRole('dialog');
  await form.getByLabel('Name').fill(name);
  if (description) await form.getByLabel('Description').fill(description);
  await form.getByRole('button', { name: 'Save' }).click();
  await expect(main(page).getByRole('heading', { level: 1, name })).toBeVisible();
}

async function openAdd(page: Page, tab: string) {
  await main(page).getByRole('button', { name: 'Add', exact: true }).click();
  const add = page.getByRole('dialog');
  await add.getByRole('button', { name: tab }).click();
  return add;
}

async function upload(page: Page, file: ReturnType<typeof audio>) {
  const add = await openAdd(page, 'Audio files');
  await add.getByLabel('Choose MP3, FLAC or WAV files.').setInputFiles(file);
}

/** Makes a link for the open group, and returns its address. */
async function shareLink(page: Page, role: 'Reader' | 'Editor') {
  await main(page).getByRole('button', { name: 'Share' }).click();
  const share = dialog(page, 'Share links');
  await share.getByLabel('Role').selectOption({ label: role });
  await share.getByRole('button', { name: 'Create link' }).click();
  const address = await share.getByLabel('Link', { exact: true }).inputValue();
  await share.getByRole('button', { name: 'Close' }).click();
  return address;
}

test.describe.serial('the library', () => {
  let owner: Page;
  let reader: Page;
  let editor: Page;
  let readerLink: string;

  test.beforeAll(async ({ browser, request }) => {
    await addUser(request, 'lena@e2e.test', 'Lena');
    await addUser(request, 'remy@e2e.test', 'Remy');
    await addUser(request, 'eddy@e2e.test', 'Eddy');
    owner = await (await browser.newContext()).newPage();
    await firstSignIn(owner, 'lena@e2e.test');
  });

  test.afterAll(async () => {
    for (const page of [owner, reader, editor]) await page?.context().close();
  });

  test('groups and subgroups are made and edited', async () => {
    await expect(main(owner).getByText('Start with a group')).toBeVisible();
    await newGroup(
      owner,
      main(owner).getByRole('button', { name: 'New group' }),
      'Rainy days',
      'Slow and grey <b>not markup</b>'
    );
    await expect(main(owner).getByText('<b>not markup</b>')).toBeVisible();
    await newGroup(owner, main(owner).getByRole('button', { name: 'New subgroup' }), 'Piano');
    await openGroup(owner, 'Rainy days');
    await main(owner).getByRole('button', { name: 'Edit group' }).click();
    const form = dialog(owner, 'Edit group');
    await form.getByLabel('Name').fill('Rainy evenings');
    await form.getByRole('button', { name: 'Colour #0090ff' }).click();
    await form.getByRole('button', { name: 'Save' }).click();
    await expect(main(owner).getByRole('heading', { level: 1 })).toHaveText('Rainy evenings');
    await expectOnlyInter(owner);
  });

  test('an upload shows that it is preparing, then its waveform', async () => {
    await openGroup(owner, 'Rainy evenings');
    // The conversion takes no time here, so the page is kept from hearing of it.
    let held = true;
    await owner.route('**/api/groups/*/items', async (route) => {
      const response = await route.fetch();
      const items = await response.json();
      if (held && route.request().method() === 'GET') {
        for (const each of items) {
          if (each.file) each.file = { status: 'preparing', duration: null, peaks: null };
        }
      }
      await route.fulfill({ response, json: items });
    });
    await upload(owner, audio('Lena - Long tone.wav', 120));
    const card = item(owner, 'Long tone');
    await expect(card.getByText('Preparing')).toBeVisible();
    await expect(card.locator('canvas')).toHaveCount(0);
    held = false;
    await expect(card.getByRole('slider', { name: 'Seek in Long tone' })).toBeVisible();
    await expect(card.getByText('Preparing')).toHaveCount(0);
    await expect(card.getByText('2:00')).toBeVisible();
    await owner.unroute('**/api/groups/*/items');
  });

  test('a file that could not be processed says so', async () => {
    await owner.route('**/api/groups/*/items', async (route) => {
      const response = await route.fetch();
      const items = await response.json();
      for (const each of items) {
        if (each.file) each.file = { status: 'failed', duration: null, peaks: null };
      }
      await route.fulfill({ response, json: items });
    });
    await owner.reload();
    await expect(item(owner, 'Long tone').getByText('could not be processed')).toBeVisible();
    await owner.unroute('**/api/groups/*/items');
    await owner.reload();
  });

  test('playback goes on across pages, and the format can be changed', async () => {
    await upload(owner, audio('Lena - Second tone.wav', 60));
    await expect(item(owner, 'Second tone').getByRole('slider')).toBeVisible({ timeout: 20_000 });
    await item(owner, 'Long tone').getByRole('button', { name: 'Play Long tone' }).click();
    const bar = player(owner);
    await expect(bar.getByRole('button', { name: 'Pause Long tone' })).toBeVisible();
    let at = await playsPast(owner, 0);
    await owner.getByRole('link', { name: 'Settings' }).click();
    await expect(owner.getByRole('heading', { level: 1, name: 'Settings' })).toBeVisible();
    await expect(bar.getByRole('button', { name: 'Pause Long tone' })).toBeVisible();
    at = await playsPast(owner, at);

    const saved = owner.waitForResponse(
      (response) => response.url().endsWith('/api/me') && response.request().method() === 'PATCH'
    );
    const fetched = owner.waitForRequest((request) => request.url().includes('format=original'));
    await bar.getByLabel('Playback format').selectOption('original');
    await fetched;
    expect((await saved).ok()).toBe(true);
    // From where it was, not from the start.
    await playsPast(owner, at);
    await expect(owner.getByRole('main').getByLabel('Playback format')).toHaveValue('original');

    await bar.getByRole('button', { name: 'Next' }).click();
    await expect(bar.getByRole('button', { name: 'Pause Second tone' })).toBeVisible();
    await bar.getByRole('button', { name: 'Previous' }).click();
    await bar.getByRole('slider').click({ position: { x: 1, y: 5 } });
    await bar.getByRole('button', { name: 'Pause Long tone' }).click();
    await expect(bar.getByRole('button', { name: 'Play Long tone' })).toBeVisible();
    await expectOnlyInter(owner);
  });

  test('an interrupted upload is resumed where it stopped', async () => {
    await openGroup(owner, 'Rainy evenings');
    const offsets: string[] = [];
    let dropped = false;
    await owner.route('**/api/uploads/*', async (route) => {
      const request = route.request();
      if (request.method() !== 'PATCH') return route.continue();
      const offset = request.headers()['upload-offset'];
      offsets.push(offset);
      if (offset !== '0' && !dropped) {
        dropped = true;
        return route.abort('connectionreset');
      }
      await route.continue();
    });
    // More than one chunk of 8 MiB.
    await upload(owner, audio('Lena - Big tone.wav', 110));
    await expect(item(owner, 'Big tone')).toBeVisible({ timeout: 30_000 });
    expect(offsets).toEqual(['0', '8388608', '8388608']);
    await owner.unroute('**/api/uploads/*');
  });

  test('an entry has links, and nothing to play', async () => {
    const add = await openAdd(owner, 'Custom entry');
    await add.getByLabel('Title').fill('Mixtape from Jo');
    await add.getByLabel('Artist').fill('Jo');
    await add.getByLabel('Type').selectOption('Mixtape');
    await add.getByLabel('Your own links').fill('https://example.com/mix');
    await add.getByRole('button', { name: 'Add entry' }).click();
    const card = item(owner, 'Mixtape from Jo');
    const own = card.getByRole('link', { name: 'example.com' });
    await expect(own).toHaveAttribute('href', 'https://example.com/mix');
    await expect(own).toHaveAttribute('rel', 'noopener noreferrer');
    await expect(card.getByRole('link', { name: 'Spotify' })).toHaveAttribute(
      'href',
      'https://open.spotify.com/search/Jo%20Mixtape%20from%20Jo'
    );
    await expect(card.getByRole('button', { name: /^Play/ })).toHaveCount(0);
    await expect(card.locator('canvas')).toHaveCount(0);
  });

  test('the catalogue is searched and added from', async () => {
    const add = await openAdd(owner, 'Albums & EPs');
    await add.getByLabel('Title').fill('kind of blue');
    await add.getByRole('button', { name: 'Search' }).click();
    await expect(add.getByText('Miles Davis · 1959 · Album')).toBeVisible();
    await add.getByRole('button', { name: 'Add', exact: true }).click();
    await expect(add.getByRole('button', { name: 'Added' })).toBeDisabled();
    await add.getByRole('button', { name: 'Done' }).click();
    const card = item(owner, 'Kind of Blue');
    await expect(card.getByRole('link', { name: 'Spotify' })).toHaveAttribute(
      'href',
      'https://open.spotify.com/album/kind-of-blue'
    );
    await expect(card.getByRole('link', { name: 'Deezer' })).toBeVisible();
    // The cover is on another site, which the tests do not reach.
    await card.scrollIntoViewIfNeeded();
    await expect
      .poll(() => blocked)
      .toContain(
        'https://coverartarchive.org/release-group/11111111-1111-1111-1111-111111111111/front-250'
      );
    await expect(card.locator('img')).toHaveCount(0);
    await expect(card.getByText('Album', { exact: true })).toBeVisible();
    await expect(card.getByRole('button', { name: /^Play/ })).toHaveCount(0);
    await expect(card.locator('canvas')).toHaveCount(0);
  });

  test('items are commented, edited, moved, removed and restored', async () => {
    const card = item(owner, 'Mixtape from Jo');
    await card.getByRole('button', { name: 'Add note' }).click();
    const note = card.getByLabel('Your comment on Mixtape from Jo');
    await note.fill('Side B is better');
    const saved = owner.waitForResponse((response) => response.url().endsWith('/comment'));
    await note.blur();
    await saved;
    await owner.reload();
    await expect(note).toHaveValue('Side B is better');

    await card.getByRole('button', { name: 'Edit' }).click();
    const form = dialog(owner, 'Edit details');
    await form.getByLabel('Year').fill('1994');
    await form.getByRole('button', { name: 'Save' }).click();
    await expect(card.getByText('Jo · 1994 · Mixtape')).toBeVisible();

    await card.getByLabel('Move to group').selectOption({ label: '\u2003Piano' });
    // Still on the page, under the subgroup's heading.
    await expect(main(owner).getByRole('heading', { level: 2, name: 'Piano' })).toBeVisible();
    await openGroup(owner, 'Piano');
    await expect(card).toBeVisible();

    await card.getByRole('button', { name: 'Remove' }).click();
    await dialog(owner, 'Remove “Mixtape from Jo”?').getByRole('button', { name: 'Remove' }).click();
    await expect(card).toHaveCount(0);
    await owner.getByRole('link', { name: 'Trash' }).click();
    await item(owner, 'Mixtape from Jo').getByRole('button', { name: 'Restore' }).click();
    await expect(item(owner, 'Mixtape from Jo')).toHaveCount(0);
    await openGroup(owner, 'Piano');
    await expect(card).toBeVisible();
  });

  test('a group goes to the trash and comes back', async () => {
    await openGroup(owner, 'Rainy evenings');
    await newGroup(owner, main(owner).getByRole('button', { name: 'New subgroup' }), 'Passing');
    await main(owner).getByRole('button', { name: 'Delete group' }).click();
    await dialog(owner, 'Delete “Passing”?').getByRole('button', { name: 'Delete' }).click();
    await expect(main(owner).getByRole('heading', { level: 1 })).toHaveText('Rainy evenings');
    await owner.getByRole('link', { name: 'Trash' }).click();
    const gone = item(owner, 'Passing');
    await gone.getByRole('button', { name: 'Restore' }).click();
    await expect(gone).toHaveCount(0);
    await openGroup(owner, 'Passing');
    await main(owner).getByRole('button', { name: 'Delete group' }).click();
    await dialog(owner, 'Delete “Passing”?').getByRole('button', { name: 'Delete' }).click();
    await owner.getByRole('link', { name: 'Trash' }).click();
    await main(owner).getByRole('button', { name: 'Empty trash' }).click();
    await dialog(owner, 'Empty the trash?').getByRole('button', { name: 'Empty trash' }).click();
    await expect(main(owner).getByText('The trash is empty.')).toBeVisible();
  });

  test('a reader may listen and comment, and change nothing', async ({ browser }) => {
    await openGroup(owner, 'Rainy evenings');
    readerLink = await shareLink(owner, 'Reader');
    reader = await (await browser.newContext()).newPage();
    await firstSignIn(reader, 'remy@e2e.test');
    await reader.goto(readerLink);
    await expect(main(reader).getByRole('heading', { level: 1 })).toHaveText('Rainy evenings');
    await expect(item(reader, 'Long tone').getByRole('slider')).toBeVisible();
    await expect(item(reader, 'Kind of Blue')).toBeVisible();
    for (const name of [
      'Add',
      'Edit',
      'Remove',
      'Edit group',
      'Delete group',
      'New subgroup',
      'Share',
      'Members',
      'Refresh links'
    ]) {
      await expect(main(reader).getByRole('button', { name, exact: true })).toHaveCount(0);
    }
    await expect(main(reader).getByLabel('Move to group')).toHaveCount(0);

    const card = item(reader, 'Kind of Blue');
    await card.getByRole('button', { name: 'Add note' }).click();
    await card.getByLabel('Your comment on Kind of Blue').fill('Yes');
    const saved = reader.waitForResponse((response) => response.url().endsWith('/comment'));
    await card.getByLabel('Your comment on Kind of Blue').blur();
    await saved;
    await owner.reload();
    await expect(item(owner, 'Kind of Blue').getByText('Remy')).toBeVisible();
    await expect(item(owner, 'Kind of Blue').getByText('Yes', { exact: true })).toBeVisible();
  });

  test('share links are shown once and can be revoked', async () => {
    await main(owner).getByRole('button', { name: 'Share' }).click();
    const share = dialog(owner, 'Share links');
    await expect(share.getByRole('listitem')).toHaveCount(1);
    await expect(share.getByLabel('Link', { exact: true })).toHaveCount(0);
    await share.getByLabel('Expires on').fill('2999-01-31');
    await share.getByRole('button', { name: 'Create link' }).click();
    await expect(share.getByRole('listitem')).toHaveCount(2);
    await expect(share.getByText('Expires on Jan 31, 2999')).toBeVisible();
    await share.getByRole('listitem').last().getByRole('button', { name: 'Revoke' }).click();
    await expect(share.getByRole('listitem')).toHaveCount(1);
    await share.getByRole('button', { name: 'Close' }).click();
  });

  test('changes others made to the groups show when a page is opened', async () => {
    const top = owner.url().split('/group/')[1];
    const made = await call<{ id: string }>(owner, '/groups', {
      name: 'Fleeting',
      parent_id: top
    });
    const heading = main(reader).getByRole('heading', { level: 2, name: 'Fleeting' });
    await leaveGroup(reader);
    await openGroup(reader, 'Rainy evenings');
    await expect(heading).toBeVisible();

    await leaveGroup(reader);
    await owner.evaluate((id) => fetch(`/api/groups/${id}`, { method: 'DELETE' }), made.id);
    // The page's first look at the groups is held back, so that it asks for the
    // items of the subgroup that is gone.
    let release = () => {};
    const held = new Promise<void>((done) => (release = done));
    let first = true;
    await reader.route('**/api/groups', async (route) => {
      if (first) {
        first = false;
        await held;
      }
      await route.continue();
    });
    await openGroup(reader, 'Rainy evenings');
    await expect(item(reader, 'Kind of Blue')).toBeVisible();
    await expect(heading).toHaveCount(0);
    await expect(main(reader).getByRole('alert')).toHaveCount(0);
    const late = reader.waitForResponse((response) => response.url().endsWith('/api/groups'));
    release();
    await late;
  });

  test('an editor removes only what they added', async ({ browser }) => {
    const link = await shareLink(owner, 'Editor');
    editor = await (await browser.newContext()).newPage();
    await firstSignIn(editor, 'eddy@e2e.test');
    await editor.goto(link);
    await expect(main(editor).getByRole('heading', { level: 1 })).toHaveText('Rainy evenings');
    const add = await openAdd(editor, 'Custom entry');
    await add.getByLabel('Title').fill('From Eddy');
    await add.getByRole('button', { name: 'Add entry' }).click();
    await expect(item(editor, 'From Eddy').getByRole('button', { name: 'Remove' })).toBeVisible();
    const theirs = item(editor, 'Kind of Blue');
    await expect(theirs.getByRole('button', { name: 'Edit' })).toBeVisible();
    await expect(theirs.getByRole('button', { name: 'Remove' })).toHaveCount(0);
    await expect(theirs.getByLabel('Move to group')).toHaveCount(0);
    for (const name of ['Edit group', 'Delete group', 'New subgroup', 'Share', 'Members']) {
      await expect(main(editor).getByRole('button', { name })).toHaveCount(0);
    }
  });

  test('the owner removes a member, and is told they can rejoin', async () => {
    await main(owner).getByRole('button', { name: 'Members' }).click();
    const members = dialog(owner, 'Members');
    const remy = members.getByRole('listitem').filter({ hasText: 'Remy' });
    await remy.getByRole('button', { name: 'Remove' }).click();
    const sure = dialog(owner, 'Remove Remy?');
    await expect(sure.getByText('join again through a share link that still works')).toBeVisible();
    await sure.getByRole('button', { name: 'Remove' }).click();
    await expect(remy).toHaveCount(0);
    await expect(members.getByRole('listitem')).toHaveCount(1);
    await members.getByRole('button', { name: 'Close' }).click();
    await reader.reload();
    await expect(main(reader).getByRole('alert')).toContainText('does not exist');
  });

  test('a session that ends leads to sign-in from any page', async () => {
    await editor.getByRole('link', { name: 'Settings' }).click();
    await editor.context().clearCookies();
    await editor.getByRole('button', { name: 'Save' }).click();
    await expect(editor).toHaveURL('/login');
  });
});

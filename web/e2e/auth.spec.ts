import { expect, test } from './fixtures';
import {
  ADMIN,
  addUser,
  atGoogle,
  Authenticator,
  call,
  enrol,
  expectOnlyInter,
  firstSignIn,
  giveCode,
  givePassword,
  mailedLink,
  PASSWORD,
  signOut
} from './helpers';

// The later tests sign in the admin that the first one enrols.
test.describe.configure({ mode: 'serial' });

let admin: Authenticator;

test('an invitation, a password and an authenticator lead to the library', async ({
  page,
  browser,
  request
}) => {
  ({ authenticator: admin } = await firstSignIn(page, ADMIN.email));
  await page.getByRole('link', { name: 'Admin' }).click();
  await page.getByLabel('Email').fill('ann@e2e.test');
  await page.getByLabel('Language').selectOption('en');
  await page.getByRole('button', { name: 'Send invitation' }).click();
  await expect(page.getByRole('status')).toHaveText('The invitation is on its way.');

  const ann = await (await browser.newContext()).newPage();
  await ann.goto(await mailedLink(request, 'ann@e2e.test', 'invite'));
  await ann.getByLabel('Your name').fill('Ann');
  await ann.getByLabel('Password', { exact: true }).fill('short');
  await ann.getByRole('button', { name: 'Create account' }).click();
  await expect(ann.getByRole('alert')).toHaveText('The password needs at least 10 characters.');
  await ann.getByLabel('Password', { exact: true }).fill(PASSWORD);
  await ann.getByRole('button', { name: 'Create account' }).click();
  await expect(ann).toHaveURL('/enroll');
  const { authenticator, recovery } = await enrol(ann);
  await expect(ann).toHaveURL('/');
  await expect(ann.getByRole('heading', { name: 'Library' })).toBeVisible();
  await expect(ann.getByRole('link', { name: 'Admin' })).toHaveCount(0);
  await ann.goto('/admin');
  await expect(ann.getByRole('alert')).toBeVisible();
  await expect(ann.getByRole('button', { name: 'Send invitation' })).toHaveCount(0);

  // Sign out, and back in with a code.
  await signOut(ann);
  await ann.goto('/');
  await expect(ann).toHaveURL('/login');
  await givePassword(ann, 'ann@e2e.test', 'not the password');
  await expect(ann.getByRole('alert')).toHaveText('Wrong email or password.');
  await givePassword(ann, 'ann@e2e.test');
  await giveCode(ann, authenticator);
  await expect(ann).toHaveURL('/');
  await expect(ann.getByRole('heading', { name: 'Library' })).toBeVisible();

  // A recovery code does as well.
  await signOut(ann);
  await givePassword(ann, 'ann@e2e.test');
  await ann.getByLabel('Code', { exact: true }).fill(recovery[0]);
  await ann.getByRole('button', { name: 'Confirm' }).click();
  await expect(ann).toHaveURL('/');
});

test('a share link opened signed out leads to the group after sign-in', async ({
  page,
  browser,
  request
}) => {
  await addUser(request, 'owner@e2e.test', 'Owner');
  await addUser(request, 'friend@e2e.test', 'Friend');
  await firstSignIn(page, 'owner@e2e.test');
  const group = await call<{ id: string }>(page, '/groups', { name: 'Road trip' });
  const share = await call<{ url: string }>(page, `/groups/${group.id}/shares`, {
    role: 'reader'
  });

  const friend = await (await browser.newContext()).newPage();
  await friend.goto(share.url);
  await expect(friend).toHaveURL('/login');
  await givePassword(friend, 'friend@e2e.test');
  const { authenticator } = await enrol(friend);
  await expect(friend).toHaveURL(`/group/${group.id}`);
  await expect(friend.getByRole('heading', { name: 'Road trip' })).toBeVisible();

  // Signed out again, with a code this time.
  await signOut(friend);
  await friend.goto(share.url);
  await givePassword(friend, 'friend@e2e.test');
  await giveCode(friend, authenticator);
  await expect(friend).toHaveURL(`/group/${group.id}`);

  await friend.goto('/share/no-such-link');
  await expect(friend.getByRole('alert')).toHaveText('This share link is not valid any more.');
});

test('the language follows the browser, then the setting, until sign-out', async ({
  page,
  request
}) => {
  await addUser(request, 'greta@e2e.test', 'Greta');
  const { authenticator } = await firstSignIn(page, 'greta@e2e.test');
  await page.getByRole('link', { name: 'Settings' }).click();
  await expect(page.locator('html')).toHaveAttribute('lang', 'en');
  await page.getByLabel('Name').fill('Greta G.');
  await page.getByLabel('Language').selectOption('de');
  await page.getByRole('button', { name: 'Save' }).click();
  await expect(page.locator('html')).toHaveAttribute('lang', 'de');
  await expect(page.getByRole('heading', { name: 'Einstellungen' })).toBeVisible();
  await expect(page.getByRole('link', { name: 'Bibliothek' })).toBeVisible();
  await expect(page.getByLabel('Name')).toHaveValue('Greta G.');

  // The sign-in page is the browser's language again.
  await page.getByRole('button', { name: 'Abmelden' }).click();
  await expect(page).toHaveURL('/login');
  await expect(page.locator('html')).toHaveAttribute('lang', 'en');
  await expect(page.getByRole('button', { name: 'Sign in', exact: true })).toBeVisible();

  // Signing in brings the setting back.
  await givePassword(page, 'greta@e2e.test');
  await giveCode(page, authenticator);
  await expect(page.locator('html')).toHaveAttribute('lang', 'de');
  await expect(page.getByRole('heading', { name: 'Bibliothek' })).toBeVisible();
});

test.describe('in a German browser', () => {
  test.use({ locale: 'de-DE' });

  test('the sign-in page is German', async ({ page }) => {
    await page.goto('/login?error=google_denied');
    await expect(page.locator('html')).toHaveAttribute('lang', 'de');
    await expect(page.getByRole('button', { name: 'Anmelden', exact: true })).toBeVisible();
    await expect(page.getByRole('alert')).toHaveText('Die Anmeldung bei Google wurde abgebrochen.');
  });
});

test('a forgotten password is reset by mail, and can be changed in the settings', async ({
  page,
  request
}) => {
  await addUser(request, 'rita@e2e.test', 'Rita');
  const { authenticator } = await firstSignIn(page, 'rita@e2e.test');
  await signOut(page);

  await page.getByRole('link', { name: 'Forgot your password?' }).click();
  // The sign-in page has an email field too: wait for the right one.
  await expect(page).toHaveURL('/reset');
  await page.getByLabel('Email').fill('rita@e2e.test');
  await page.getByRole('button', { name: 'Send link' }).click();
  await expect(page.getByRole('status')).toContainText('If there is an account');
  await page.goto(await mailedLink(request, 'rita@e2e.test', 'reset'));
  await page.getByLabel('New password').fill('a brand new password');
  await page.getByRole('button', { name: 'Set password' }).click();
  await expect(page.getByRole('status')).toHaveText('Your password is changed.');
  await page.getByRole('link', { name: 'Sign in' }).click();
  await givePassword(page, 'rita@e2e.test', 'a brand new password');
  await giveCode(page, authenticator);

  await page.getByRole('link', { name: 'Settings' }).click();
  await page.getByLabel('Current password').fill('wrong password');
  await page.getByLabel('New password').fill('yet another password');
  await page.getByRole('button', { name: 'Change password' }).click();
  await expect(page.getByRole('alert')).toHaveText('The current password is wrong.');
  await page.getByLabel('Current password').fill('a brand new password');
  await page.getByRole('button', { name: 'Change password' }).click();
  await expect(page.getByRole('status')).toHaveText('Your password is changed.');
});

test('Google is linked in the settings, and can be asked for a code', async ({
  page,
  request
}) => {
  await addUser(request, 'gil@e2e.test', 'Gil');
  const { authenticator, recovery } = await firstSignIn(page, 'gil@e2e.test');
  await page.getByRole('link', { name: 'Settings' }).click();
  await atGoogle(request, 'gil@e2e.test', 'Gil');
  // Linking takes a code.
  await page.getByLabel('Code', { exact: true }).fill('aaaa-aaaa-aaaa-aaaa');
  await page.getByRole('button', { name: 'Link Google account' }).click();
  await expect(page.getByRole('alert')).toHaveText('That code is not correct.');
  await page.getByLabel('Code', { exact: true }).fill(recovery[0]);
  await page.getByRole('button', { name: 'Link Google account' }).click();
  await expect(page.getByRole('button', { name: 'Unlink Google account' })).toBeVisible();

  // Without the switch, Google alone signs in.
  await signOut(page);
  await atGoogle(request, 'gil@e2e.test', 'Gil');
  await page.getByRole('link', { name: 'Sign in with Google' }).click();
  await expect(page).toHaveURL('/');
  await page.getByRole('link', { name: 'Settings' }).click();
  const ask = page.getByLabel('Ask for a code after signing in with Google');
  await ask.check();
  await expect(page.getByRole('status')).toHaveText('Saved.');
  await signOut(page);
  await atGoogle(request, 'gil@e2e.test', 'Gil');
  await page.getByRole('link', { name: 'Sign in with Google' }).click();
  await giveCode(page, authenticator);
  await expect(page).toHaveURL('/');

  // Google returns to the library; a share link that was waiting goes on.
  const group = await call<{ id: string }>(page, '/groups', { name: 'Demos' });
  const share = await call<{ url: string }>(page, `/groups/${group.id}/shares`, {
    role: 'reader'
  });
  await signOut(page);
  await page.goto(share.url);
  await expect(page).toHaveURL('/login');
  await atGoogle(request, 'gil@e2e.test', 'Gil');
  await page.getByRole('link', { name: 'Sign in with Google' }).click();
  await giveCode(page, authenticator);
  await expect(page).toHaveURL(`/group/${group.id}`);

  // Turning the code off and unlinking each take one.
  await page.getByRole('link', { name: 'Settings' }).click();
  const code = page.getByLabel('Code', { exact: true });
  await ask.click();
  await expect(ask).toBeChecked();
  await code.fill('aaaa-aaaa-aaaa-aaaa');
  await ask.click();
  await expect(page.getByRole('alert')).toHaveText('That code is not correct.');
  await expect(ask).toBeChecked();
  await code.fill(recovery[1]);
  await ask.click();
  await expect(page.getByRole('status')).toHaveText('Saved.');
  await expect(ask).not.toBeChecked();
  await expect(code).toHaveValue('');

  const unlink = page.getByRole('button', { name: 'Unlink Google account' });
  await unlink.click();
  await expect(unlink).toBeVisible();
  await code.fill(recovery[1]);
  await unlink.click();
  await expect(page.getByRole('alert')).toHaveText('That code is not correct.');
  // Enter in the field takes nothing away.
  await code.fill(recovery[2]);
  const unlinked = page
    .waitForRequest((sent) => sent.method() === 'DELETE', { timeout: 1000 })
    .then(
      () => true,
      () => false
    );
  await code.press('Enter');
  expect(await unlinked).toBe(false);
  await unlink.click();
  await expect(page.getByRole('button', { name: 'Link Google account' })).toBeVisible();
});

test('an account made with Google enrols when it turns the code on', async ({
  page,
  browser,
  request
}) => {
  await page.goto('/login');
  await givePassword(page, ADMIN.email);
  await giveCode(page, admin);
  await page.getByRole('link', { name: 'Admin' }).click();
  await page.getByLabel('Email').fill('olga@e2e.test');
  await page.getByRole('button', { name: 'Send invitation' }).click();
  await expect(page.getByRole('status')).toBeVisible();

  const olga = await (await browser.newContext()).newPage();
  await olga.goto(await mailedLink(request, 'olga@e2e.test', 'invite'));
  await atGoogle(request, 'olga@e2e.test', 'Olga');
  await olga.getByRole('link', { name: 'Sign up with Google' }).click();
  await expect(olga).toHaveURL('/');

  await olga.getByRole('link', { name: 'Settings' }).click();
  await expect(olga.getByLabel('Current password')).toHaveCount(0);
  const ask = olga.getByLabel('Ask for a code after signing in with Google');
  await ask.click();

  // Setting up an authenticator takes signing in with Google again, with the
  // same account.
  const again = olga.getByRole('link', { name: 'Sign in with Google again' });
  await expect(olga.getByRole('alert')).toHaveText(
    'Sign in with Google again to set up an authenticator.'
  );
  await expectOnlyInter(olga);
  await atGoogle(request, 'mallory@e2e.test', 'Mallory');
  await again.click();
  await expect(olga.getByRole('alert')).toHaveText(
    'That is not the Google account linked to yours.'
  );
  await ask.click();
  await atGoogle(request, 'olga@e2e.test', 'Olga');
  await again.click();
  await expect(olga).toHaveURL('/settings');
  const { authenticator } = await enrol(olga);
  await expect(ask).toBeChecked();
  await signOut(olga);
  await atGoogle(request, 'olga@e2e.test', 'Olga');
  await olga.getByRole('link', { name: 'Sign in with Google' }).click();
  await giveCode(olga, authenticator);
  await expect(olga).toHaveURL('/');
});

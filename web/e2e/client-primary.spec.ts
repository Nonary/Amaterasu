import { saveFixtureCodes } from './owner';
import { expect, test } from '@playwright/test';
import { randomBytes } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';

test.use({ hasTouch: true, isMobile: true, viewport: { width: 390, height: 844 } });

test('render a different primary without the bundled protocol', async ({ page }) => {
  const origin = process.env.VIBESHINE_PRIMARY_TEST_URL;
  test.skip(!origin, 'Requires the isolated replacement primary fixture.');
  page.setDefaultTimeout(6000);
  const errors: Error[] = [];
  page.on('pageerror', error => errors.push(error));
  const password = randomBytes(16).toString('hex');
  await page.goto(origin!);
  await page.getByLabel('Username').fill('operator');
  await page.getByLabel('Password', { exact: true }).fill(password);
  await page.getByLabel('Confirm password').fill(password);
  await page.getByRole('button', { name: 'Create User' }).click();
  await saveFixtureCodes(page);
  await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();

  await page.goto(origin + '/library/new');
  await expect(page.locator('#app-command')).toBeVisible();
  await expect(page.locator('#app-monitor-profile')).toHaveCount(0);
  await page.goto(origin + '/library');
  await page.getByRole('button', { name: 'Hide Slate controller', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Restore Slate controller', exact: true })).toBeVisible();
  await page.reload();
  await page.getByRole('button', { name: 'Restore Slate controller', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Hide Slate controller', exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'More actions for Test & Sample' }).click();
  const open = page.getByRole('menuitem', { name: 'Open in Orchard' });
  await expect(open).toBeVisible();
  const launch = new URL((await open.getAttribute('href'))!);
  expect(launch.protocol).toBe('orchard:');
  expect(launch.host).toBe('play');
  expect(launch.searchParams.get('game')).toBe('1c844635-147c-4cf7-96d0-11b0514d6140');
  expect(launch.searchParams.get('label')).toBe('Test & Sample');
  expect(launch.searchParams.get('machine')).toBeTruthy();
  const downloaded = page.waitForEvent('download');
  await page.getByRole('menuitem', { name: 'Download .orchard shortcut' }).click();
  const file = await downloaded;
  expect(file.suggestedFilename()).toBe('Test & Sample.orchard');
  const text = await readFile(await file.path(), 'utf8');
  expect(JSON.parse(text)).toEqual(Object.fromEntries(launch.searchParams));

  await page.goto(origin + '/pair');
  await page.getByText('Invite an Orchard device').click();
  const issued = page.waitForResponse(r => r.url().endsWith('/api/otp') && r.ok());
  await page.getByRole('button', { name: 'Create Orchard QR code' }).click();
  const reply = await issued;
  const data = await reply.json();
  const code = page.getByRole('img', { name: 'Orchard pairing QR code' });
  await expect(code).toBeVisible();
  const link = page.getByRole('link', { name: 'Open in Orchard' });
  const url = new URL((await link.getAttribute('href'))!);
  expect(url.protocol).toBe('orchard:');
  expect(url.hostname).toBe(data.ip);
  expect(url.searchParams.get('code') === data.otp).toBe(true);
  expect(url.searchParams.get('phrase') === reply.request().postDataJSON().passphrase).toBe(true);
  expect(url.searchParams.get('label')).toBe(data.name);
  expect([...url.searchParams.keys()]).toEqual(['code', 'phrase', 'label']);
  if (process.env.VIBESHINE_TEST_ZBAR) {
    const decoded = spawnSync(process.env.VIBESHINE_TEST_ZBAR, ['--quiet', '--raw', '-'], {
      input: await code.screenshot(),
    });
    expect(decoded.status).toBe(0);
    expect(decoded.stdout.toString().trim() === url.href).toBe(true);
  }
  await expect(page.getByText(/Apollo|Artemis/)).toHaveCount(0);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  expect(errors).toEqual([]);
});

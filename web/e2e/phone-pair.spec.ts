import { expect, test } from '@playwright/test';

test('sign in once, review again with the cookie, name and approve', async ({ page }) => {
  const link = process.env.STREAMING_PAIR_FIXTURE;
  test.skip(!link, 'Requires the isolated loopback phone_in_browser fixture');
  await page.setViewportSize({ width: 360, height: 740 });
  page.setDefaultTimeout(6000);
  const errors: Error[] = [];
  page.on('pageerror', error => errors.push(error));
  await page.goto(link!);
  await page.waitForLoadState('networkidle');
  await page.getByLabel('Username').fill('operator');
  expect(new URL(page.url()).hash).toBe('');
  await page.getByLabel('Password').fill('integration-test-password');
  await page.getByRole('button', { name: 'Sign in' }).click();
  await expect(page.getByLabel('Client name')).toBeVisible();
  // Reopen as a fresh document with the same valid cookie.
  await page.goto('about:blank');
  await page.goto(link!);
  await page.waitForLoadState('networkidle');
  const name = page.getByLabel('Client name');
  await expect(name).toHaveValue('');
  const approve = page.getByRole('button', { name: 'Approve pairing' });
  await expect(approve).toBeDisabled();
  await name.fill('   ');
  await expect(approve).toBeDisabled();
  await name.fill('Living room Deck');
  await expect(approve).toBeEnabled();
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await approve.click();
  await expect(page.getByRole('status')).toContainText('Approved');
  // The loopback fixture uses the same hostname on both ports, so the
  // browser sends its pairing cookie to the console as well.
  const admin = process.env.STREAMING_LOCAL_CONSOLE;
  if (admin) {
    const status = await page.request.get(admin + '/api/auth/status');
    expect((await status.json()).authenticated).toBe(false);
  }
  expect(errors).toEqual([]);
});

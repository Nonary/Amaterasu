import { saveFixtureCodes } from './owner';
import { expect, test } from '@playwright/test';
import { randomBytes } from 'node:crypto';
import { join } from 'node:path';

test('create a monitor profile and change its disconnect policy on mobile', async ({ page }) => {
  const origin = process.env.VIBESHINE_REMOTE_TEST_URL;
  test.skip(!origin, 'Run from the isolated Core profile_in_browser test.');
  page.setDefaultTimeout(7000);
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
  await page.goto(origin + '/devices');
  const layout = page.locator('.devices-layout');
  await layout.locator('summary').click();
  await expect(layout.getByText('2 of 4 virtual screens')).toBeVisible();
  await expect(layout.getByText('1 streaming · 1 retained')).toBeVisible();
  await expect(layout.locator('.topology-status').getByText('inactive')).toHaveCount(1);
  await expect(layout.locator('.topology-node:not(.is-inactive)')).toHaveCount(1);
  const displays = await (await page.request.get(origin + '/api/clients/display-layout')).json();
  expect(Object.values(displays.runtime)).toEqual([expect.objectContaining({
    ready: true, lifecycle: 'ready', streaming: 1, retained: 1, starting: 0, stopping: 0,
  })]);
  const picker = layout.getByRole('combobox', { name: 'Client display', exact: true });
  await picker.selectOption({ index: 1 });
  const arrangement = layout.getByRole('combobox', { name: 'Arrangement', exact: true });
  await arrangement.selectOption('below');
  await layout.locator('summary').click();
  await Promise.all([
    page.waitForResponse(response => response.url().endsWith('/api/clients/display-layout')),
    layout.locator('summary').click(),
  ]);
  await expect(arrangement).toHaveValue('below');
  if (process.env.VIBESHINE_REMOTE_TEST_SCREENSHOTS) {
    await layout.screenshot({ path: join(process.env.VIBESHINE_REMOTE_TEST_SCREENSHOTS, 'usage.png') });
  }
  await page.setViewportSize({ width: 390, height: 844 });
  await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
  expect(await layout.locator('.topology-node').evaluateAll(nodes =>
    nodes.every(node => node.scrollHeight <= node.clientHeight),
  )).toBe(true);
  if (process.env.VIBESHINE_REMOTE_TEST_SCREENSHOTS) {
    await layout.screenshot({ path: join(process.env.VIBESHINE_REMOTE_TEST_SCREENSHOTS, 'usage-mobile.png') });
  }
  await page.setViewportSize({ width: 1280, height: 820 });
  await page.goto(origin + '/library');
  const tileButton = (name: string) => page.getByRole('button', { name, exact: true });
  await tileButton('Hide Remote Input').click();
  await expect(tileButton('Restore Remote Input')).toBeEnabled();
  await page.reload();
  await tileButton('Restore Remote Input').click();
  await expect(tileButton('Hide Remote Input')).toBeEnabled();
  await tileButton('Hide Remote Monitor').click();
  await expect(tileButton('Restore Remote Monitor')).toBeEnabled();
  await page.goto(origin + '/library/new');
  await expect(page.locator('#app-command')).toBeVisible();
  await page.locator('label:has(#app-monitor-profile)').click();
  await expect(page.locator('#app-monitor-profile')).toBeChecked();
  await page.locator('#app-name').fill('Work');
  await expect(page.locator('#app-command, #app-display-configuration, .app-display-routing')).toHaveCount(0);
  const mute = page.locator('#app-remote_monitor_mute_audio');
  const end = page.locator('#app-remote_monitor_disconnect_on_stream_end');
  const disconnect = page.locator('#app-remote_monitor_disconnect_on_client_disconnect');
  await expect(mute).toHaveValue('');
  await mute.selectOption('true');
  await end.selectOption('false');
  const save = page.getByRole('button', { name: /save/i }).first();
  await save.click();
  await expect(page).toHaveURL(origin + '/library');
  const profile = async () => (await (await page.request.get(origin + '/api/apps')).json()).apps[0];
  const created = await profile();
  expect(created['remote-monitor-profile']).toBe(true);
  expect(created['config-overrides']).toEqual({
    remote_monitor_mute_audio: true,
    remote_monitor_disconnect_on_stream_end: false,
  });
  for (const field of ['cmd', 'display-output', 'virtual-display-mode', 'virtual-screen']) {
    expect(created).not.toHaveProperty(field);
  }
  const cover = await page.request.get(origin + '/api/apps/' + created.uuid + '/cover');
  expect(cover.headers()['content-type']).toBe('image/png');
  await page.goto(origin + '/library/' + created.uuid);
  await expect(mute).toHaveValue('true');
  await expect(end).toHaveValue('false');
  const snapshot = async (name: string) => {
    if (process.env.VIBESHINE_REMOTE_TEST_SCREENSHOTS) {
      await page.screenshot({ path: join(process.env.VIBESHINE_REMOTE_TEST_SCREENSHOTS, name), fullPage: true });
    }
  };
  await snapshot('profile-desktop.png');
  await page.setViewportSize({ width: 390, height: 844 });
  await page.locator('#app-name').fill('Work screen');
  await end.selectOption('');
  await disconnect.selectOption('true');
  await expect(page.locator('#app-command, #app-display-configuration, .app-display-routing')).toHaveCount(0);
  await expect.poll(() => page.evaluate(() =>
    document.documentElement.scrollWidth <= window.innerWidth,
  )).toBe(true);
  await snapshot('profile-mobile.png');
  await save.click();
  await expect(page).toHaveURL(origin + '/library');
  await expect(tileButton('Restore Remote Monitor')).toBeEnabled();
  await snapshot('library-mobile.png');
  expect(await profile()).toMatchObject({
    name: 'Work screen', uuid: created.uuid, 'remote-monitor-profile': true,
    'config-overrides': {
      remote_monitor_mute_audio: true,
      remote_monitor_disconnect_on_client_disconnect: true,
    },
  });
  expect((await profile())['config-overrides']).not.toHaveProperty('remote_monitor_disconnect_on_stream_end');
  await page.goto(origin + '/library/' + created.uuid);
  await expect(page.getByLabel('Profile name')).toHaveValue('Work screen');
  await page.getByRole('link', { name: /All Remote Monitor settings/ }).click();
  await expect(page.locator('#setting-virtual_display_max_clients')).toHaveValue('4');
  for (const key of [
    'confirm_app_replacement', 'mute_audio', 'disconnect_on_stream_end',
    'disconnect_on_client_disconnect', 'terminate_on_first_request',
  ]) {
    await expect(page.locator('#setting-remote_monitor_' + key)).toBeEnabled();
  }
  expect(errors).toEqual([]);
});

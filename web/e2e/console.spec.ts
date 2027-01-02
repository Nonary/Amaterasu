import { saveFixtureCodes } from './owner';
import { test, expect } from '@playwright/test';
import { randomBytes } from 'node:crypto';
import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

// Run with a disposable protected-state broker. This spec starts its own core
// process and ordinary database and checks readiness on that process's stderr.
test('set up, edit a live host, restart on saved ports, and sign in on mobile', async ({
  browser,
  request,
}) => {
  test.setTimeout(120000);
  const binary = process.env.VIBESHINE_TEST_CORE;
  if (!binary) throw new Error('Set VIBESHINE_TEST_CORE to the built core executable.');
  const port = Number(process.env.VIBESHINE_TEST_PORT ?? 48989);
  const directory = await mkdtemp(join(tmpdir(), 'vibe-console-'));
  // Exercise this checkout's console on both launches, not a downloaded
  // signed console selected by the updater between restarts.
  const modules = join(directory, 'modules.json');
  await writeFile(modules, '{}');
  const password = randomBytes(18).toString('base64url');
  const username = 'operator';
  let host: ChildProcess | undefined;
  async function start(base: number) {
    host = spawn(binary!, ['serve', join(directory, 'state.sqlite'), '--init-port', String(port)], {
      env: { ...process.env, STREAMING_WEB_DIR: resolve('dist'), STREAMING_MODULES: modules },
      stdio: ['ignore', 'ignore', 'pipe'],
    });
    const url = 'https://127.0.0.1:' + (base + 1);
    const child = host;
    await new Promise<void>((ready, reject) => {
      let output = '';
      child.once('error', reject);
      child.once('exit', (code) => reject(new Error('Core exited ' + code + ': ' + output)));
      child.stderr!.on('data', (data) => {
        output += data;
        if (output.includes('Web console ' + url + '/')) ready();
      });
    });
    return url;
  }
  async function stop() {
    if (host && host.exitCode === null && host.signalCode === null) {
      const exited = once(host, 'exit');
      host.kill();
      await exited;
    }
    host = undefined;
  }

  try {
    let url = await start(port);
    const page = await browser.newPage({ ignoreHTTPSErrors: true });
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.stack ?? e.message));
    expect((await request.get(url + '/api/config')).status()).toBe(401);
    await page.goto(url);
    await expect(page).toHaveTitle('Amaterasu · Host console');
    await expect(page.locator('.login-intro .brand')).toHaveText('Amaterasu');
    for (const [asset, mime] of [
      ['scroll-masthead.webp', 'image/webp'],
      ['kaushan-script.woff2', 'font/woff2'],
      ['sun-crest.svg', 'image/svg+xml'],
    ]) {
      const response = await request.get(url + '/amaterasu/' + asset);
      expect(response.headers()['content-type']).toBe(mime);
      expect((await response.body()).length).toBeGreaterThan(0);
    }
    await page.getByLabel('Username').fill(username);
    await page.getByLabel('Password', { exact: true }).fill(password);
    await page.getByLabel('Confirm password').fill(password);
    await page.getByRole('button', { name: 'Create User' }).click();
    const owner = await saveFixtureCodes(page);
    await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();
    await expect(page.locator('.console-masthead .brand')).toContainText('Amaterasu');
    await expect(page.locator('.overview-summary')).toBeVisible();
    await page.locator('summary.account').click();
    for (const theme of ['Dark', 'Light']) {
      await page.getByRole('button', { name: theme, exact: true }).click();
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme.toLowerCase());
    }
    await page.locator('summary.account').click();
    const metadata = await page.request.get(url + '/api/metadata');
    expect((await metadata.json()).hostname).toBe('Amaterasu');
    const initialDiscovery = await request.get('http://127.0.0.1:' + port + '/serverinfo');
    expect(await initialDiscovery.text()).toContain('<hostname>Amaterasu</hostname>');
    const csrf = (await (await page.request.get(url + '/api/csrf-token')).json()).csrf_token;
    const config = url + '/api/config';
    expect((await page.request.patch(config, { data: { port: 30000 } })).status()).toBe(400);
    expect(
      (
        await page.request.patch(config, {
          headers: { 'X-CSRF-Token': csrf, Origin: 'https://example.invalid' },
          data: { port: 30000 },
        })
      ).status(),
    ).toBe(403);
    expect(
      (
        await owner.request('PATCH', config, {
          headers: { 'X-CSRF-Token': csrf },
          data: { pairing_timeout_seconds: 0, sunshine_name: 'Invalid edit' },
        })
      ).status(),
    ).toBe(400);
    expect(
      (
        await owner.request('PATCH', config, {
          headers: { 'X-CSRF-Token': csrf, 'If-Match': '"999"' },
          data: { sunshine_name: 'Stale edit' },
        })
      ).status(),
    ).toBe(409);
    const { revision, restartRequired, ...allSettings } = await (await page.request.get(config)).json();
    expect(Object.keys(allSettings).length).toBeGreaterThan(200);
    expect(restartRequired).toBe(false);
    expect((await owner.request('POST', config, {headers:{'X-CSRF-Token':csrf,'If-Match':'"' + revision + '"'},data:allSettings})).status()).toBe(200);
    const layout = await (await page.request.get(url + '/api/clients/display-layout')).json();
    expect((await owner.request('PUT', url + '/api/clients/display-layout', {headers:{'X-CSRF-Token':csrf},data:layout.layout})).status()).toBe(200);
    for (const path of ['/stream', '/library', '/devices', '/pair', '/stats', '/integrations', '/api-tokens', '/logs', '/settings', '/plugins', '/maintenance']) {
      await test.step('Open ' + path, async () => {
        await page.goto(url + path);
        await expect(page.locator('main h1').first()).toBeVisible();
        await expect(page).toHaveURL(url + path);
        await expect(page.locator('main h1').first()).not.toHaveText(/not found/i);
      });
    }
    const pluginPath = '/api/plugins/settings';
    const virtualScreenId = 'streaming.virtual-screen';
    if (process.platform === 'linux') {
      expect((await request.get(url + pluginPath)).status()).toBe(401);
      await page.goto(url + '/plugins');
      const capture = page.getByRole('form', { name: 'Virtual Screen capture' });
      const connector = capture.getByRole('spinbutton', { name: 'Virtual connector number' });
      await expect(connector).toHaveValue('1');
      const definition = (await (await page.request.get(url + pluginPath)).json()).plugins.find(
        (entry: { id: string }) => entry.id === virtualScreenId,
      );
      expect((await page.request.put(`${url}${pluginPath}/${virtualScreenId}`, {
        data: { revision: definition.revision, values: { connector: 2 } },
      })).status()).toBe(400);
      const other = await browser.newPage({
        ignoreHTTPSErrors: true,
        storageState: await page.context().storageState(),
      });
      try {
        await other.goto(url + '/plugins');
        const otherConnector = other.getByRole('spinbutton', { name: 'Virtual connector number' });
        await expect(otherConnector).toHaveValue('1');
        await connector.fill('2');
        await capture.getByRole('button', { name: 'Save changes' }).click();
        await expect(page.getByText('Plugin settings saved.')).toBeVisible();
        const reload = other.getByRole('form', { name: 'Virtual Screen capture' })
          .getByRole('button', { name: 'Reload saved settings' });
        await reload.click();
        await expect(otherConnector).toHaveValue('2');
        await otherConnector.fill('3');
        await reload.click();
        await other.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();
        await expect(otherConnector).toHaveValue('3');
      } finally {
        await other.close();
      }
      expect((await owner.request('PUT', `${url}${pluginPath}/${virtualScreenId}`, {
        headers: { 'X-CSRF-Token': csrf },
        data: { revision: definition.revision, values: { connector: 3 } },
      })).status()).toBe(409);
      const staleCheck = await owner.request('POST', url + '/api/capture/check', {
        headers: { 'X-CSRF-Token': csrf },
        data: { revision: definition.revision },
      });
      expect(staleCheck.status()).toBe(409);
      const staleCause = (await staleCheck.json()).error;
      expect(staleCause).toContain('saved Virtual Screen settings changed');
      await expect.poll(async () => {
        const response = await page.request.get(url + '/api/logs?format=json&level=warn');
        const { records } = await response.json();
        return records;
      }).toContainEqual(expect.objectContaining({
        operation: 'web.admin',
        reason: staleCause,
        outcome: 'The management operation fails. Other requests can continue.',
      }));
      await expect(page.getByRole('region', { name: 'Drivers' }).getByRole('heading', { name: 'Vibeshine VKMS', exact: true })).toBeVisible();
      await page.getByRole('spinbutton', { name: 'DRM card number' }).fill('1048575');
      const check = page.getByRole('button', { name: 'Check capture' });
      await expect(check).toBeDisabled();
      await capture.getByRole('button', { name: 'Save changes' }).click();
      await expect(page.getByText('Plugin settings saved.')).toBeVisible();
      const checked = page.waitForResponse((response) => response.url() === url + '/api/capture/check');
      await check.click();
      expect((await checked).status()).toBe(503);
      await expect(page.getByText('Capture check unavailable')).toBeVisible();
      await expect(page.getByText('The host could not complete the capture check.')).toHaveCount(0);
    }
    await page.goto(url + '/logs');
    const [download] = await Promise.all([
      page.waitForEvent('download'),
      page.getByRole('button', { name: 'Export all' }).click(),
    ]);
    expect(download.suggestedFilename()).toBe('amaterasu-logs.jsonl');
    const exported = await readFile(await download.path(), 'utf8');
    expect(exported.trim().split('\n').map((record) => JSON.parse(record))).toContainEqual(
      expect.objectContaining({ operation: 'web.admin', reason: 'Invalid CSRF token' }),
    );
    await page.goto(url + '/library/new');
    await page.locator('#app-name').fill('Console test library entry');
    await page.getByRole('button', { name: /save/i }).first().click();
    await expect(page).toHaveURL(url + '/library');
    const apps = (await (await page.request.get(url + '/api/apps')).json()).apps;
    const app = apps.find((entry: {name: string}) => entry.name === 'Console test library entry');
    expect(app.uuid).toBeTruthy();
    await page.goto(url + '/library/' + app.uuid);
    await expect(page.locator('#app-name')).toHaveValue(app.name);
    await page.goto(url + '/settings?category=host#setting-sunshine_name');
    const name = page.locator('#setting-sunshine_name');
    await expect(name).toHaveValue('Amaterasu');
    const headers = { 'X-CSRF-Token': csrf };
    expect((await owner.request('PATCH', config, { headers, data: { sunshine_name: 'Another editor' } })).ok()).toBeTruthy();
    await expect(name).toHaveValue('Another editor');
    await name.fill('Studio & TV');
    await page.locator('button[type="submit"]').click();
    await expect.poll(async () => (await (await page.request.get(config)).json()).sunshine_name).toBe('Studio & TV');
    const discovery = await request.get('http://127.0.0.1:' + port + '/serverinfo');
    expect(await discovery.text()).toContain('<hostname>Studio &amp; TV</hostname>');
    const preferences = { pairing_timeout_seconds: 75, port: port + 20, steam_recent_games: 7, encoder: 'software' };
    const saved = await owner.request('PATCH', config, {headers, data: preferences});
    expect(await saved.json()).toMatchObject({status:true, restartRequired:true, deferred:true});
    const mint = await owner.request('POST', url + '/api/token', {headers, data:{scopes:[{path:'/api/metadata',methods:['GET']}]}});
    const bearer = { Authorization: 'Bearer ' + (await mint.json()).token };
    expect((await request.get(url + '/api/metadata', { headers: bearer })).status()).toBe(200);
    expect((await request.get(config, { headers: bearer })).status()).toBe(403);
    await stop();
    url = await start(port + 20);
    owner.restarted(url);
    await page.goto(url);
    await page.getByLabel('Username').fill(username);
    await page.getByLabel('Password', { exact: true }).fill(password);
    await page.getByRole('button', { name: 'Sign In' }).click();
    await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();
    headers['X-CSRF-Token'] = (await (await page.request.get(url + '/api/csrf-token')).json()).csrf_token;
    await page.setViewportSize({ width: 390, height: 844 });
    if (process.platform === 'linux') {
      await page.goto(url + '/plugins');
      await expect(page.getByRole('spinbutton', { name: 'Virtual connector number' })).toHaveValue('2');
    }
    await page.goto(url + '/settings?category=host#setting-sunshine_name');
    await expect(name).toHaveValue('Studio & TV');
    await expect(page).toHaveTitle('Settings · Amaterasu');
    await page.getByRole('button', { name: 'Open navigation' }).click();
    const drawer = page.getByRole('dialog', { name: 'Primary navigation' });
    await expect(drawer.getByRole('link', { name: 'Settings' })).toBeVisible();
    await drawer.getByRole('button', { name: 'Close navigation' }).click();
    await expect(drawer).toBeHidden();
    expect(await (await page.request.get(url + '/api/config')).json()).toMatchObject({...preferences, restartRequired:false});
    expect((await request.get(url + '/api/metadata', { headers: bearer })).status()).toBe(200);
    expect((await (await page.request.get(url + '/api/apps')).json()).apps).toContainEqual(app);
    expect((await owner.request('POST', url + '/api/auth/logout', {headers, data:{}})).ok()).toBeTruthy();
    expect((await page.request.get(url + '/api/config')).status()).toBe(401);
    await page.goto(url + '/pair');
    await page.getByLabel('Username').fill(username);
    await page.getByLabel('Password', { exact: true }).fill(password);
    await page.getByRole('button', { name: 'Sign In' }).click();
    await expect(page.locator('#pair-name')).toBeVisible();
    const certificate = execFileSync(
      'openssl',
      [
        'req',
        '-x509',
        '-newkey',
        'ec',
        '-pkeyopt',
        'ec_paramgen_curve:P-256',
        '-nodes',
        '-keyout',
        join(directory, 'client.key'),
        '-subj',
        '/CN=Moonlight test',
        '-days',
        '1',
      ],
      { stdio: ['ignore', 'pipe', 'ignore'] },
    );
    const handshake = request.get('http://127.0.0.1:' + (port + 20) + '/pair', {
      params: {
        uniqueid: 'web-test',
        phrase: 'getservercert',
        salt: randomBytes(16).toString('hex'),
        clientcert: certificate.toString('hex'),
      },
    });
    await expect(page.getByLabel('Pairing request')).toHaveValue(/^[0-9]+$/);
    const ticket = await page.getByLabel('Pairing request').inputValue();
    // Each link must open from a mounted, authenticated console. Navigation
    // can finish before the locale catalogs and owner session have loaded.
    async function openOverview() {
      await page.goto(url + '/');
      await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();
    }
    await openOverview();
    await page.goto(`${url}/pair#ticket=${Number(ticket) + 1}&name=Stale`);
    await expect(page.getByLabel('Pairing request')).toHaveValue(ticket);
    await expect(page.locator('#pair-name')).toHaveValue('');
    await openOverview();
    await page.goto(`${url}/pair#ticket=${ticket}&name=Test%20%26%20TV&pin=9999`);
    await expect(page).toHaveURL(url + '/pair');
    await expect(page.locator('#pair-name')).toHaveValue('Test & TV');
    await expect(page.locator('#pair-pin')).toHaveValue('');
    await page.locator('#pair-name').fill('Test Moonlight');
    await page.locator('#pair-pin').fill('0123');
    await page.getByRole('button', { name: /approve/i }).click();
    expect(await (await handshake).text()).toContain('<plaincert>');
    expect(errors).toEqual([]);
  } finally {
    await stop();
    await rm(directory, { recursive: true, force: true });
  }
});

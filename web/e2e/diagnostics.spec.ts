import { saveFixtureCodes } from './owner';
import { expect, test } from '@playwright/test';
import { spawn, type ChildProcess } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

test('reads, exports and reopens host diagnostics on desktop and mobile', async ({ browser, request }) => {
  const binary = process.env.VIBESHINE_TEST_CORE;
  if (!binary) throw new Error('Set VIBESHINE_TEST_CORE to the built core executable.');
  const port = Number(process.env.VIBESHINE_TEST_PORT ?? 48989);
  const url = `https://127.0.0.1:${port + 1}`;
  const directory = await mkdtemp(join(tmpdir(), 'vibe-diagnostics-'));
  const password = randomBytes(18).toString('base64url');
  let host: ChildProcess | undefined;

  async function start() {
    const child = spawn(binary!, ['serve', join(directory, 'state.sqlite'), '--init-port', String(port)], {
      env: { ...process.env, STREAMING_WEB_DIR: resolve('dist') },
      stdio: ['ignore', 'ignore', 'pipe'],
    });
    host = child;
    await new Promise<void>((ready, reject) => {
      let output = '';
      child.once('error', reject);
      child.once('exit', (code) => reject(new Error(`Core exited ${code}: ${output}`)));
      child.stderr!.on('data', (data) => {
        output += data;
        if (output.includes(`Web console ${url}/`)) ready();
      });
    });
  }

  async function stop() {
    if (host && host.exitCode === null && host.signalCode === null) {
      const exited = once(host, 'exit');
      host.kill();
      await exited;
    }
  }

  try {
    await start();
    expect((await request.get(url + '/api/diagnostics')).status()).toBe(401);
    const page = await browser.newPage({ ignoreHTTPSErrors: true });
    await page.goto(url);
    await page.getByLabel('Username').fill('diagnostic-operator');
    await page.getByLabel('Password', { exact: true }).fill(password);
    await page.getByLabel('Confirm password').fill(password);
    await page.getByRole('button', { name: 'Create User' }).click();
    const owner = await saveFixtureCodes(page);
    await expect(page.getByRole('heading', { name: 'Overview' })).toBeVisible();

    const csrf = (await (await page.request.get(url + '/api/csrf-token')).json()).csrf_token;
    async function token(path: string) {
      const reply = await owner.request('POST', url + '/api/token', {
        headers: { 'X-CSRF-Token': csrf },
        data: { scopes: [{ path, methods: ['GET'] }] },
      });
      expect(reply.ok()).toBeTruthy();
      return { Authorization: 'Bearer ' + (await reply.json()).token };
    }
    const metadata = await token('/api/metadata');
    expect((await request.get(url + '/api/diagnostics', { headers: metadata })).status()).toBe(403);
    const grant = await token('/api/diagnostics');

    // Rejected management calls already produce a structured SDK warning.
    expect((await page.request.patch(url + '/api/config', { data: { port: 32000 } })).status()).toBe(400);
    await page.getByRole('link', { name: 'Diagnostics' }).click();
    await expect(page.getByRole('heading', { name: 'Active actions' })).toBeVisible();
    await expect(page.getByText('Invalid CSRF token', { exact: true })).toBeVisible();
    await page.getByRole('combobox', { name: 'Plugin' }).selectOption('amaterasu-core', { timeout: 5000 });
    const warning = page.getByRole('listitem').filter({ hasText: 'Invalid CSRF token' });
    const logs = warning.getByRole('link', { name: 'Open plugin logs' });
    await expect(logs).toHaveAttribute('href', /\/logs\?plugin=amaterasu-core(?:&|$)/);
    const [download] = await Promise.all([
      page.waitForEvent('download'),
      page.getByRole('button', { name: 'Download report' }).click(),
    ]);
    expect(download.suggestedFilename()).toBe('amaterasu-diagnostics.json');
    const report = JSON.parse(await readFile(await download.path(), 'utf8'));
    expect(report.schema).toBe(1);
    expect(report.incidents).toContainEqual(expect.objectContaining({
      kind: 'warning',
      action_id: expect.any(Number),
      warning: expect.objectContaining({ plugin: 'amaterasu-core', operation: 'web.admin', reason: 'Invalid CSRF token' }),
    }));

    await logs.click();
    await expect(page.locator('#log-plugin')).toHaveValue('amaterasu-core');
    const record = page.locator('.log-record').filter({ hasText: 'Invalid CSRF token' }).first();
    // The persistent log writer can flush after the first five-second poll.
    await expect(record.locator('.log-plugin')).toHaveText('amaterasu-core', { timeout: 16000 });

    const dataPath = join(directory, 'state.sqlite.logs', 'diagnostics');
    await expect.poll(async () => {
      const checkpoints = await Promise.all([0, 1].map(async (slot) =>
        (await readFile(join(dataPath, `incidents-${slot}.json`), 'utf8').catch(() => ''))));
      return checkpoints.some((checkpoint) => checkpoint.includes('Invalid CSRF token'));
    }).toBe(true);
    await stop();
    await start();
    await expect.poll(async () => {
      const after = await request.get(url + '/api/diagnostics', { headers: grant });
      const recovered = await after.json();
      return recovered.run !== report.run
        && recovered.incidents.some((entry: { run: string; kind: string; warning?: { plugin: string; reason: string } }) =>
          entry.run === report.run && entry.kind === 'warning'
          && entry.warning?.plugin === 'amaterasu-core' && entry.warning.reason === 'Invalid CSRF token');
    }).toBe(true);
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(url + '/diagnostics');
    const signIn = page.getByRole('button', { name: 'Sign In' });
    await expect(signIn.or(page.getByRole('heading', { name: 'Warnings and failures' }))).toBeVisible();
    if (await signIn.isVisible()) {
      await page.getByLabel('Username').fill('diagnostic-operator');
      await page.getByLabel('Password', { exact: true }).fill(password);
      await signIn.click();
      await expect(signIn).toBeHidden();
      await expect(page.getByRole('heading', { name: 'Overview' }).or(page.getByRole('heading', { name: 'Warnings and failures' }))).toBeVisible();
      await page.goto(url + '/diagnostics');
    }
    await expect(page.getByRole('heading', { name: 'Warnings and failures' })).toBeVisible();
    await expect(page.getByText('Invalid CSRF token', { exact: true })).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);
    await page.close();
  } finally {
    await stop();
    await rm(directory, { recursive: true, force: true });
  }
});

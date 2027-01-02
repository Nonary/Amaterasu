import { expect, test, type Page, type Route } from '@playwright/test';
import type { PluginPackage } from '../composables/usePackageUpdates';
import { preview, type PreviewServer } from 'vite';
import { packageLayout } from './packageLayout';

let server: PreviewServer;
let origin: string;

test.beforeAll(async () => {
  server = await preview({ preview: { host: '127.0.0.1', port: 0 } });
  const address = server.httpServer.address();
  if (!address || typeof address === 'string') throw new Error('Vite did not open a TCP listener');
  origin = `http://127.0.0.1:${address.port}`;
});

test.afterAll(async () => {
  if (server) await new Promise<void>((resolve) => server.httpServer.close(() => resolve()));
});

test('plugin forms isolate declarations, validate edits, and resolve a stale saved revision', async ({ page }) => {
  const literal = '<img src="/plugin-content" onerror="window.pluginRan=1">';
  const documentation = 'javascript:window.pluginRan=1';
  const pluginId = `publisher-${'a'.repeat(64)}.virtual-screen`;
  const plugin = {
    id: pluginId,
    title: 'Virtual screen',
    revision: 1,
    fields: [
      { key: 'enabled', kind: 'boolean', label: 'Enabled', default: false },
      { key: 'screens', kind: 'integer', label: 'Screens', default: 2, min: 1, max: 8 },
      { key: 'scale', kind: 'number', label: 'Scale', default: 1, min: 0.5, max: 3, step: 0.5 },
      { key: 'label', kind: 'text', label: 'Screen label', default: '', maxLength: 2 },
      { key: 'mode', kind: 'choice', label: 'Display mode', default: 'single', options: [
        { value: 'single', label: 'Single screen' }, { value: 'extend', label: 'Extend desktop' },
      ] },
    ],
    components: [{
      kind: 'group', title: 'Display', children: [
        { kind: 'text', text: literal },
        ...['enabled', 'screens', 'scale', 'label', 'mode'].map((key) => ({ kind: 'field', key })),
      ],
    }],
    values: { enabled: false, screens: 2, scale: 1, label: '', mode: 'single' },
    invalidFields: [] as string[],
  };
  const invalidPlugin = {
    ...plugin,
    id: 'invalid-plugin',
    title: 'Invalid plugin',
    components: [{ ...plugin.components[0], innerHTML: literal }],
  };
  const mutations: unknown[] = [];
  let failNextSave = true;
  const errors: Error[] = [];
  page.on('pageerror', (error) => errors.push(error));
  await page.route('**/api/**', async (route) => {
    const request = route.request();
    switch (new URL(request.url()).pathname) {
      case '/api/auth/status':
        return route.fulfill({ json: { authenticated: true, credentials_configured: true, login_required: false } });
      case '/api/csrf-token':
        return route.fulfill({ json: { csrf_token: 'authorized-operator' } });
      case '/api/plugins/permissions':
        return route.fulfill({ json: { reviews: [] } });
      case '/api/plugins/updates':
        return route.fulfill({ json: { packages: [], revision: 0, mode: 'off' } });
      case '/api/plugins/settings':
        return route.fulfill({ json: { plugins: [plugin, invalidPlugin] } });
      case `/api/plugins/settings/${pluginId}`: {
        const body = request.postDataJSON();
        mutations.push({ method: request.method(), token: request.headers()['x-csrf-token'], body });
        if (failNextSave) {
          failNextSave = false;
          return route.fulfill({ status: 503, json: { error: 'temporarily unavailable' } });
        }
        if (body.revision !== plugin.revision) return route.fulfill({ status: 409, json: { error: 'conflict' } });
        plugin.revision += 1;
        Object.assign(plugin.values, body.values);
        plugin.invalidFields = [];
        return route.fulfill({ json: plugin });
      }
      case '/api/drivers':
        return route.fulfill({ json: { drivers: [{
          id: 'linux.vibeshine-drm', name: 'Vibeshine VKMS', requirement: 'required', state: 'missing',
          detail: 'The kernel module is missing.',
          install: { documentation, instructions: 'Run locally on the host.', command: 'sudo bash packaging/linux/install-vkms' },
          requestedBy: [{ module: 'virtual-screen', publisher: 'a'.repeat(64), requirement: 'required' }],
        }] } });
      default:
        return route.fulfill({ json: {} });
    }
  });

  await page.goto(`${origin}/plugins`);
  await expect(page.getByRole('heading', { name: 'Plugins' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Virtual screen' })).toBeVisible();
  await expect(page.getByText(literal, { exact: true })).toBeVisible();
  await expect(page.locator('img[src="/plugin-content"]')).toHaveCount(0);
  await expect(page.getByText(/definitions are invalid/)).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Invalid plugin' })).toHaveCount(0);
  const drivers = page.getByRole('region', { name: 'Drivers' });
  await expect(drivers.getByText('Required', { exact: true })).toBeVisible();
  await expect(drivers.getByText('Missing', { exact: true })).toBeVisible();
  await expect(drivers.getByText('Required by virtual-screen')).toBeVisible();
  await drivers.getByText('Driver setup instructions').click();
  await expect(drivers.getByText('sudo bash packaging/linux/install-vkms')).toBeVisible();
  await expect(drivers.getByText(documentation)).toBeVisible();
  await expect(drivers.getByRole('link')).toHaveCount(0);

  const save = page.getByRole('button', { name: 'Save changes' });
  const screens = page.getByRole('spinbutton', { name: 'Screens' });
  await expect(save).toBeDisabled();
  await screens.fill('1.5');
  await expect(page.getByText(/Enter a whole number/)).toBeVisible();
  await expect(save).toBeDisabled();
  await screens.fill('2');
  await page.getByRole('switch', { name: 'Enabled' }).check();
  await page.getByRole('spinbutton', { name: 'Scale' }).fill('1.25');
  await page.getByRole('textbox', { name: 'Screen label' }).fill('🎮🖥');
  await page.getByRole('combobox', { name: 'Display mode' }).selectOption('extend');
  await expect(page.getByText('Unsaved changes')).toBeVisible();

  await save.click();
  await expect(page.getByText(/host could not confirm the save/)).toBeVisible();
  await expect(page.getByRole('textbox', { name: 'Screen label' })).toHaveValue('🎮🖥');
  await save.click();
  await expect(page.getByText('Plugin settings saved.')).toBeVisible();
  expect(mutations.slice(0, 2)).toEqual(Array(2).fill({
    method: 'PUT', token: 'authorized-operator',
    body: { revision: 1, values: { enabled: true, scale: 1.25, label: '🎮🖥', mode: 'extend' } },
  }));

  await screens.fill('3');
  plugin.revision += 1;
  plugin.values.screens = 4;
  await save.click();
  await expect(page.getByText(/saved settings changed/)).toBeVisible();
  await expect(screens).toHaveValue('3');
  await expect(save).toBeDisabled();
  const reload = page.getByRole('button', { name: 'Reload saved settings' });
  await reload.click();
  await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();
  await expect(screens).toHaveValue('3');

  const navigationPrompt = page.waitForEvent('dialog');
  const navigation = page.getByRole('link', { name: 'Overview', exact: true }).click();
  await (await navigationPrompt).dismiss();
  await navigation;
  await expect(page).toHaveURL(`${origin}/plugins`);
  await reload.click();
  await page.getByRole('button', { name: 'Discard edits and reload' }).click();
  await expect(screens).toHaveValue('4');
  await expect(save).toBeDisabled();

  plugin.revision += 1;
  plugin.values.screens = 5;
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await expect(screens).toHaveValue('5');
  await screens.fill('6');
  plugin.revision += 1;
  plugin.values.screens = 7;
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  await expect(page.getByText(/saved settings changed/)).toBeVisible();
  await expect(screens).toHaveValue('6');
  await reload.click();
  await page.getByRole('button', { name: 'Discard edits and reload' }).click();
  await expect(screens).toHaveValue('7');

  plugin.revision += 1;
  plugin.invalidFields = ['scale'];
  plugin.values.scale = 1;
  const repairRevision = plugin.revision;
  await reload.click();
  await expect(page.getByText('Replacement value', { exact: true })).toBeVisible();
  await save.click();
  await expect(page.getByText('Plugin settings saved.')).toBeVisible();
  expect(mutations.at(-1)).toMatchObject({ body: { revision: repairRevision, values: { scale: 1 } } });
  expect(errors).toEqual([]);
});

test('the built-in Virtual Screen checks the saved capture source', async ({ page }) => {
  const builtin = {
    id: 'streaming.virtual-screen',
    title: 'Virtual Screen capture',
    revision: 0,
    fields: [{ key: 'connector', kind: 'integer', label: 'Virtual connector number', default: 1, min: 1 }],
    components: [{ kind: 'field', key: 'connector' }],
    values: { connector: 1 },
  };
  const signed = {
    ...builtin,
    id: `publisher-${'a'.repeat(64)}.${builtin.id}`,
    title: 'Signed settings plugin',
  };
  const initialRevision = builtin.revision;
  const requests: unknown[] = [];
  let finishFirstCheck!: () => void;
  const firstCheck = new Promise<void>((resolve) => (finishFirstCheck = resolve));
  let finishStaleCheck!: () => void;
  const staleCheck = new Promise<void>((resolve) => (finishStaleCheck = resolve));
  const diagnostic = 'No fresh presentation from the saved connector. <img src="/plugin-content">';
  const staleDiagnostic = 'The saved Virtual Screen settings changed. Reload them before checking capture.';

  await page.route('**/api/**', async (route) => {
    const request = route.request();
    switch (new URL(request.url()).pathname) {
      case '/api/auth/status':
        return route.fulfill({ json: { authenticated: true, credentials_configured: true, login_required: false } });
      case '/api/csrf-token':
        return route.fulfill({ json: { csrf_token: 'authorized-operator' } });
      case '/api/plugins/permissions':
        return route.fulfill({ json: { reviews: [] } });
      case '/api/plugins/updates':
        return route.fulfill({ json: { packages: [], revision: 0, mode: 'off' } });
      case '/api/plugins/settings':
        return route.fulfill({ json: { plugins: [builtin, signed] } });
      case `/api/plugins/settings/${builtin.id}`:
        builtin.revision += 1;
        builtin.values.connector = request.postDataJSON().values.connector;
        return route.fulfill({ json: builtin });
      case '/api/drivers':
        return route.fulfill({ json: { drivers: [] } });
      case '/api/capture/check':
        requests.push({ method: request.method(), token: request.headers()['x-csrf-token'], body: request.postDataJSON() });
        if (requests.length === 1) {
          await firstCheck;
          return route.fulfill({ json: { frame: { width: 1920, height: 1080, fourcc: 0x34325258, planes: 1 } } });
        }
        if (requests.length === 2) return route.fulfill({ status: 503, json: { status: false, error: diagnostic } });
        if (requests.length === 4) {
          await staleCheck;
          return route.fulfill({ json: { frame: { width: 1920, height: 1080, fourcc: 0x34325258, planes: 1 } } });
        }
        if (requests.length === 5) return route.fulfill({ status: 409, json: { status: false, error: staleDiagnostic } });
        return route.fulfill({ status: 409, json: { status: false } });
      default:
        return route.fulfill({ json: {} });
    }
  });

  await page.goto(`${origin}/plugins`);
  const form = page.getByRole('form', { name: builtin.title });
  const check = form.getByRole('button', { name: 'Check capture' });
  const connector = form.getByRole('spinbutton', { name: 'Virtual connector number' });
  await expect(page.getByRole('button', { name: 'Check capture' })).toHaveCount(1);
  await connector.fill('2');
  await expect(check).toBeDisabled();
  expect(requests).toEqual([]);
  await connector.fill('1');

  try {
    await check.click();
    await expect(form.getByRole('button', { name: 'Checking capture…' })).toBeDisabled();
  } finally {
    finishFirstCheck();
  }
  await expect(form.getByText('1920 × 1080 px, XR24, 1 plane')).toBeVisible();
  expect(requests[0]).toEqual({ method: 'POST', token: 'authorized-operator', body: { revision: initialRevision } });
  await check.click();
  await expect(form.getByText(diagnostic, { exact: true })).toBeVisible();
  await expect(form.locator('img')).toHaveCount(0);
  await check.click();
  await expect(form.getByText(/A capture check is already running/)).toBeVisible();

  try {
    await check.click();
    await expect(form.getByRole('button', { name: 'Checking capture…' })).toBeDisabled();
    await connector.fill('2');
    await form.getByRole('button', { name: 'Save changes' }).click();
    await expect(form.getByText('Plugin settings saved.')).toBeVisible();
  } finally {
    finishStaleCheck();
  }
  await expect(check).toBeEnabled();
  await expect(form.getByText('1920 × 1080 px, XR24, 1 plane')).toHaveCount(0);
  await check.click();
  await expect(form.getByText(staleDiagnostic)).toBeVisible();
  expect(requests[4]).toEqual({ method: 'POST', token: 'authorized-operator', body: { revision: initialRevision + 1 } });
});

const bundle: PluginPackage = {
  id: 'vibeshine-core', installed: '3.0.0', available: null, managed: true,
  checked: true, restartRequired: false, downloaded: false, error: null,
};
const checked = { mode: 'off', revision: 0, lastCheck: Math.floor(Date.now() / 1000) };
const plugin = {
  id: 'streaming.display', title: 'Display management', revision: 0,
  fields: [{ key: 'name', kind: 'text', label: 'Display name', default: '', maxLength: 32 }],
  components: [{ kind: 'field', key: 'name' }], values: { name: 'Monitor' },
};

async function openPackages(page: Page, updates: (route: Route) => Promise<void>, active = false, plugins = [plugin],
    coreUpdates?: (route: Route) => Promise<void>, platform = 'linux') {
  await page.route('**/api/**', (route) => {
    switch (new URL(route.request().url()).pathname) {
      case '/api/auth/status':
        return route.fulfill({ json: { authenticated: true, credentials_configured: true, login_required: false } });
      case '/api/csrf-token':
        return route.fulfill({ json: { csrf_token: 'authorized-operator' } });
      case '/api/plugins/permissions':
        return route.fulfill({ json: { reviews: [] } });
      case '/api/core-updates':
        return coreUpdates ? coreUpdates(route) : route.fulfill({ json: { busy: false, report: null, error: null } });
      case '/api/plugins/updates':
        return updates(route);
      case '/api/metadata':
        return route.fulfill({ json: { version: '3.0.0', platform, release_updates: false } });
      case '/api/session/status':
        return route.fulfill({ json: { activeSessions: active ? 1 : 0 } });
      case '/api/drivers':
        return route.fulfill({ json: { drivers: [] } });
      case '/api/plugins/settings':
        return route.fulfill({ json: { plugins } });
      default:
        return route.fulfill({ json: {} });
    }
  });
  await page.goto(origin + '/plugins');
  return page.getByRole('region', { name: 'Package updates' });
}

test('core modules check, update and roll back independently of worker updates', async ({ page }) => {
  const module = { id: 'host.management.console', configured: true, bundled: '1.0.0', selected: '1.0.0',
    available: null as string | null, can_rollback: false, error: null as string | null, changed: false };
  const other = { ...module, id: 'host.input.devices' };
  const report = { mode: 'off', last_check: null as number | null, next_check: null as number | null,
    modules: [module, other, { ...module, id: 'host.input.pointer', configured: false }] };
  const changes: unknown[] = [];
  const errors: Error[] = [];
  page.on('pageerror', (error) => errors.push(error));
  await openPackages(page, (route) => {
    expect(route.request().method()).toBe('GET');
    return route.fulfill({ json: { ...checked, packages: [{ ...bundle, available: '3.1.0' }] } });
  }, false, [plugin], async (route) => {
    const request = route.request();
    if (request.method() === 'POST') {
      expect(request.headers()['x-csrf-token']).toBe('authorized-operator');
      const body = request.postDataJSON();
      changes.push(body);
      const previous = JSON.parse(JSON.stringify(report));
      module.changed = false;
      if (body.action === 'policy') {
        report.mode = body.mode;
        report.next_check = body.mode === 'off' ? null : 2000000000;
      } else if (body.action === 'check') {
        module.available = '1.1.0';
        if (!body.id) other.available = '1.1.0';
        report.last_check = 1800000000;
      } else if (body.action === 'update') {
        Object.assign(module, { selected: '1.1.0', available: null, can_rollback: true, changed: true });
        if (!body.id) Object.assign(other, { available: null, error: 'Signed release failed verification.' });
      } else if (body.action === 'rollback') {
        Object.assign(module, { selected: '1.0.0', can_rollback: false, changed: true });
      }
      return route.fulfill({ json: { busy: true, report: previous, error: null } });
    }
    return route.fulfill({ json: { busy: false, report, error: null } });
  });
  const panel = page.getByRole('region', { name: 'Core module updates' });
  const check = panel.getByRole('button', { name: 'Check host.management.console' });
  const mode = panel.getByLabel('Automatic module updates');
  await expect(mode).toHaveValue('off');
  await mode.selectOption('check');
  await expect(panel.getByText(/Next check/)).toBeVisible();
  await expect(mode).toHaveValue('check');
  await check.click();
  await expect(mode).toBeDisabled();
  await expect(panel.getByText('Selected 1.0.0 → 1.1.0')).toHaveCount(1);
  await expect(page.locator('.package-count')).toHaveText('2');
  await panel.getByRole('button', { name: 'Update host.management.console' }).click();
  const rollback = panel.getByRole('button', { name: 'Roll back host.management.console' });
  await expect(rollback).toBeVisible();
  await expect(panel.getByText("Selection updated")).toBeVisible();
  await expect(page.locator('.package-count')).toHaveText('1');
  await rollback.click();
  await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();
  await rollback.click();
  await page.getByRole('dialog').getByRole('button', { name: 'Roll back' }).click();
  await expect(rollback).toHaveCount(0);
  await panel.getByRole('button', { name: 'Check all' }).click();
  await expect(panel.getByText('2 updates available')).toBeVisible();
  await panel.scrollIntoViewIfNeeded();
  await packageLayout(page, 'core-modules');
  await panel.getByRole('button', { name: 'Update all' }).click();
  await expect(panel.getByText('Signed release failed verification.')).toBeVisible();
  await expect(rollback).toBeEnabled();
  await page.setViewportSize({ width: 320, height: 720 });
  await panel.getByText('1 module without a source').click();
  await expect(panel.getByText('host.input.pointer')).toBeVisible();
  await expect(panel.getByRole('button', { name: 'Check host.input.pointer' })).toHaveCount(0);
  await packageLayout(page, 'core-modules-mobile');
  await mode.selectOption('install');
  await expect(mode).toBeEnabled();
  await expect(mode).toHaveValue('install');
  await mode.selectOption('off');
  await expect(mode).toBeEnabled();
  await expect(mode).toHaveValue('off');
  expect(changes).toEqual([
    { action: 'policy', mode: 'check' }, { action: 'check', id: 'host.management.console' },
    { action: 'update', id: 'host.management.console' }, { action: 'rollback', id: 'host.management.console' },
    { action: 'check' }, { action: 'update' }, { action: 'policy', mode: 'install' }, { action: 'policy', mode: 'off' },
  ]);
  expect(errors).toEqual([]);
});

test('core module channels preserve the automatic policy and show independent version selections', async ({ page }) => {
  const versions = { stable: '1.0.0', 'pre-release': '1.2.0' };
  let channel: keyof typeof versions = 'stable';
  const changes: unknown[] = [];
  await openPackages(page, (route) => route.fulfill({ json: { ...checked, packages: [] } }),
    false, [plugin], async (route) => {
      const request = route.request();
      const report = { channel, mode: 'check', last_check: null, next_check: null,
        modules: [{ id: 'host.management.console', configured: true, published: channel !== 'stable', bundled: '1.0.0', selected: versions[channel],
          available: null, can_rollback: channel !== 'stable', changed: false, error: null }] };
      if (request.method() === 'POST') {
        expect(request.headers()['x-csrf-token']).toBe('authorized-operator');
        const body = request.postDataJSON();
        changes.push(body);
        channel = body.channel;
        return route.fulfill({ json: { busy: true, report, error: null } });
      }
      return route.fulfill({ json: { busy: false, report, error: null } });
    });
  const panel = page.getByRole('region', { name: 'Core module updates' });
  const select = panel.getByLabel('Module release channel');
  await expect(select).toHaveValue('stable');
  await expect(select.locator('option')).toHaveText(['Stable', 'Pre-Release']);
  await expect(panel.getByText(/Pre-Release.*daily.*Stable/)).toBeVisible();
  await expect(panel.getByText(/No compatible releases/)).toBeVisible();
  await panel.scrollIntoViewIfNeeded();
  await packageLayout(page, 'core-channels');
  for (const next of ['pre-release', 'stable'] as const) {
    await select.selectOption(next);
    await expect(select).toBeEnabled();
    await expect(select).toHaveValue(next);
    await expect(panel.getByText('Selected ' + versions[next], { exact: false })).toBeVisible();
    await expect(panel.getByLabel('Automatic module updates')).toHaveValue('check');
    if (next === 'pre-release') {
      await page.reload();
      await expect(select).toHaveValue('pre-release');
      await page.setViewportSize({ width: 320, height: 720 });
      await select.scrollIntoViewIfNeeded();
      await packageLayout(page, 'core-channels-mobile');
    }
  }
  expect(changes).toEqual(['pre-release', 'stable'].map((channel) => ({ action: 'channel', channel })));
});

test('Windows setup shares its channel with the signed host console and keeps automatic updates off', async ({ page }) => {
  const report = { channel: 'pre-release', mode: 'off', last_check: null, next_check: null,
    modules: [{ id: 'amaterasu.host', configured: true, bundled: '25', selected: '25',
      available: null, can_rollback: false, changed: false, error: null }] };
  await openPackages(page, (route) => route.fulfill({ json: { ...checked, packages: [] } }),
    false, [plugin], async (route) => {
      if (route.request().method() === 'POST') {
        expect(route.request().postDataJSON()).toEqual({ action: 'channel', channel: 'stable' });
        report.channel = 'stable';
      }
      return route.fulfill({ json: { report, busy: false, error: null } });
    }, 'windows');
  const channel = page.getByLabel('Installer and module release channel');
  await expect(channel).toHaveValue('pre-release');
  await channel.selectOption('stable');
  await expect(channel).toBeEnabled();
  await page.reload();
  await expect(channel).toHaveValue('stable');
  await expect(page.getByLabel('Automatic module updates')).toHaveValue('off');
});

test('uncertain core module requests refresh status without retrying a selection', async ({ page }) => {
  const report = { mode: 'off', channel: null, last_check: null, next_check: null,
    modules: [{ id: 'host.management.console', configured: true, selected: '1.0.0', bundled: '1.0.0', available: '1.1.0',
      can_rollback: false, error: null }] };
  let posts = 0;
  await openPackages(page, (route) => route.fulfill({ json: { ...checked, packages: [] } }),
    false, [plugin], async (route) => {
      if (route.request().method() === 'POST') {
        posts += 1;
        if (posts === 1) return route.fulfill({ status: 409, json: {} });
        Object.assign(report.modules[0], { available: null, selected: '1.1.0', can_rollback: true });
        return route.abort();
      }
      return route.fulfill({ json: { report, busy: false, error: null } });
    });
  const panel = page.getByRole('region', { name: 'Core module updates' });
  const update = panel.getByRole('button', { name: 'Update host.management.console' });
  await expect(update).toBeEnabled();
  await expect(panel.getByLabel('Module release channel')).toHaveCount(0);
  await update.click();
  await expect(panel.getByText(/Another update or settings change/)).toBeVisible();
  await update.click();
  await expect(panel.getByText(/could not confirm/)).toBeVisible();
  await expect(panel.getByText(/Selected 1.1.0/)).toBeVisible();
  expect(posts).toEqual(2);
});

test('core modules without pins show the bundled inventory without update controls', async ({ page }) => {
  const report = { mode: 'off', last_check: null, next_check: null,
    modules: [{ id: 'host.management.console', configured: false, selected: '1.0.0', bundled: '1.0.0', available: null,
      can_rollback: false, changed: false, error: null }] };
  await openPackages(page, (route) => route.fulfill({ json: { ...checked, packages: [] } }),
    false, [plugin], async (route) => {
      expect(route.request().method()).toBe('GET');
      return route.fulfill({ json: { report, busy: false, error: null } });
    });
  const panel = page.getByRole('region', { name: 'Core module updates' });
  await panel.getByText('1 module without a source').click();
  await expect(panel.getByText(/STREAMING_MODULES/)).toBeVisible();
  await expect(panel.getByText('Bundled 1.0.0')).toBeVisible();
  await expect(panel.getByRole('button')).toHaveCount(0);
  await expect(panel.getByRole('combobox')).toHaveCount(0);
});

test('an unconfigured host explains setup without enabling an update or hiding plugin settings', async ({ page }) => {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', { value: {
      writeText: (text: string) => { sessionStorage.setItem('example', text); },
    } });
  });
  const panel = await openPackages(page, (route) => {
    expect(route.request().method()).toBe('GET');
    return route.fulfill({ json: { mode: 'off', revision: 0, packages: [{ ...bundle, managed: false, checked: false }] } });
  });
  await expect(panel.getByText('No update sources configured')).toBeVisible();
  await expect(panel.getByRole('combobox')).toHaveCount(0);
  await expect(panel.getByRole('button', { name: 'Check for updates' })).toHaveCount(0);
  await expect(page.getByRole('textbox', { name: 'Display name' })).toBeVisible();
  await packageLayout(page, 'setup');
  await page.setViewportSize({ width: 320, height: 720 });
  await panel.getByRole('button', { name: 'Set up updates' }).press('Enter');
  await expect(panel.getByText('VIBESHINE_BUNDLE_UPDATES')).toBeVisible();
  await packageLayout(page, 'setup-mobile');
  await panel.getByRole('button', { name: 'Copy example' }).click();
  await expect(panel.getByText('Example copied.')).toBeVisible();
  expect(await page.evaluate(() => JSON.parse(sessionStorage.getItem('example')!))).toMatchObject({
    pinned_key: 'distribution.pub.pem', updates: { version: '3.0.0' },
  });
  await panel.getByText('Installed packages (1)').click();
  await expect(panel.getByText('3.0.0', { exact: true })).toBeVisible();
  await panel.getByRole('button', { name: 'Built-in plugins' }).click();
  await expect(panel.getByText(/Includes Display management/)).toBeVisible();
});

test('a stale policy refreshes without overwriting another edit and recovers from a lost response', async ({ page }) => {
  const changes: unknown[] = [];
  let mode = 'off';
  let revision = 0;
  let offline = true;
  const panel = await openPackages(page, (route) => {
    if (offline) return route.fulfill({ status: 503, json: {} });
    if (route.request().method() === 'PUT') {
      changes.push(route.request().postDataJSON());
      revision += 1;
      if (revision === 1) {
        mode = 'check';
        return route.fulfill({ status: 409, json: { error: 'conflict' } });
      }
      mode = 'download';
      return route.abort();
    }
    return route.fulfill({ json: { ...checked, mode, revision, packages: [bundle] } });
  });
  await expect(panel.getByText('Package status unavailable')).toBeVisible();
  offline = false;
  await panel.getByRole('button', { name: 'Try again' }).click();
  await expect(panel.getByText('All managed packages are up to date')).toBeVisible();
  const modeSelect = panel.getByLabel('Automatic updates');
  await packageLayout(page, 'current');
  await modeSelect.selectOption('install');
  await expect(modeSelect).toHaveValue('check');
  await expect(panel.getByText(/Another update or settings change/)).toBeVisible();
  await modeSelect.selectOption('download');
  await expect(modeSelect).toHaveValue('download');
  await expect(panel.getByText(/could not confirm/)).toBeVisible();
  await panel.getByRole('button', { name: 'Dismiss update notice' }).click();
  await expect(panel.getByText(/could not confirm/)).toHaveCount(0);
  expect(changes).toEqual([{ mode: 'install', revision: 0 }, { mode: 'download', revision: 1 }]);
});

test('progress, mixed results and a targeted retry keep the installed and cached versions visible', async ({ page }) => {
  await page.emulateMedia({ colorScheme: 'dark', reducedMotion: 'reduce' });
  const worker = { ...bundle, id: 'example.observer', available: '3.0.1', downloaded: true };
  const installed = { ...bundle, installed: '3.1.0', restartRequired: true };
  const mutations: unknown[] = [];
  let phase = 'transfer';
  const panel = await openPackages(page, (route) => {
    if (route.request().method() === 'POST') {
      mutations.push(route.request().postDataJSON());
      phase = 'complete';
    }
    const packages = [
      installed, { ...worker, error: phase === 'failed' ? 'repository' : null },
      { ...bundle, id: 'third.party', checked: false, managed: false, installed: null },
    ];
    const job = phase === 'running' || phase === 'transfer' ? {
      busy: 'install', processing: worker.id, progress: {
        position: 2, total: 2,
        ...(phase === 'transfer' ? { phase: 'download', received: 1048576, size: 4194304 } : { phase: 'verify' }),
      },
    } : {};
    return route.fulfill({ json: { ...checked, ...job, packages, mode: 'install', nextCheck: checked.lastCheck + 21600 } });
  }, true);
  await expect(panel.getByText('Downloading example.observer…')).toBeVisible();
  await expect(panel.getByText('Package 2 of 2')).toBeVisible();
  await expect(panel.getByRole('progressbar')).toHaveAttribute('value', '1048576');
  await expect(panel.getByText(/25%/)).toBeVisible();
  await expect(panel.getByLabel('Automatic updates')).toBeDisabled();
  await expect(panel.getByText('Downloading', { exact: true })).toBeVisible();
  await expect(panel.getByRole('button', { name: 'Install example.observer' })).toHaveCount(0);
  await expect(panel.getByText(/Signed installations restart automatically when idle/)).toHaveCount(0);
  await packageLayout(page, 'progress');
  phase = 'running';
  await expect(panel.getByText('Verifying example.observer…')).toBeVisible();
  await expect(panel.getByRole('progressbar')).toHaveAttribute('value', '1');
  phase = 'failed';
  await expect(panel.getByText('1 package needs attention')).toBeVisible();
  await expect(panel.getByText('Downloaded', { exact: true })).toBeVisible();
  await expect(panel.getByText(/still install the verified download/)).toBeVisible();
  await expect(panel.getByText(/Waiting for all active and paused sessions to end before restarting/)).toBeVisible();
  await expect(panel.getByRole('button', { name: 'Install example.observer' })).toBeEnabled();
  await expect(panel.getByRole('listitem').first()).toContainText('example.observer');
  await packageLayout(page, 'mixed');
  await page.setViewportSize({ width: 375, height: 900 });
  await packageLayout(page, 'mixed-mobile');
  await panel.getByRole('button', { name: 'Retry check for example.observer' }).press('Enter');
  await expect(panel.getByText('1 package needs attention')).toHaveCount(0);
  await expect(panel.getByText('1 update ready to install')).toBeVisible();
  await expect(panel.getByText('Installed', { exact: true })).toBeVisible();
  await expect(panel.getByText('1 update ready to install').locator('..')).toBeFocused();
  expect(mutations).toEqual([{ action: 'check', id: worker.id }]);
});

test('Update all starts one install for new and previously downloaded packages', async ({ page }) => {
  const requests: unknown[] = [];
  const offers = [
    { ...bundle, available: '3.0.1' },
    { ...bundle, id: 'example.observer', available: '3.1.0', downloaded: true },
  ];
  const panel = await openPackages(page, (route) => {
    if (route.request().method() === 'POST') requests.push(route.request().postDataJSON());
    const packages = requests.length ? offers.map((pkg) => ({
      ...pkg, installed: pkg.available, downloaded: false, available: null, restartRequired: true,
    })) : offers;
    return route.fulfill({ json: { ...checked, packages } });
  }, true);
  await expect(panel.getByText('1 ready to install')).toBeVisible();
  await expect(panel.getByRole('button', { name: 'Download all' })).toBeEnabled();
  await panel.getByRole('button', { name: 'Update all (2)' }).click();
  await expect(panel.getByText('2 updates installed')).toBeVisible();
  await expect(panel.getByText(/Waiting for all active and paused sessions to end before restarting/)).toBeVisible();
  expect(requests).toEqual([{ action: 'install' }]);
});

test('names come from the matching publisher and jumping to a plugin preserves unsaved changes', async ({ page }) => {
  const id = 'example.audio';
  const signed = { ...plugin, title: 'Studio audio', id: 'publisher-' + 'a'.repeat(64) + '.' + id };
  const namesake = { ...plugin, title: 'Other publisher', id: 'publisher-' + 'b'.repeat(64) + '.' + id };
  const packages = [bundle, { ...bundle, id, settingsId: signed.id, available: '3.1.0' }];
  const panel = await openPackages(page, (route) => route.fulfill({ json: { ...checked, packages } }),
    false, [plugin, namesake, signed]);
  await expect(panel.getByText(signed.title, { exact: true })).toBeVisible();
  await expect(panel.getByText(namesake.title)).toHaveCount(0);
  await expect(panel.getByRole('button', { name: 'Update Studio audio (example.audio)' })).toBeVisible();
  const draft = page.getByRole('form', { name: plugin.title }).getByLabel('Display name');
  await draft.fill('Unsaved monitor');
  const jump = page.getByRole('combobox', { name: 'Jump to settings' });
  await jump.selectOption(signed.id);
  await expect(page.getByRole('form', { name: signed.title })).toBeFocused();
  await expect(jump).toHaveValue('');
  await jump.selectOption(plugin.id);
  await expect(draft).toHaveValue('Unsaved monitor');
});

test('an unanswered install is reconciled once and never repeated during an active session', async ({ page }) => {
  const requests: unknown[] = [];
  const panel = await openPackages(page, (route) => {
    if (route.request().method() === 'POST') {
      requests.push(route.request().postDataJSON());
      return route.abort();
    }
    const pkg = requests.length
      ? { ...bundle, installed: '3.0.1', restartRequired: true }
      : { ...bundle, available: '3.0.1', downloaded: true, checked: false, error: 'repository' };
    return route.fulfill({ json: { ...checked, packages: [pkg] } });
  }, true);
  await expect(panel.getByText(/Your active and paused sessions are preserved/)).toBeVisible();
  await panel.getByRole('button', { name: 'Install Built-in plugins' }).click();
  await expect(panel.getByText(/could not confirm/)).toBeVisible();
  await expect(panel.getByText('1 update installed')).toBeVisible();
  await expect(panel.getByText(/Waiting for all active and paused sessions to end before restarting/)).toBeVisible();
  await expect(panel.getByRole('button', { name: /Install/ })).toHaveCount(0);
  await page.reload();
  await expect(panel.getByText('3.0.1', { exact: true })).toBeVisible();
  expect(requests).toEqual([{ action: 'install', id: bundle.id }]);
});

test('long package IDs and versions fit with compact and mobile navigation', async ({ page }) => {
  const id = 'observer.' + 'a'.repeat(119);
  const packages = [
    { ...bundle, available: '3.2.1' },
    { ...bundle, id, installed: '18446744073709551614.0.1', available: '18446744073709551615.0.0' },
  ];
  await page.setViewportSize({ width: 850, height: 950 });
  const panel = await openPackages(page, (route) => route.fulfill({ json: { ...checked, packages } }));
  await expect(panel.getByText(id)).toBeVisible();
  await expect(page.getByRole('link', { name: /Plugins.*2 updates available/ })).toBeVisible();
  await packageLayout(page, 'compact');
  for (const width of [320, 360, 375, 390, 600, 704, 768, 801, 1024]) {
    await page.setViewportSize({ width, height: 980 });
    await packageLayout(page, 'long-' + width);
    const actions = panel.getByRole('button', { name: /^(Check again|Download all|Update all|Download only · Built-in plugins|Update Built-in plugins)/ });
    const boxes = await actions.evaluateAll((buttons) => buttons.map((button) => {
      const { top, height, width } = button.getBoundingClientRect();
      const label = document.createRange();
      label.selectNodeContents(button.querySelector('span')!);
      return { top, height, width, lines: label.getClientRects().length };
    }));
    expect(boxes).toHaveLength(5);
    expect(boxes[0].top).toBeCloseTo(boxes[1].top);
    expect(boxes[0].top).toBeCloseTo(boxes[2].top);
    expect(boxes[3].top).toBeCloseTo(boxes[4].top);
    expect(boxes.every((b) => b.lines <= 1), `button labels at ${width}px`).toBeTruthy();
    if (width <= 390) {
      expect(boxes.every((b) => b.height >= 44 && b.width >= 44)).toBeTruthy();
      await expect(actions.first().locator('svg')).toBeVisible();
    }
  }
});

test('Windows controller choices match VHF and retain unsupported saved settings', async ({ page }) => {
  let model = 'auto';
  const profiles = ['auto', 'vhf_xbox', 'vhf_xbox_one', 'vhf_ds4', 'vhf_ds5', 'vhf_switch'];
  const writes: string[] = [];
  await page.route('**/api/**', async (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (path === '/api/config' && request.method() !== 'GET') writes.push(request.method());
    switch (path) {
      case '/api/auth/status':
        return route.fulfill({ json: { authenticated: true, credentials_configured: true, login_required: false } });
      case '/api/csrf-token':
        return route.fulfill({ json: { csrf_token: 'authorized-operator' } });
      case '/api/metadata':
        return route.fulfill({ json: { platform: 'windows', windows_build_number: 26100 } });
      case '/api/display-devices':
        return route.fulfill({ json: [] });
      case '/api/config':
        return route.fulfill({ json: { revision: 1, controller: true, gamepad: model } });
      case '/api/plugins/permissions':
        return route.fulfill({ json: { reviews: [] } });
      case '/api/plugins/updates':
        return route.fulfill({ json: { packages: [], revision: 0, mode: 'off' } });
      case '/api/plugins/settings':
        return route.fulfill({ json: { plugins: [] } });
      case '/api/drivers':
        return route.fulfill({ json: { drivers: [
          { id: 'windows.vibeshine-vhf-gamepad', name: 'Vibeshine VHF Gamepad', requirement: 'optional',
            state: 'ready', detail: 'Compatible controller profiles include DualSense and Xbox Series.' },
          { id: 'windows.sunshine-virtual-display', name: 'Sunshine Virtual Display', requirement: 'optional',
            state: 'missing', detail: 'No driver interface.', install: { instructions: 'Check the installed display driver.' } },
        ] } });
      default:
        return route.fulfill({ json: {} });
    }
  });

  await page.goto(`${origin}/settings?category=input#setting-gamepad`);
  const gamepad = page.locator('#setting-gamepad');
  const values = () => gamepad.locator('option').evaluateAll((items) =>
    items.map((item) => (item as HTMLOptionElement).value));
  await expect(gamepad).toHaveValue('auto');
  expect(await values()).toEqual(profiles);
  await expect(page.locator('#setting-gamepad-description')).toContainText('Plugins → Drivers');
  await expect(page.locator('#setting-keyboard_mouse_backend option')).toHaveCount(2);
  model = 'usbip_ds5';
  await page.reload();
  await expect(gamepad).toHaveValue(model);
  expect(await values()).toEqual([...profiles, model]);
  await expect(gamepad.locator('option:checked')).toContainText('Unsupported saved value');
  expect(writes).toEqual([]);

  await page.goto(`${origin}/plugins`);
  const drivers = page.getByRole('region', { name: 'Drivers' });
  await expect(drivers.getByText('Vibeshine VHF Gamepad')).toBeVisible();
  await expect(drivers.getByText('Optional', { exact: true })).toHaveCount(2);
  await expect(drivers.getByText('Ready', { exact: true })).toBeVisible();
  await expect(drivers.getByText('Sunshine Virtual Display')).toBeVisible();
  await expect(drivers.getByText('Missing', { exact: true })).toBeVisible();
  await drivers.getByText('Driver setup instructions').click();
  await expect(drivers.getByText('Check the installed display driver.')).toBeVisible();
  await expect(drivers.locator('pre')).toHaveCount(0);
});

test('permission reviews pin identity, limit approvals and recover from stale decisions', async ({ page }) => {
  const required = { interface: 'example.display', major: 1, operation: 'create' };
  const optional = { ...required, operation: 'inspect' };
  const blocked = { ...required, major: 2, operation: 'inspect' };
  const publisher = 'a'.repeat(64);
  const review = {
    owner: `publisher:${publisher}:example.worker`, artifact: 'c'.repeat(64),
    platform: 'linux-x86_64', scope: 'Seat 2 <img src="/plugin-content">', revision: 1, status: 'pending',
    request: { level: 'user', required: [required], optional: [optional, blocked] },
    available: [required, optional], approved: [] as typeof required[],
  };
  const other = {
    ...review, owner: `publisher:${'b'.repeat(64)}:example.worker`, request: { ...review.request, level: 'admin' },
  };
  const root = {
    ...review, owner: `publisher:${publisher}:example.system`, status: 'unsupported',
    request: { level: 'root', optional: [], required: [] },
  };
  const unavailable = { ...review, owner: `publisher:${publisher}:example.unavailable`, available: [optional] };
  const writes: unknown[] = [];
  const errors: Error[] = [];
  let active = 0;
  page.on('pageerror', (error) => errors.push(error));
  await page.route('**/api/**', async (route) => {
    const request = route.request();
    switch (new URL(request.url()).pathname) {
      case '/api/auth/status':
        return route.fulfill({ json: { authenticated: true, credentials_configured: true, login_required: false } });
      case '/api/csrf-token':
        return route.fulfill({ json: { csrf_token: 'operator' } });
      case '/api/plugins/updates':
        return route.fulfill({ json: { packages: [], mode: 'off' } });
      case '/api/plugins/settings':
        return route.fulfill({ json: { plugins: [] } });
      case '/api/drivers':
        return route.fulfill({ json: { drivers: [] } });
      case '/api/plugins/permissions': {
        if (request.method() === 'GET') return route.fulfill({ json: { reviews: [
          { ...review, isolation: { backend: 'bubblewrap', active } },
          other, root, unavailable,
        ] } });
        const body = request.postDataJSON();
        writes.push({ method: request.method(), token: request.headers()['x-csrf-token'], body });
        if (body.revision !== review.revision) return route.fulfill({ status: 409, json: { error: 'changed' } });
        review.revision++;
        review.status = body.action === 'approve' ? 'approved' : body.action === 'deny' ? 'denied' : 'revoked';
        review.approved = body.action === 'approve' ? [required, ...body.optional] : [];
        return route.fulfill({ json: review });
      }
      default:
        return route.fulfill({ json: {} });
    }
  });
  await page.goto(origin + '/plugins');
  const panel = page.getByRole('region', { name: 'Permissions' });
  const row = panel.locator('details').filter({ has: page.getByText('Standard', { exact: true }) }).first();
  await expect(row.getByText(review.scope)).toBeVisible();
  await expect(row.getByText('Linux Bubblewrap')).toBeVisible();
  await expect(row.getByText('No active workers confirmed in this host process')).toBeVisible();
  await expect(row.getByText(publisher)).toBeVisible();
  await expect(row.getByText(review.artifact, { exact: true })).toBeVisible();
  await expect(page.locator('img[src="/plugin-content"]')).toHaveCount(0);
  const admin = panel.locator('details').filter({ hasText: 'Standard · Host permissions' });
  await expect(admin.getByText(/require local approval/)).toBeVisible();
  await expect(admin.getByRole('button', { name: 'Approve' })).toHaveCount(0);
  const system = panel.locator('details').filter({ hasText: 'example.system' });
  await system.locator('summary').click();
  await expect(system.getByText(/full machine trust/)).toBeVisible();
  await expect(system.getByRole('button')).toHaveCount(0);
  await expect(panel.locator('details').filter({ hasText: 'example.unavailable' })
    .getByRole('button', { name: 'Approve' })).toBeDisabled();
  await expect(row.getByRole('checkbox')).toHaveCount(1);
  const extra = row.getByRole('checkbox', { name: 'example.display v1 · inspect' });
  await expect(extra).not.toBeChecked();
  await extra.check();
  await panel.scrollIntoViewIfNeeded();
  await packageLayout(page, 'permissions-desktop');
  await page.setViewportSize({ width: 360, height: 844 });
  await panel.evaluate((element) => element.scrollIntoView());
  await packageLayout(page, 'permissions-mobile');
  const approve = row.getByRole('button', { name: 'Approve' });
  await approve.click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByText(review.artifact)).toBeVisible();
  await expect(dialog.getByText(publisher)).toBeVisible();
  await packageLayout(page, 'permissions-confirm');
  await expect(dialog.getByText('example.display v1 · inspect')).toBeVisible();
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  expect(writes).toEqual([]);
  await approve.click();
  await dialog.getByRole('button', { name: 'Approve' }).click();
  await expect(row.getByText('Approved', { exact: true })).toBeVisible();
  const identity = { owner: review.owner, scope: review.scope, artifact: review.artifact };
  expect(writes).toEqual([{ method: 'PUT', token: 'operator', body: { ...identity, revision: 1, action: 'approve', optional: [optional] } }]);
  await expect(row.getByText('Optional · Granted')).toBeVisible();
  await expect(row.getByText('No active workers confirmed in this host process')).toBeVisible();
  active = 2;
  await panel.getByRole('button', { name: 'Refresh permissions' }).click();
  await expect(row.getByText('2 active workers in this host process')).toBeVisible();
  const revoke = row.getByRole('button', { name: 'Revoke access' });
  await revoke.click();
  review.revision++;
  await dialog.getByRole('button', { name: 'Revoke access' }).click();
  await expect(panel.getByText(/Permissions changed/)).toBeVisible();
  await expect(row.getByText('2 active workers in this host process')).toHaveCount(0);
  await expect(revoke).toBeDisabled();
  expect(writes).toHaveLength(2);
  await panel.getByRole('button', { name: 'Refresh permissions' }).click();
  await expect(panel.getByText(/Permissions changed/)).toHaveCount(0);
  await revoke.click();
  await dialog.getByRole('button', { name: 'Revoke access' }).click();
  await expect(row.getByText('Revoked', { exact: true })).toBeVisible();
  await expect(row.getByText(/may still be stopping/)).toBeVisible();
  await expect(row.getByText('2 active workers in this host process')).toBeVisible();
  expect(writes.at(-1)).toMatchObject({ body: { ...identity, revision: 3, action: 'revoke', optional: [] } });
  await admin.getByRole('button', { name: 'Deny' }).click();
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  expect(writes).toHaveLength(3);
  expect(errors).toEqual([]);
});

test('media warnings distinguish saving audio from sending it over the network', async ({ page }) => {
  await openPackages(page, (route) => route.fulfill({ json: { ...checked, packages: [] } }));
  const op = (operation: string) => ({ interface: 'streaming.worker', major: 1, operation });
  const audio = op('media.opus');
  const save = op('file.write.recording');
  const send = op('network.tcp.relay');
  const review = {
    owner: `publisher:${'a'.repeat(64)}:example.audio`, artifact: 'c'.repeat(64), scope: 'Seat 1',
    platform: 'linux-x86_64', revision: 2, status: 'pending', previous_grants: [audio],
    request: { level: 'user', required: [audio], optional: [save, send] },
    available: [audio, save, send], approved: [],
    combinations: [
      { id: 'write-audio', action: 'warn', left: [audio], right: [save] },
      { id: 'network-audio', action: 'confirm', left: [audio], right: [send] },
    ],
  };
  await page.route('**/api/plugins/permissions', (route) => route.fulfill({ json: { reviews: [review] } }));
  await page.reload();
  const panel = page.getByRole('region', { name: 'Permissions' });
  const approve = panel.getByRole('button', { name: 'Approve' });
  const notice = panel.getByText(/could save stream audio/);
  await expect(notice).toHaveCount(0);
  const saveOption = panel.getByRole('checkbox', { name: 'Write recording' });
  await saveOption.check();
  await expect(notice).toBeVisible();
  await expect(approve).toBeEnabled();
  await panel.getByRole('checkbox', { name: /network.tcp.relay/ }).check();
  await expect(panel.getByText(/could send stream audio/)).toBeVisible();
  await expect(approve).toBeDisabled();
  const consent = panel.getByRole('checkbox', { name: 'Allow combination network-audio' });
  await consent.check();
  await expect(approve).toBeEnabled();
  await saveOption.uncheck();
  await expect(notice).toHaveCount(0);
  await expect(consent).not.toBeChecked();
  await expect(approve).toBeDisabled();
});

test('permission combinations require fresh consent for the selected grants and preserve revocation', async ({ page }) => {
  await openPackages(page, (route) => route.fulfill({ json: { ...checked, packages: [] } }));
  const op = (operation: string) => ({ interface: 'streaming.worker', major: 1, operation });
  const video = op('network.udp.video');
  const telemetry = op('network.tcp.telemetry');
  const profile = op('file.read.profile');
  const other = op('file.read.other');
  const encoder = op('encoder');
  const write = op('file.write.profile');
  const identity = {
    owner: `publisher:${'a'.repeat(64)}:example.stream`, artifact: 'b'.repeat(64), scope: 'Seat 1 · game 42',
  };
  const optional = [telemetry, other, profile, encoder, write];
  const review = {
    ...identity, platform: 'linux-x86_64', revision: 1, status: 'pending',
    request: { level: 'user', required: [video], optional },
    available: [video, ...optional], approved: [] as typeof video[], confirmed_combinations: [] as string[],
    combinations: [
      { id: 'network-file-read', action: 'confirm', left: [telemetry, video], right: [other, profile] },
      { id: 'network-encoder', action: 'confirm', left: [telemetry, video], right: [encoder] },
      { id: 'no-export', action: 'deny', left: [video], right: [write] },
    ],
  };
  const writes: unknown[] = [];
  await page.route('**/api/plugins/permissions', (route) => {
    const request = route.request();
    if (request.method() === 'GET') return route.fulfill({ json: { reviews: [review] } });
    const body = request.postDataJSON();
    writes.push(body);
    review.revision++;
    review.status = body.action === 'approve' ? 'approved' : 'revoked';
    review.approved = body.action === 'approve' ? [video, ...body.optional] : [];
    review.confirmed_combinations = body.confirm_combinations ?? [];
    return route.fulfill({ json: review });
  });
  await page.reload();
  const panel = page.getByRole('region', { name: 'Permissions' });
  const refresh = panel.getByRole('button', { name: 'Refresh permissions' });
  const approve = panel.getByRole('button', { name: 'Approve' });
  const option = (name: string) => panel.getByRole('checkbox', {
    name: name === 'file.read.profile' ? 'Read profile' : name === 'file.write.profile' ? 'Write profile' : 'streaming.worker v1 · ' + name,
    exact: true,
  });
  const files = panel.getByRole('checkbox', { name: 'Allow combination network-file-read' });
  const frames = panel.getByRole('checkbox', { name: 'Allow combination network-encoder' });
  await expect(approve).toBeEnabled();
  await option(write.operation).check();
  await expect(panel.getByText('Combination blocked by host policy')).toBeVisible();
  await expect(approve).toBeDisabled();
  await option(write.operation).uncheck();
  await option(profile.operation).check();
  await expect(approve).toBeDisabled();
  await expect(panel.getByText(/could send data from the selected files/)).toBeVisible();
  await expect(panel.getByText('streaming.worker v1 · network.udp.video + Read profile')).toBeVisible();
  await files.check();
  await expect(approve).toBeEnabled();
  await option(encoder.operation).check();
  await expect(files).not.toBeChecked();
  await frames.check();
  await expect(approve).toBeDisabled();
  await files.check();
  await expect(approve).toBeEnabled();
  review.revision++;
  await refresh.click();
  await expect(option(profile.operation)).not.toBeChecked();
  await option(profile.operation).check();
  await option(encoder.operation).check();
  await expect(files).not.toBeChecked();
  await expect(frames).not.toBeChecked();
  await page.setViewportSize({ width: 360, height: 844 });
  await files.check();
  await frames.check();
  await packageLayout(page, 'permission-combinations-mobile');
  await approve.click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByText('network-file-read', { exact: true })).toBeVisible();
  await expect(dialog.getByText('network-encoder', { exact: true })).toBeVisible();
  await dialog.getByRole('button', { name: 'Approve' }).click();
  await expect(panel.getByText('Approved', { exact: true })).toBeVisible();
  await expect(panel.getByText('Confirmed together')).toHaveCount(2);
  expect(writes).toEqual([{ ...identity, revision: 2, action: 'approve', optional: [profile, encoder],
    confirm_combinations: ['network-file-read', 'network-encoder'] }]);

  // Unknown policy data must still let the operator withdraw an existing grant.
  review.combinations[0].action = 'unknown';
  await refresh.click();
  await panel.getByRole('button', { name: 'Revoke access' }).click();
  await dialog.getByRole('button', { name: 'Revoke access' }).click();
  await expect(panel.getByText('Revoked', { exact: true })).toBeVisible();
  expect(writes.at(-1)).toEqual({ ...identity, revision: 3, action: 'revoke', optional: [] });
  await expect(approve).toBeDisabled();
});

test('isolation follows the host process snapshot independently of approval on desktop and mobile', async ({ page }) => {
  await openPackages(page, (route) => route.fulfill({ json: { ...checked, packages: [] } }));
  const review = {
    owner: `publisher:${'a'.repeat(64)}:example.session`, artifact: 'b'.repeat(64),
    platform: 'windows-x86_64', scope: 'Session provider', revision: 2, status: 'approved',
    request: { level: 'user', required: [], optional: [] }, available: [], approved: [],
  };
  let active = 1;
  await page.route('**/api/plugins/permissions', (route) => route.fulfill({ json: { reviews: [
    { ...review, isolation: { backend: 'appcontainer', active } },
    { ...review, owner: `publisher:${'c'.repeat(64)}:example.unknown`, isolation: { backend: 'unknown', active: 8 } },
  ] } }));
  await page.reload();
  const panel = page.getByRole('region', { name: 'Permissions' });
  const row = panel.locator('details').filter({ hasText: 'example.session' });
  await row.locator('summary').click();
  await expect(row.getByText('Windows AppContainer + Job Object')).toBeVisible();
  await expect(row.getByText('1 active worker in this host process')).toBeVisible();
  await expect(panel.getByText(/8 active workers/)).toHaveCount(0);
  await row.evaluate((element) => element.scrollIntoView());
  await packageLayout(page, 'isolation-windows-desktop');
  await page.setViewportSize({ width: 360, height: 844 });
  await row.evaluate((element) => element.scrollIntoView());
  await packageLayout(page, 'isolation-windows-mobile');
  const refresh = panel.getByRole('button', { name: 'Refresh permissions' });
  active = -1;
  await refresh.click();
  await expect(row.getByText('Windows AppContainer + Job Object')).toHaveCount(0);
  await expect(row.getByRole('button', { name: 'Revoke access' })).toBeEnabled();
  active = 0;
  await refresh.click();
  await expect(row.getByText('No active workers confirmed in this host process')).toBeVisible();
  await expect(row.getByText('Approved', { exact: true })).toBeVisible();
});

test('Root needs local approval and a startup pin, but the console can deny and revoke it', async ({ page }) => {
  await openPackages(page, (route) => route.fulfill({ json: { ...checked, packages: [] } }));
  const optional = { interface: 'streaming.worker', major: 1, operation: 'settings' };
  const identity = {
    owner: `publisher:${'a'.repeat(64)}:example.native`, artifact: 'b'.repeat(64), scope: 'Native provider · full trust',
  };
  const review = {
    ...identity, platform: 'linux-x86_64', revision: 1, status: 'pending',
    request: { level: 'root', required: [], optional: [optional] },
    available: [optional], approved: [] as typeof optional[],
    isolation: { backend: 'native', active: 0 },
  };
  const writes: unknown[] = [];
  await page.route('**/api/plugins/permissions', (route) => {
    const request = route.request();
    if (request.method() === 'GET') return route.fulfill({ json: { reviews: [review] } });
    const body = request.postDataJSON();
    writes.push({ method: request.method(), token: request.headers()['x-csrf-token'], body });
    if (body.action !== 'deny' && body.action !== 'revoke') return route.fulfill({ status: 403 });
    review.status = body.action === 'deny' ? 'denied' : 'revoked';
    review.revision++;
    review.approved = [];
    review.isolation.active = 0;
    return route.fulfill({ json: review });
  });
  await page.reload();
  const panel = page.getByRole('region', { name: 'Permissions' });
  const row = panel.locator('details').filter({ hasText: 'example.native' });
  const dialog = page.getByRole('dialog');
  const refresh = panel.getByRole('button', { name: 'Refresh permissions' });
  await expect(row.getByText(/full machine trust/)).toBeVisible();
  await expect(row.getByText(/only control what it can request through Amaterasu/)).toBeVisible();
  await expect(row.getByText('Native process without a sandbox')).toBeVisible();
  await expect(row.getByText(/approve-root.*--trust-root-plugin/)).toBeVisible();
  await expect(row.getByRole('checkbox')).toHaveCount(0);
  await expect(row.getByRole('button')).toHaveCount(1);
  await row.scrollIntoViewIfNeeded();
  await packageLayout(page, 'root-approval-desktop');
  await row.getByRole('button', { name: 'Deny' }).click();
  await dialog.getByRole('button', { name: 'Deny' }).click();
  await expect(row.getByText('Denied', { exact: true })).toBeVisible();
  await expect(row.getByRole('button')).toHaveCount(0);
  await expect(refresh).toBeEnabled();

  // A local administrator approved this exact artifact and scope on the host.
  review.status = 'approved';
  review.approved = [optional];
  review.revision++;
  review.isolation.active = 1;
  await refresh.click();
  await expect(row.getByText('1 active worker in this host process')).toBeVisible();
  await expect(row.getByText(/--trust-root-plugin/)).toBeVisible();
  await expect(row.getByText('Optional · Granted')).toBeVisible();
  await expect(row.getByRole('button')).toHaveCount(1);
  await page.setViewportSize({ width: 360, height: 844 });
  await row.evaluate((element) => element.scrollIntoView());
  await packageLayout(page, 'root-active-mobile');

  // Incompatible process metadata must neither imply isolation nor block revocation.
  review.isolation.backend = 'appcontainer';
  await refresh.click();
  await expect(row.getByText(/AppContainer|active worker|Native process/)).toHaveCount(0);
  await row.getByRole('button', { name: 'Revoke access' }).click();
  await expect(dialog.getByText(/cannot undo system changes/)).toBeVisible();
  await expect(dialog.getByText(review.artifact, { exact: true })).toBeVisible();
  await packageLayout(page, 'root-revoke-mobile');
  await dialog.getByRole('button', { name: 'Revoke access' }).click();
  await expect(row.getByText('Revoked', { exact: true })).toBeVisible();
  await expect(row.getByText(/Check the system for changes/)).toBeVisible();
  await expect(row.getByRole('button')).toHaveCount(0);
  expect(writes).toEqual([
    { method: 'PUT', token: 'authorized-operator', body: { ...identity, revision: 1, action: 'deny', optional: [] } },
    { method: 'PUT', token: 'authorized-operator', body: { ...identity, revision: 3, action: 'revoke', optional: [] } },
  ]);
});

test('a successful update shows additional read permissions without granting them', async ({ page }) => {
  let installed = false;
  const packages = await openPackages(page, (route) => {
    if (route.request().method() === 'POST') installed = true;
    const version = installed
      ? { installed: '4.0.0', restartRequired: true }
      : { available: '4.0.0', downloaded: true };
    return route.fulfill({ json: { ...checked, packages: [{ ...bundle, id: 'example.reader', ...version }] } });
  });
  const panel = page.getByRole('region', { name: 'Permissions' });
  const install = packages.getByRole('button', { name: 'Install example.reader' });
  await expect(install).toBeEnabled();
  const [settings, state, first, extra] = ['settings', 'state', 'file.read.profile', 'file.read.report']
    .map(operation => ({ interface: 'streaming.worker', major: 1, operation }));
  await page.route('**/api/plugins/permissions', (route) => {
    expect(route.request().method()).toBe('GET');
    return route.fulfill({ json: { reviews: installed ? [{
      owner: `publisher:${'a'.repeat(64)}:example.reader`, artifact: 'c'.repeat(64),
      platform: 'linux-x86_64', scope: 'Interface consumer', revision: 3, status: 'approved',
      private_defaults: true, files: { profile: '/data/profile', report: '/data/report' },
      request: { level: 'user', required: [settings, state, first], optional: [extra] },
      available: [settings, state, first, extra], approved: [settings, state, first],
    }] : [] } });
  });
  await install.click();
  await expect(panel.locator('summary')).toContainText('Requests more files to read');
  await panel.locator('summary').click();
  await expect(panel.getByText('Read /data/profile (profile)')).toBeVisible();
  await expect(panel.getByRole('checkbox', { name: 'Read /data/report (report)' })).not.toBeChecked();
  await expect(panel.getByRole('button', { name: 'Allow selected access' })).toHaveCount(0);
});

test('an installation held for permissions surfaces the new review on the same page', async ({ page }) => {
  let held = false;
  const packages = await openPackages(page, (route) => {
    if (route.request().method() === 'POST') held = true;
    return route.fulfill({ json: { ...checked, packages: [{
      ...bundle, id: 'example.capture', available: '4.0.0', downloaded: true, error: held ? 'permissions' : null,
    }] } });
  });
  const permissions = page.getByRole('region', { name: 'Permissions' });
  const install = packages.getByRole('button', { name: 'Install example.capture' });
  await expect(install).toBeEnabled();
  await expect(permissions.getByText(/No worker permissions to review/)).toBeVisible();
  await page.route('**/api/plugins/permissions', (route) => {
    expect(route.request().method()).toBe('GET');
    return route.fulfill({ json: { reviews: held ? [{
      owner: `publisher:${'a'.repeat(64)}:example.capture`, artifact: 'b'.repeat(64),
      platform: 'linux-x86_64', scope: 'Capture observer', revision: 1, status: 'unsupported',
      request: { level: 'user', required: [], optional: [] }, available: [], approved: [],
    }] : [] } });
  });
  await install.click();
  await expect(packages.getByText(/Review the worker in Permissions/)).toBeVisible();
  await packages.getByRole('button', { name: 'Permissions', exact: true }).click();
  await expect(permissions.getByRole('heading', { name: 'Permissions' })).toBeFocused();
  await expect(permissions.getByText('example.capture')).toBeVisible();
  await permissions.locator('summary').click();
  await expect(permissions.getByText(/must declare the worker operation/)).toBeVisible();
  await expect(permissions.getByRole('button', { name: 'Approve' })).toHaveCount(0);
});

test('macOS controller choices save USB/IP profiles and preserve legacy values', async ({ page }) => {
  const profiles = ['auto', 'xone', 'usbip_xbox_series', 'ds4', 'ds5', 'switch', 'usbip_steam'];
  let platform = 'macos';
  let gamepad = 'usbip_ds5';
  let appleXbox = false;
  let revision = 1;
  const writes: unknown[] = [];
  await page.route('**/api/**', async (route) => {
    const request = route.request();
    switch (new URL(request.url()).pathname) {
      case '/api/auth/status':
        return route.fulfill({ json: { authenticated: true, credentials_configured: true, login_required: false } });
      case '/api/csrf-token':
        return route.fulfill({ json: { csrf_token: 'authorized-operator' } });
      case '/api/metadata':
        return route.fulfill({ json: { platform } });
      case '/api/display-devices':
        return route.fulfill({ json: [] });
      case '/api/config':
        if (request.method() === 'PATCH') {
          const patch = request.postDataJSON();
          writes.push(patch);
          gamepad = patch.gamepad ?? gamepad;
          appleXbox = patch.macos_xbox_gamecontroller ?? appleXbox;
          revision++;
        }
        return route.fulfill({ json: { revision, controller: true, gamepad, macos_xbox_gamecontroller: appleXbox } });
      default:
        return route.fulfill({ json: {} });
    }
  });
  await page.goto(`${origin}/settings?category=input#setting-gamepad`);
  const select = page.locator('#setting-gamepad');
  const values = () => select.locator('option').evaluateAll((items) =>
    items.map((item) => (item as HTMLOptionElement).value));
  await expect(select).toHaveValue('usbip_ds5');
  expect(await values()).toEqual([...profiles, 'usbip_ds5']);
  await expect(page.locator('#setting-gamepad-description')).toContainText('MacUSBIP');
  await expect(select.locator('option[value="usbip_xbox_series"]')).toHaveText('Xbox Series');
  await expect(select.locator('option[value="usbip_steam"]')).toHaveText('Steam Controller');
  expect(writes).toEqual([]);
  await select.selectOption('usbip_steam');
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect.poll(() => writes).toEqual([{ gamepad: 'usbip_steam' }]);
  await page.reload();
  await expect(select).toHaveValue('usbip_steam');
  expect(await values()).toEqual(profiles);

  const apple = page.locator('#setting-macos_xbox_gamecontroller');
  await expect(apple).not.toBeChecked();
  await page.locator('label[for="setting-macos_xbox_gamecontroller"]').click();
  await page.getByRole('button', { name: 'Save changes' }).click();
  await expect.poll(() => writes.at(-1)).toEqual({ macos_xbox_gamecontroller: true });
  await page.reload();
  await expect(apple).toBeChecked();

  platform = 'linux';
  gamepad = 'auto';
  await page.reload();
  await expect(apple).toHaveCount(0);
  await expect(select).toHaveValue('auto');
  expect(await values()).toEqual(['auto', 'xone', 'ds4', 'ds5', 'switch']);
});

test('each signed plugin saves its own channel with the current revision', async ({ page }) => {
  let revision = 0;
  const packages = ['alpha', 'beta'].map(id => ({ ...bundle, id, available: '3.1.0', channel: 'stable' }));
  const panel = await openPackages(page, async route => {
    if (route.request().method() === 'PUT') {
      const body = route.request().postDataJSON();
      expect(body).toEqual({ id: 'alpha', channel: 'pre-release', revision: 0 });
      packages[0].channel = body.channel;
      revision++;
    }
    await route.fulfill({ json: { ...checked, revision, packages } });
  });
  const alpha = panel.getByLabel('Update channel for alpha');
  await alpha.selectOption('pre-release');
  await expect(alpha).toBeEnabled();
  await page.reload();
  await expect(alpha).toHaveValue('pre-release');
  await expect(panel.getByLabel('Update channel for beta')).toHaveValue('stable');
  expect(revision).toBe(1);
});

test('application notices use the Amaterasu feed and respect the saved channel', async ({ page }) => {
  let preview: boolean | undefined;
  const feed = 'https://api.github.com/repos/Nonary/Amaterasu/releases';
  const release = (tag: string, prerelease: boolean, name = 'AmaterasuSetup.exe') => ({
    tag_name: 'v' + tag, prerelease, draft: false,
    html_url: 'https://github.com/Nonary/Amaterasu/releases/tag/v' + tag,
    assets: [{ name, state: 'uploaded', size: 100 }],
  });
  await page.route('https://api.github.com/**', (route) => {
    expect(route.request().url()).toBe(feed + '?per_page=100&page=1');
    return route.fulfill({ json: [
      release('1.1.0', false), release('1.2.0-rc.1', false),
      release('1.2.0-rc.2', true), release('2.0.0', false, 'VibeshineSetup.exe'),
    ] });
  });
  await openPackages(page, (route) => route.fulfill({ json: { ...checked, packages: [] } }));
  await page.route('**/api/metadata', (route) => route.fulfill({ json: {
    version: '1.0.0', platform: 'windows', architecture: 'x86_64', release_updates: true,
  } }));
  await page.route('**/api/config', (route) => route.fulfill({ json: { notify_pre_releases: preview } }));
  await page.reload();
  await expect(page.getByText('Amaterasu 1.1.0 is available')).toBeVisible();
  preview = true;
  await page.reload();
  await expect(page.getByText('Amaterasu 1.2.0-rc.2 is available')).toBeVisible();
  await expect(page.locator('.update-notice a')).toHaveAttribute('href', release('1.2.0-rc.2', true).html_url);
});

test('signed host updates show the affected modules and preserve running streams', async ({ page }) => {
  const deployment = { running: '22', restart: false, modules: 28, failed: null,
    changes: ['host.runtime', 'host.core'], rollback: ['host.runtime', 'host.core'] };
  const host = { id: 'amaterasu.host', configured: true, bundled: '22', selected: '22',
    available: '23' as string | null, changed: false, can_rollback: false, error: null, deployment };
  const report = { mode: 'off', last_check: null, next_check: null, unmatched_sources: 10, modules: [host] };
  const actions: unknown[] = [];
  await openPackages(page, (route) => route.fulfill({ json: { ...checked, packages: [] } }),
    false, [plugin], async (route) => {
      if (route.request().method() === 'POST') {
        const body = route.request().postDataJSON();
        actions.push(body);
        deployment.restart = body.action === 'update';
        Object.assign(host, { available: null, selected: deployment.restart ? '23' : '22',
          can_rollback: deployment.restart, changed: true });
      }
      return route.fulfill({ json: { report, busy: false, error: null } });
    });
  const panel = page.getByRole('region', { name: 'Core module updates' });
  await expect(panel.getByText(/10 custom sources/)).toBeVisible();
  await expect(panel.getByText(/Running release 22/)).toBeVisible();
  await panel.getByText('View 2 changed modules').click();
  await expect(panel.getByText('host.runtime, host.core')).toBeVisible();
  await panel.getByRole('button', { name: 'Update amaterasu.host' }).click();
  await expect(panel.getByText(/restart automatically to load release 23 once all active and paused sessions have ended/)).toBeVisible();
  await expect(panel.getByText(/Running release 22/)).toBeVisible();
  await expect(panel.getByLabel('Automatic module updates')).toHaveValue('off');
  await page.setViewportSize({ width: 360, height: 780 });
  await packageLayout(page, 'signed-host-mobile');
  await panel.getByRole('button', { name: 'Roll back amaterasu.host' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByText(/Affected modules include host.runtime, host.core/)).toBeVisible();
  await dialog.getByRole('button', { name: 'Roll back', exact: true }).click();
  await expect(panel.getByText(/restart automatically to load release/)).toHaveCount(0);
  expect(actions).toEqual([{ action: 'update', id: host.id }, { action: 'rollback', id: host.id }]);
});

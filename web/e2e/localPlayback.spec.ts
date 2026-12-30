import { expect, test } from '@playwright/test';
import { preview, type PreviewServer } from 'vite';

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

test('automatic local playback is explained without a decision form', async ({ page }) => {
  const op = { interface: 'streaming.worker', major: 1, operation: 'process' };
  const review = {
    owner: 'publisher:' + 'a'.repeat(64) + ':example.player', artifact: 'b'.repeat(64),
    platform: 'linux-x86_64', scope: 'Local test image', revision: 2, status: 'approved', automatic: true,
    request: { level: 'user', required: [op], optional: [] }, available: [op], approved: [op],
    isolation: { backend: 'bubblewrap', active: 1 },
  };
  let writes = 0;
  await page.route('**/api/**', async route => {
    const req = route.request();
    if (req.method() !== 'GET') writes++;
    switch (new URL(req.url()).pathname) {
      case '/api/auth/status': return route.fulfill({ json: { authenticated: true, credentials_configured: true, login_required: false } });
      case '/api/plugins/permissions': return route.fulfill({ json: { reviews: [
        review, { ...review, owner: 'publisher:' + 'c'.repeat(64) + ':example.other', status: 'pending', approved: [] }
      ] } });
      case '/api/drivers': return route.fulfill({ json: { drivers: [] } });
      case '/api/plugins/updates': return route.fulfill({ json: { packages: [], mode: 'off' } });
      case '/api/plugins/settings': return route.fulfill({ json: { plugins: [] } });
      default: return route.fulfill({ json: {} });
    }
  });
  await page.goto(origin + '/plugins');
  const panel = page.getByRole('region', { name: 'Permissions' });
  const row = panel.locator('details').filter({ hasText: 'example.player' });
  await expect(row.locator('summary')).toContainText(/automatic/i);
  await expect(panel.locator('summary').filter({hasText:/automatic/i})).toHaveCount(1);
  await row.locator('summary').click();
  await expect(row).toContainText(/local playback/i);
  await expect(row.getByRole('button',{name:/revoke/i})).toBeVisible();
  await expect(row.getByRole('button',{name:'Approve'})).toHaveCount(0);
  expect(writes).toBe(0);
});

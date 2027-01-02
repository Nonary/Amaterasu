import { expect, type Page } from '@playwright/test';

// Only for disposable hosts initialized by the current browser fixture.
// Never persist recovery material or answer prompts on a different origin.
export async function saveFixtureCodes(page: Page) {
  let origin = new URL(page.url());
  expect(['127.0.0.1', 'localhost', '[::1]']).toContain(origin.hostname);
  const codes = (await page.getByLabel('One-time owner codes').inputValue()).split('\n');
  expect(new Set(codes).size).toBe(32);
  await page.getByRole('button', { name: 'I saved my codes' }).click();
  const prompt = page.getByRole('heading', { name: 'Verify owner access' });
  page.on('response', async (response) => {
    if (response.status() !== 428 || new URL(response.url()).origin !== origin.origin) return;
    const challenge = await response.json();
    expect(challenge.offline).toBe(true);
    await expect(prompt).toBeVisible();
    expect(new URL(page.url()).origin).toBe(origin.origin);
    const code = codes.pop();
    if (!code) throw new Error('The isolated host exhausted its one-time codes');
    await page.getByLabel('One-time owner code', { exact: true }).fill(code);
    await page.getByRole('button', { name: 'Use code', exact: true }).click();
  });
  return {
    restarted(url: string) {
      const next = new URL(url);
      expect(next.hostname).toBe(origin.hostname);
      expect(next.protocol).toBe(origin.protocol);
      origin = next;
    },
    async request(method: string, url: string, options: {headers: Record<string, string>, data: object}) {
      expect(new URL(url).origin).toBe(origin.origin);
      const send = (proof = {}) => page.request.fetch(url, {
        ...options, method, headers: {...options.headers, ...proof}, maxRedirects: 0,
      });
      const first = await send();
      if (first.status() !== 428) return first;
      const challenge = await first.json();
      expect(challenge.offline).toBe(true);
      const code = codes.pop();
      if (!code) throw new Error('The isolated host exhausted its one-time codes');
      return send({'X-Owner-Challenge': challenge.challenge, 'X-Owner-Code': code});
    },
  };
}

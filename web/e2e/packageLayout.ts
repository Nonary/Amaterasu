import { expect, type Page } from '@playwright/test';

export async function packageLayout(page: Page, name: string) {
  // A viewport resize can finish before Vue and the browser have painted the
  // matching navigation layout and container queries.
  const layout = await page.evaluate(async () => {
    await document.fonts.ready;
    await new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done())));
    return { width: innerWidth, content: document.documentElement.scrollWidth };
  });
  expect(layout.width).toBe(page.viewportSize()?.width);
  expect(layout.content).toBeLessThanOrEqual(layout.width);
  if (process.env.VIBESHINE_PACKAGE_SCREENSHOTS) {
    await page.screenshot({
      path: process.env.VIBESHINE_PACKAGE_SCREENSHOTS + '/' + name + '.png',
      animations: 'disabled',
    });
  }
}

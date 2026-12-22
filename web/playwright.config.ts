import { defineConfig } from '@playwright/test';

export default defineConfig({
  testDir: 'e2e',
  workers: 1,
  use: {
    ignoreHTTPSErrors: true,
    launchOptions: {
      executablePath: process.env.CHROMIUM_PATH,
      // Chromium handles downloads outside the page's certificate override.
      args: ['--ignore-certificate-errors'],
    },
  },
});

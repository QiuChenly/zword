import { defineConfig } from '@playwright/test'

export default defineConfig({
  testDir: './tests',
  timeout: 120_000,
  expect: { timeout: 12_000 },
  workers: 1,
  reporter: 'list',
  use: {
    baseURL: 'http://127.0.0.1:1432',
    viewport: { width: 1420, height: 920 },
    colorScheme: 'light',
    launchOptions: process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : {},
  },
  webServer: {
    command: 'npm run preview -- --port 1432 --strictPort',
    url: 'http://127.0.0.1:1432',
    reuseExistingServer: false,
    timeout: 35_000,
  },
})

import { defineConfig, devices } from "@playwright/test";

const URL = "http://127.0.0.1:8734";

export default defineConfig({
  testDir: ".",
  forbidOnly: !!process.env.CI,
  reporter: process.env.CI ? "github" : "list",
  use: {
    baseURL: URL,
    trace: "retain-on-failure",
  },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
  webServer: {
    // Builds the app before it serves it, so the timeout covers a build from scratch.
    // Playwright writes its results into this directory. Trunk must not rebuild the app and
    // reload the page for them in the middle of a test.
    command: "trunk serve --example browser_test --port 8734 --no-autoreload --ignore browser_tests",
    cwd: "..",
    url: URL,
    timeout: 20 * 60 * 1000,
    reuseExistingServer: !process.env.CI,
  },
});

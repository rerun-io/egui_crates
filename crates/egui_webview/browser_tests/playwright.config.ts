import { defineConfig, devices } from "@playwright/test";

const PORT = 8734;
const BASE_URL = `http://127.0.0.1:${PORT}`;

export default defineConfig({
  testDir: ".",
  forbidOnly: !!process.env.CI,
  reporter: process.env.CI ? "github" : "list",
  use: {
    baseURL: BASE_URL,
    trace: "retain-on-failure",
  },
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
  webServer: {
    command: `trunk build --example browser_test && python3 -m http.server ${PORT} --bind 127.0.0.1 --directory dist`,
    cwd: "..",
    url: BASE_URL,
    timeout: 20 * 60 * 1000,
    reuseExistingServer: !process.env.CI,
  },
});

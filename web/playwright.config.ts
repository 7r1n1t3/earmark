import { defineConfig, devices } from '@playwright/test';

export default defineConfig({
  testDir: 'e2e',
  // One server and one database for all of them.
  workers: 1,
  timeout: 60_000,
  use: {
    ...devices['Desktop Chrome'],
    baseURL: 'http://127.0.0.1:8765',
    locale: 'en-US',
    // The tests run against stand-ins. No name outside this machine resolves,
    // whatever `e2e/fixtures.ts` may miss.
    launchOptions: { args: ['--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1'] },
    trace: 'retain-on-failure'
  },
  webServer: {
    // The app as built, served by the server with its stand-ins.
    command:
      'npm run build && cd ../server && cargo run --features e2e --bin e2e-server',
    url: 'http://127.0.0.1:8765/api/health',
    reuseExistingServer: false,
    timeout: 600_000,
    stdout: 'ignore',
    stderr: 'pipe'
  }
});

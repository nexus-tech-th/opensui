#!/usr/bin/env node
// Headless browser proof for the installed OpenSUI control plane. The daemon token is read
// from the file named by OPENSUI_TOKEN_FILE and is never written to stdout, stderr, or disk.
import { createRequire } from 'node:module';
import fs from 'node:fs/promises';
import path from 'node:path';

function requiredEnv(name) {
  const value = process.env[name]?.trim();
  if (!value) throw new Error(`${name} is required`);
  return value;
}

function redactSecret(text, secret) {
  return secret ? text.split(secret).join('[redacted]') : text;
}

// Resolve the pinned devDependency through the Web UI package: this repository intentionally
// has no root package.json, while scripts/ci is outside apps/web-ui's module scope.
const requireWebUi = createRequire(new URL('../../apps/web-ui/package.json', import.meta.url));
const { chromium } = requireWebUi('playwright-core');

const baseUrl = requiredEnv('OPENSUI_SMOKE_URL').replace(/\/+$/, '');
const tokenFile = requiredEnv('OPENSUI_TOKEN_FILE');
const artifactsDir = process.env.OPENSUI_SMOKE_ARTIFACTS_DIR || 'smoke-artifacts';
const token = (await fs.readFile(tokenFile, 'utf8')).trim();
if (!/^[0-9a-f]{64}$/.test(token)) {
  throw new Error('daemon token file does not contain the expected 64-character lowercase hex token');
}

await fs.mkdir(artifactsDir, { recursive: true });

const pageErrors = [];
const unauthorizedAfterUnlock = [];
let recordingUnauthorized = false;
let browser;
let page;
let failure;

try {
  const launchOptions = { headless: true };
  if (process.env.CHROMIUM_PATH?.trim()) {
    launchOptions.executablePath = process.env.CHROMIUM_PATH.trim();
  }
  browser = await chromium.launch(launchOptions);
  const context = await browser.newContext({
    viewport: { width: 1440, height: 960 },
    deviceScaleFactor: 1,
  });
  page = await context.newPage();

  page.on('pageerror', (error) => {
    pageErrors.push(error instanceof Error ? error.message : String(error));
  });
  page.on('response', (response) => {
    if (recordingUnauthorized && response.status() === 401) {
      unauthorizedAfterUnlock.push(`${response.request().method()} ${response.url()}`);
    }
  });

  await page.goto(`${baseUrl}/`, { waitUntil: 'domcontentloaded' });
  await page.getByText('Your daemon is locked', { exact: true }).waitFor({ timeout: 15_000 });
  // Let the locked hydration settle so a request started before sign-in cannot race into the
  // post-unlock window and look like an authenticated-session authorization failure.
  await page.waitForLoadState('networkidle', { timeout: 8_000 }).catch(() => undefined);
  await page.screenshot({ path: path.join(artifactsDir, '01-locked.png'), fullPage: true });

  const input = page.locator('input[name="daemon-token"]');
  await input.fill(token);
  const authResponsePromise = page.waitForResponse(
    (response) => response.url().includes('/api/auth/session') && response.request().method() === 'POST',
    { timeout: 15_000 },
  );
  await input.press('Enter');
  const authResponse = await authResponsePromise;
  if (authResponse.status() !== 200) {
    throw new Error(`unlock session mint returned HTTP ${authResponse.status()}`);
  }
  recordingUnauthorized = true;

  await page.waitForSelector('input[name="daemon-token"]', { state: 'detached', timeout: 15_000 });
  await page.waitForSelector('textarea[aria-label="Message"]', { state: 'attached', timeout: 15_000 });
  await page.waitForFunction(() => document.querySelectorAll('canvas').length === 1, undefined, { timeout: 15_000 });
  await page.screenshot({ path: path.join(artifactsDir, '02-unlocked.png'), fullPage: true });

  await page.reload({ waitUntil: 'domcontentloaded' });
  await page.waitForSelector('textarea[aria-label="Message"]', { state: 'attached', timeout: 15_000 });
  await page.waitForFunction(() => document.querySelectorAll('canvas').length === 1, undefined, { timeout: 15_000 });
  if (await page.locator('input[name="daemon-token"]').count()) {
    throw new Error('daemon unlock form returned after reload; the HttpOnly session did not persist');
  }
  // Give the post-reload hydration one quiet beat to surface asynchronous page errors and any
  // erroneous unauthorized retries before the final assertions.
  await page.waitForTimeout(1_000);
  await page.screenshot({ path: path.join(artifactsDir, '03-reloaded.png'), fullPage: true });
} catch (error) {
  failure = error;
  if (page) {
    await page.screenshot({ path: path.join(artifactsDir, '99-failure.png'), fullPage: true }).catch(() => undefined);
  }
} finally {
  if (browser) await browser.close().catch(() => undefined);
}

if (pageErrors.length > 0) {
  const detail = redactSecret(pageErrors.join('\n'), token);
  throw new Error(`uncaught browser page errors:\n${detail}`);
}
if (unauthorizedAfterUnlock.length > 0) {
  throw new Error(`observed ${unauthorizedAfterUnlock.length} HTTP 401 response(s) after unlocking`);
}
if (failure) {
  const message = failure instanceof Error ? failure.message : String(failure);
  throw new Error(redactSecret(message, token));
}

console.log('browser smoke passed: locked first run, token unlock, persistent session, one canvas, no page errors');

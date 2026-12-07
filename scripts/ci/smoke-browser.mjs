#!/usr/bin/env node
// Headless browser proof for the installed OpenSUI control plane:
//   1. a first run is locked and the lock screen explains the one-step sign-in;
//   2. a one-click sign-in link minted by `opensui link` signs a fresh browser in and is spent;
//   3. the access-token fallback still unlocks, and the HttpOnly session survives a reload.
// The daemon token (OPENSUI_TOKEN_FILE) and the sign-in link (OPENSUI_SIGNIN_URL_FILE) are
// secrets: they are never written to stdout, stderr, or disk.
import { createRequire } from 'node:module';
import fs from 'node:fs/promises';
import path from 'node:path';

function requiredEnv(name) {
  const value = process.env[name]?.trim();
  if (!value) throw new Error(`${name} is required`);
  return value;
}

function redactSecrets(text, secrets) {
  return secrets.filter(Boolean).reduce((out, secret) => out.split(secret).join('[redacted]'), text);
}

// Resolve the pinned devDependency through the Web UI package: this repository intentionally
// has no root package.json, while scripts/ci is outside apps/web-ui's module scope.
const requireWebUi = createRequire(new URL('../../apps/web-ui/package.json', import.meta.url));
const { chromium } = requireWebUi('playwright-core');

const baseUrl = requiredEnv('OPENSUI_SMOKE_URL').replace(/\/+$/, '');
const tokenFile = requiredEnv('OPENSUI_TOKEN_FILE');
const signInUrlFile = requiredEnv('OPENSUI_SIGNIN_URL_FILE');
const artifactsDir = process.env.OPENSUI_SMOKE_ARTIFACTS_DIR || 'smoke-artifacts';
const token = (await fs.readFile(tokenFile, 'utf8')).trim();
if (!/^[0-9a-f]{64}$/.test(token)) {
  throw new Error('daemon token file does not contain the expected 64-character lowercase hex token');
}
const signInUrl = (await fs.readFile(signInUrlFile, 'utf8')).trim();
const signInCode = signInUrl.split('#signin=')[1] ?? '';
if (!signInUrl.startsWith(`${baseUrl}/#signin=`) || !/^[A-Za-z0-9_-]{43}$/.test(signInCode)) {
  throw new Error('sign-in link file does not hold a one-click link for this daemon');
}
const secrets = [token, signInCode];

await fs.mkdir(artifactsDir, { recursive: true });

const pageErrors = [];
const unauthorizedAfterSignIn = [];
const socketFailuresAfterSignIn = [];
let browser;
let page;
let failure;

// Count a 401 only for requests that STARTED after sign-in. A locked page legitimately gets 401s,
// and one of those can still be in flight when the sign-in completes; classifying by response
// arrival would blame the new session for it.
//
// A rejected websocket upgrade (for example a 401 on /ws) produces no request/response events at
// all, so the live socket is checked separately: after sign-in the workspace must open a socket
// that the daemon accepts and greets (its first frame is the server hello), and any socket error
// after sign-in fails the run. Socket URLs are never logged: some runtimes put a token in them.
function watch(target, label) {
  const state = { recording: false, liveSockets: 0 };
  const startedAfterSignIn = new WeakSet();
  target.on('request', (request) => {
    if (state.recording) startedAfterSignIn.add(request);
  });
  target.on('websocket', (socket) => {
    if (!state.recording) return;
    let greeted = false;
    socket.on('framereceived', () => {
      if (greeted) return;
      greeted = true;
      state.liveSockets += 1;
    });
    socket.on('socketerror', () => {
      socketFailuresAfterSignIn.push(`${label}: a websocket opened after sign-in failed`);
    });
  });
  target.on('pageerror', (error) => {
    pageErrors.push(`${label}: ${error instanceof Error ? error.message : String(error)}`);
  });
  target.on('response', (response) => {
    if (response.status() === 401 && startedAfterSignIn.has(response.request())) {
      unauthorizedAfterSignIn.push(`${label}: ${response.request().method()} ${response.url()}`);
    }
  });
  return state;
}

// A response waiter is created before the action that triggers it. If that action fails first,
// the waiter would later reject unobserved when the browser closes, crashing Node with an error
// that bypasses the redaction below and hides the real cause. Keep every waiter observed.
function observed(promise) {
  promise.catch(() => undefined);
  return promise;
}

// `socketsBefore` must be read BEFORE the action that signs in or reloads: a fast daemon can open
// and greet the new socket before this function is even called.
async function waitForSignedInWorkspace(target, watchState, socketsBefore) {
  await target.waitForSelector('textarea[aria-label="Message"]', { state: 'attached', timeout: 15_000 });
  await target.waitForFunction(() => document.querySelectorAll('canvas').length === 1, undefined, { timeout: 15_000 });
  const deadline = Date.now() + 15_000;
  while (watchState.liveSockets <= socketsBefore) {
    if (Date.now() > deadline) throw new Error('the signed-in workspace never got a live websocket from the daemon');
    await target.waitForTimeout(100);
  }
}

try {
  const launchOptions = { headless: true };
  if (process.env.CHROMIUM_PATH?.trim()) {
    launchOptions.executablePath = process.env.CHROMIUM_PATH.trim();
  }
  browser = await chromium.launch(launchOptions);
  const newContext = () => browser.newContext({ viewport: { width: 1440, height: 960 }, deviceScaleFactor: 1 });

  // 1. First run: locked, with the one-step sign-in instruction.
  const tokenContext = await newContext();
  const tokenPage = await tokenContext.newPage();
  page = tokenPage;
  const tokenWatch = watch(tokenPage, 'token');
  await page.goto(`${baseUrl}/`, { waitUntil: 'domcontentloaded' });
  await page.getByRole('heading', { name: 'Sign in to OpenSUI' }).waitFor({ timeout: 15_000 });
  await page.getByText('opensui link', { exact: true }).first().waitFor({ timeout: 5_000 });
  // Let the locked hydration settle so a request started before sign-in cannot race into the
  // post-unlock window and look like an authenticated-session authorization failure.
  await page.waitForLoadState('networkidle', { timeout: 8_000 }).catch(() => undefined);
  await page.screenshot({ path: path.join(artifactsDir, '01-locked.png'), fullPage: true });

  // 2. One-click sign-in link in a fresh browser.
  const linkContext = await newContext();
  const linkPage = await linkContext.newPage();
  page = linkPage;
  const linkWatch = watch(linkPage, 'link');
  const signInResponsePromise = observed(linkPage.waitForResponse(
    (response) => response.url().endsWith('/api/auth/sign-in') && response.request().method() === 'POST',
    { timeout: 15_000 },
  ));
  const linkSocketsBefore = linkWatch.liveSockets;
  await linkPage.goto(signInUrl, { waitUntil: 'domcontentloaded' });
  const signInResponse = await signInResponsePromise;
  if (signInResponse.status() !== 200) {
    throw new Error(`sign-in link redemption returned HTTP ${signInResponse.status()}`);
  }
  linkWatch.recording = true;
  await waitForSignedInWorkspace(linkPage, linkWatch, linkSocketsBefore);
  if ((await linkPage.evaluate(() => window.location.href)).includes('signin')) {
    throw new Error('the sign-in code was left in the address bar');
  }
  await linkPage.screenshot({ path: path.join(artifactsDir, '04-signed-in-by-link.png'), fullPage: true });

  // The same link is spent: another fresh browser gets the friendly lock screen.
  const spentContext = await newContext();
  const spentPage = await spentContext.newPage();
  page = spentPage;
  watch(spentPage, 'spent');
  await spentPage.goto(signInUrl, { waitUntil: 'domcontentloaded' });
  await spentPage.getByRole('heading', { name: 'Sign in to OpenSUI' }).waitFor({ timeout: 15_000 });
  await spentPage.getByText(/expired or was already used/).first().waitFor({ timeout: 10_000 });
  await spentPage.screenshot({ path: path.join(artifactsDir, '05-link-spent.png'), fullPage: true });
  await spentContext.close();

  // 3. The access-token fallback still unlocks, and the session persists across a reload.
  page = tokenPage;
  await page.getByRole('button', { name: 'Use an access token instead' }).click();
  const input = page.locator('input[name="daemon-token"]');
  await input.fill(token);
  const authResponsePromise = observed(page.waitForResponse(
    (response) => response.url().includes('/api/auth/session') && response.request().method() === 'POST',
    { timeout: 15_000 },
  ));
  const tokenSocketsBefore = tokenWatch.liveSockets;
  await input.press('Enter');
  const authResponse = await authResponsePromise;
  if (authResponse.status() !== 200) {
    throw new Error(`unlock session mint returned HTTP ${authResponse.status()}`);
  }
  tokenWatch.recording = true;

  await page.waitForSelector('input[name="daemon-token"]', { state: 'detached', timeout: 15_000 });
  await waitForSignedInWorkspace(page, tokenWatch, tokenSocketsBefore);
  await page.screenshot({ path: path.join(artifactsDir, '02-unlocked.png'), fullPage: true });

  const reloadSocketsBefore = tokenWatch.liveSockets;
  await page.reload({ waitUntil: 'domcontentloaded' });
  await waitForSignedInWorkspace(page, tokenWatch, reloadSocketsBefore);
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
  throw new Error(`uncaught browser page errors:\n${redactSecrets(pageErrors.join('\n'), secrets)}`);
}
if (unauthorizedAfterSignIn.length > 0) {
  throw new Error(`observed ${unauthorizedAfterSignIn.length} HTTP 401 response(s) after signing in`);
}
if (socketFailuresAfterSignIn.length > 0) {
  throw new Error(`websocket failures after signing in:\n${socketFailuresAfterSignIn.join('\n')}`);
}
if (failure) {
  const message = failure instanceof Error ? failure.message : String(failure);
  throw new Error(redactSecrets(message, secrets));
}

console.log('browser smoke passed: locked first run, one-click sign-in link (then spent), token fallback, persistent session, live websocket, one canvas, no page errors');

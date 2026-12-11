#!/usr/bin/env node
/**
 * Reproducible live product walkthrough recorder for OpenSUI.
 *
 * Boots the real compiled `opensui` binary with its embedded Web UI against a
 * clean throwaway temp data directory and a neutral temp Git repository
 * (`acme-api`), seeds realistic control-plane state through the real daemon
 * REST API, signs in via a real one-click `#signin=` link minted by
 * `opensui link --json`, records a choreographed WebGL2 walkthrough in
 * headless Chromium via CDP screencast, and encodes both:
 *   - High-resolution H.264 MP4 (`shots/opensui-live-demo.mp4`)
 *   - Looping GitHub README animated WebP (`docs/assets/readme/live-demo.webp`)
 *
 * Security hygiene:
 *   - Never reads or exposes host repositories or user files.
 *   - Keeps the throwaway daemon token and one-time sign-in link strictly in
 *     memory and redacts them from any error output.
 */
import { execFile, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import http from 'node:http';
import fsp from 'node:fs/promises';
import net from 'node:net';
import os from 'node:os';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);
const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(SCRIPT_DIR, '..', '..');
const requireFromWebUi = createRequire(path.join(ROOT, 'apps', 'web-ui', 'package.json'));

const VIEWPORT_WIDTH = 1280;
const VIEWPORT_HEIGHT = 720;
const MP4_FPS = 30;
const WEBP_WIDTH = 1280;
const WEBP_HEIGHT = 720;
const MAX_WEBP_BYTES = Math.floor(4.5 * 1024 * 1024);

function usage() {
  console.log(`Usage: node scripts/demo/record-live-demo.mjs [options]

Record a live OpenSUI product walkthrough using the real compiled binary and embedded Web UI.

Options:
  --binary=PATH        Path to compiled opensui binary (default: target/release/opensui)
  --mp4-out=PATH       Output path for H.264 MP4 (default: shots/opensui-live-demo.mp4)
  --webp-out=PATH      Output path for README animated WebP (default: docs/assets/readme/live-demo.webp)
  --frames-dir=PATH    Optional directory to extract 8 key PNG verification frames
  --skip-webp          Only encode the MP4 video
  --help               Show this help
`);
}

function parseArgs(argv) {
  const options = {
    binary: process.env.OPENSUI_DEMO_BINARY || path.join(ROOT, 'target', 'release', 'opensui'),
    mp4Out: path.join(ROOT, 'shots', 'opensui-live-demo.mp4'),
    webpOut: path.join(ROOT, 'docs', 'assets', 'readme', 'live-demo.webp'),
    framesDir: null,
    skipWebp: false,
    help: false,
  };
  for (const arg of argv) {
    if (arg === '--help' || arg === '-h') options.help = true;
    else if (arg === '--skip-webp') options.skipWebp = true;
    else if (arg.startsWith('--binary=')) options.binary = path.resolve(arg.slice('--binary='.length));
    else if (arg.startsWith('--mp4-out=')) options.mp4Out = path.resolve(arg.slice('--mp4-out='.length));
    else if (arg.startsWith('--webp-out=')) options.webpOut = path.resolve(arg.slice('--webp-out='.length));
    else if (arg.startsWith('--frames-dir=')) options.framesDir = path.resolve(arg.slice('--frames-dir='.length));
    else throw new Error(`unknown argument: ${arg}`);
  }
  return options;
}

async function pathExists(target) {
  try {
    await fsp.access(target);
    return true;
  } catch {
    return false;
  }
}

async function binaryPath(envName, preferred, fallback) {
  if (process.env[envName] && await pathExists(process.env[envName])) return process.env[envName];
  if (await pathExists(preferred)) return preferred;
  return fallback;
}

function displayPath(target) {
  if (!target) return String(target);
  const rel = path.relative(ROOT, target);
  if (rel === '') return '.';
  if (!rel.startsWith('..') && !path.isAbsolute(rel)) {
    return rel;
  }
  const home = os.homedir();
  if (home && (target === home || target.startsWith(`${home}${path.sep}`))) {
    return `~${target.slice(home.length)}`;
  }
  return target;
}

async function discoverChromium() {
  for (const envName of ['CHROMIUM_PATH', 'PLAYWRIGHT_CHROMIUM_PATH']) {
    const value = process.env[envName]?.trim();
    if (value && await pathExists(value)) return value;
  }
  const base = process.env.PLAYWRIGHT_BROWSERS_PATH?.trim() || path.join(os.homedir(), '.cache', 'ms-playwright');
  const preferred = [
    path.join(base, 'chromium-1248', 'chrome-linux64', 'chrome'),
    path.join(base, 'chromium-1243', 'chrome-linux64', 'chrome'),
  ];
  for (const candidate of preferred) {
    if (await pathExists(candidate)) return candidate;
  }
  let entries = [];
  try {
    entries = await fsp.readdir(base, { withFileTypes: true });
  } catch {
    throw new Error(`Chromium not found under ${displayPath(base)}; install Playwright Chromium or set CHROMIUM_PATH`);
  }
  const dirs = entries
    .filter((entry) => entry.isDirectory() && /^chromium-\d+/.test(entry.name))
    .map((entry) => entry.name)
    .sort()
    .reverse();
  for (const dir of dirs) {
    for (const suffix of ['chrome-linux64/chrome', 'chrome-linux/chrome']) {
      const candidate = path.join(base, dir, suffix);
      if (await pathExists(candidate)) return candidate;
    }
  }
  throw new Error(`Chromium not found under ${displayPath(base)}; install Playwright Chromium or set CHROMIUM_PATH`);
}

function getFreePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.unref();
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      if (!address || typeof address === 'string') {
        server.close(() => reject(new Error('failed to allocate ephemeral loopback port')));
        return;
      }
      const { port } = address;
      server.close(() => resolve(port));
    });
  });
}

function redactSecrets(text, secrets) {
  let out = secrets.filter(Boolean).reduce((acc, secret) => acc.split(secret).join('[redacted]'), String(text));
  const home = os.homedir();
  if (home) out = out.split(home).join('~');
  return out;
}

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

async function createDemoGitRepo(scratchRoot, onOwnedParent) {
  // Prefer a clean neutral parent path under tmpdir (e.g. /tmp/acme-org/acme-api)
  // so the sidebar's 3-level folder tree displays `acme-org / acme-api` cleanly
  // without random temp directory hashes. Fall back inside scratchRoot if busy.
  let ownedParent = null;
  let parentDir = path.join(os.tmpdir(), 'acme-org');
  try {
    await fsp.mkdir(parentDir, { recursive: false });
    ownedParent = parentDir;
    if (onOwnedParent) onOwnedParent(ownedParent);
  } catch {
    parentDir = path.join(scratchRoot, 'acme-org');
    await fsp.mkdir(parentDir, { recursive: true });
  }
  const repoDir = path.join(parentDir, 'acme-api');
  await fsp.mkdir(path.join(repoDir, 'src', 'auth'), { recursive: true });
  await fsp.writeFile(
    path.join(repoDir, 'README.md'),
    '# acme-api\n\nCore authentication and billing service.\n',
    'utf8',
  );
  await fsp.writeFile(
    path.join(repoDir, 'Cargo.toml'),
    '[package]\nname = "acme-api"\nversion = "0.4.1"\nedition = "2024"\n',
    'utf8',
  );
  await fsp.writeFile(
    path.join(repoDir, 'src', 'auth', 'session.rs'),
    [
      'pub const SESSION_TTL_DAYS: u64 = 30;',
      '',
      'pub fn should_rotate_session(age_days: u64) -> bool {',
      '    age_days >= 1',
      '}',
      '',
    ].join('\n'),
    'utf8',
  );
  await fsp.writeFile(
    path.join(repoDir, 'src', 'auth', 'rotation.rs'),
    [
      'pub fn verify_one_time_link(spent: bool, expired: bool) -> bool {',
      '    !spent && !expired',
      '}',
      '',
    ].join('\n'),
    'utf8',
  );

  const gitEnv = {
    ...process.env,
    GIT_AUTHOR_NAME: 'Alex Rivera',
    GIT_AUTHOR_EMAIL: 'alex@acme.dev',
    GIT_COMMITTER_NAME: 'Alex Rivera',
    GIT_COMMITTER_EMAIL: 'alex@acme.dev',
  };
  await execFileAsync('git', ['init', '-b', 'main'], { cwd: repoDir, env: gitEnv });
  await execFileAsync('git', ['add', '.'], { cwd: repoDir, env: gitEnv });
  await execFileAsync('git', ['commit', '-m', 'chore: initialize acme-api auth service'], { cwd: repoDir, env: gitEnv });
  return { repoDir, ownedParent };
}

/**
 * Lightweight loopback OpenAI-compatible SSE server used solely during the demo run
 * so the real Rust `opensui` engine executes authentic turns through `LocalOpenAiAdapter`
 * with deterministic streamed replies and real context token accounting.
 */
async function startLocalLlmStub() {
  const server = http.createServer(async (req, res) => {
    const url = new URL(req.url || '/', 'http://127.0.0.1');
    if (req.method === 'GET' && url.pathname === '/v1/models') {
      res.writeHead(200, { 'content-type': 'application/json' });
      res.end(JSON.stringify({
        object: 'list',
        data: [
          { id: 'qwen2.5-coder:32b', object: 'model' },
          { id: 'deepseek-r1:32b', object: 'model' },
        ],
      }));
      return;
    }

    if (req.method === 'POST' && url.pathname === '/v1/chat/completions') {
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      let promptText = '';
      try {
        const parsed = JSON.parse(Buffer.concat(chunks).toString('utf8'));
        const userMsg = [...(parsed.messages || [])].reverse().find((item) => item.role === 'user');
        promptText = String(userMsg?.content || '');
      } catch {
        promptText = '';
      }

      const reply = promptText.toLowerCase().includes('session rotation')
        ? [
          'Completed sliding 30-day session rotation in an isolated Git worktree (`feat/session-rotation`) without touching your main checkout.\n\n',
          '- **Implementation:** Added sliding expiry renewal in `src/auth/session.rs` and replay guards in `src/auth/rotation.rs`\n',
          '- **Security:** Raw daemon token stays file-backed (`0600`); one-time `#signin=` links still expire after 15m and burn on first use\n',
          '- **Verification:** `cargo test --workspace` — **18 passed, 0 failed**\n\n',
          'Opened **PR #142** with a 60-second review guide and paused at the **Needs You** approval gate before release.',
        ]
        : [
          'Audited the diff on `feat/session-rotation`: ',
          'zero raw secrets in code or logs, ',
          'Vault-brokered credentials remain outside prompts, ',
          'and all **18 tests** pass. ',
          'Ready for your approval on **PR #142**.',
        ];

      res.writeHead(200, {
        'content-type': 'text/event-stream; charset=utf-8',
        'cache-control': 'no-cache',
        connection: 'keep-alive',
      });
      const chunkDelay = promptText.toLowerCase().includes('session rotation') ? 10 : 75;
      for (const piece of reply) {
        const event = {
          id: `chatcmpl_${randomUUID().slice(0, 8)}`,
          object: 'chat.completion.chunk',
          choices: [{ index: 0, delta: { content: piece }, finish_reason: null }],
        };
        res.write(`data: ${JSON.stringify(event)}\n\n`);
        await sleep(chunkDelay);
      }
      const usageEvent = {
        id: `chatcmpl_${randomUUID().slice(0, 8)}`,
        object: 'chat.completion.chunk',
        choices: [{ index: 0, delta: {}, finish_reason: 'stop' }],
        usage: {
          prompt_tokens: 28400,
          completion_tokens: 1420,
          total_tokens: 29820,
        },
      };
      res.write(`data: ${JSON.stringify(usageEvent)}\n\n`);
      res.write('data: [DONE]\n\n');
      res.end();
      return;
    }

    res.writeHead(404, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ error: 'not found' }));
  });

  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  const address = server.address();
  const port = typeof address === 'object' && address ? address.port : 0;
  return {
    baseUrl: `http://127.0.0.1:${port}/v1`,
    close: () => new Promise((resolve) => server.close(() => resolve())),
  };
}

async function stopChildProcess(child) {
  if (!child || child.exitCode !== null || child.killed) return;
  const exited = new Promise((resolve) => {
    child.once('exit', resolve);
  });
  child.kill('SIGTERM');
  const winner = await Promise.race([
    exited.then(() => 'exited'),
    sleep(5_000).then(() => 'timeout'),
  ]);
  if (winner === 'timeout' && child.exitCode === null) {
    child.kill('SIGKILL');
    await Promise.race([exited, sleep(2_000)]);
  }
}

async function waitForHealth(baseUrl, child, timeoutMs = 20_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (child.exitCode !== null) {
      throw new Error(`opensui daemon exited early with code ${child.exitCode}`);
    }
    try {
      const response = await fetch(`${baseUrl}/health`);
      if (response.ok) {
        const json = await response.json();
        if (json?.service === 'opensui-server') return;
      }
    } catch {
      // daemon still binding
    }
    await sleep(120);
  }
  throw new Error(`opensui daemon did not become healthy at ${baseUrl}/health within ${timeoutMs}ms`);
}

function makeDaemonApi(baseUrl, token) {
  return async function apiRequest(method, apiPath, body) {
    const headers = {
      authorization: `Bearer ${token}`,
      accept: 'application/json',
    };
    let payload;
    if (body !== undefined) {
      headers['content-type'] = 'application/json';
      payload = JSON.stringify(body);
    }
    const response = await fetch(`${baseUrl}${apiPath}`, {
      method,
      headers,
      body: payload,
    });
    const text = await response.text();
    if (!response.ok) {
      throw new Error(`${method} ${apiPath} failed (HTTP ${response.status}): ${text.slice(0, 320)}`);
    }
    if (!text) return null;
    try {
      return JSON.parse(text);
    } catch {
      return text;
    }
  };
}

async function seedDemoWorkspace(api, repoDir) {
  // 1. Register neutral local project `acme-api`
  const projectReply = await api('POST', '/api/projects', {
    slug: 'acme-api',
    name: 'acme-api',
    description: 'Core authentication & billing API service',
    repo_path: repoDir,
    default_branch: 'main',
    aliases: ['auth', 'billing'],
    tags: ['rust', 'security'],
    default_access_policy: 'ASK_FIRST',
  });
  const project = projectReply.project;

  // 2. Create 3 adorable 3D Sui Droplets with distinct shapes & materials
  const mizu = await api('POST', '/api/agents', {
    name: 'Mizu',
    role_title: 'Principal Engineer',
    execution_role: 'ORCHESTRATOR',
    workspace_path: repoDir,
    standing_instructions: 'Work in isolated Git worktrees, run tests before proposing changes, and pause at review gates.',
    droplet_config: {
      shape: 'classic_tear',
      material: 'aqua_glass',
      primary_color: '#38BDF8',
      core_glow_color: '#CFFAFE',
      accent_color: '#0284C7',
      particles: 'bubbles',
      resting_expression: 'cheerful',
      headgear: 'none',
      eyewear: 'none',
    },
    primary_provider: 'local',
    primary_model: 'qwen2.5-coder:32b',
    reasoning_effort: 'high',
    access_policy: 'ASK_FIRST',
    busy_message_mode: 'QUEUE',
  });

  const sora = await api('POST', '/api/agents', {
    name: 'Sora',
    role_title: 'Security Reviewer',
    execution_role: 'SPECIALIST',
    workspace_path: repoDir,
    standing_instructions: 'Audit authentication flows, secret boundaries, and pull request diffs.',
    droplet_config: {
      shape: 'chubby_mochi',
      material: 'jelly_slime',
      primary_color: '#34D399',
      core_glow_color: '#D1FAE5',
      accent_color: '#059669',
      particles: 'sparkles',
      resting_expression: 'attentive',
      headgear: 'lotus_leaf',
      eyewear: 'none',
    },
    primary_provider: 'claude-code',
    primary_model: 'claude-sonnet-4-6',
    reasoning_effort: 'high',
    access_policy: 'ASK_FIRST',
    busy_message_mode: 'QUEUE',
  });

  const kumo = await api('POST', '/api/agents', {
    name: 'Kumo',
    role_title: 'Release & Ops',
    execution_role: 'SPECIALIST',
    workspace_path: repoDir,
    standing_instructions: 'Coordinate staging deployments, release tags, and quota health.',
    droplet_config: {
      shape: 'aqua_jellyfish',
      material: 'plush_felt',
      primary_color: '#818CF8',
      core_glow_color: '#E0E7FF',
      accent_color: '#4F46E5',
      particles: 'orbit_drops',
      resting_expression: 'calm_zen',
      headgear: 'none',
      eyewear: 'none',
    },
    primary_provider: 'codex',
    primary_model: 'gpt-5.4',
    reasoning_effort: 'medium',
    access_policy: 'WORKSPACE_ONLY',
    busy_message_mode: 'QUEUE',
  });

  // Assign the team to `acme-api`
  await api('PUT', `/api/projects/${project.id}/agents`, {
    agents: [
      { agent_id: mizu.id, role: 'lead', is_primary: true },
      { agent_id: sora.id, role: 'reviewer', is_primary: false },
      { agent_id: kumo.id, role: 'ops', is_primary: false },
    ],
  });

  // Put Sora in `VERIFYING` so the sidebar `Working Now` section is alive
  await api('PATCH', `/api/agents/${sora.id}`, { status: 'VERIFYING' });

  // 3. Create Mizu's Main Chat thread + a side branch thread for header tabs
  const mainThread = await api('POST', '/api/threads', {
    agent_id: mizu.id,
    title: 'Main Chat',
    repo_path: repoDir,
    project_id: project.id,
    provider: 'local',
    model: 'qwen2.5-coder:32b',
    reasoning_effort: 'high',
  });

  await api('POST', '/api/threads', {
    agent_id: mizu.id,
    title: 'feat/session-rotation',
    repo_path: repoDir,
    project_id: project.id,
    provider: 'local',
    model: 'qwen2.5-coder:32b',
    reasoning_effort: 'high',
  });

  // Run one real turn through the local OpenAI-compatible stub so SQLite has genuine messages & tokens
  await api('POST', `/api/threads/${mainThread.id}/messages`, {
    content: 'Implement sliding 30-day session rotation in acme-api on an isolated worktree branch, run tests, and prepare PR #142 for my review.',
    mode: 'steer',
  });

  // 4. Create a Playbook with a real Human Gate and run it -> real PLAYBOOK_GATE attention item!
  const playbookIr = {
    id: 'session-rotation-release-gate',
    version: '1',
    inputs: [{ name: 'pr_ref', input_type: 'string', required: true }],
    policies: { minimum_sandbox_tier: 1, secret_scopes: ['github_pr_merge'] },
    nodes: {
      'merge-pr-142': {
        id: 'merge-pr-142',
        kind: {
          type: 'human_gate',
          config: { card: 'diff_review · feat/session-rotation · Vault isolated · 18 tests green' },
        },
      },
    },
    edges: [],
  };
  const playbookMarkdown = [
    '# Playbook: Release Gate · feat/session-rotation',
    '',
    'Pauses autonomous merge until the owner reviews the 60-second PR brief and approves release.',
    'All credentials remain Vault-brokered and redacted at the control-plane boundary.',
    '',
    '```json opensui-pir',
    JSON.stringify(playbookIr, null, 2),
    '```',
    '',
  ].join('\n');

  const playbook = await api('POST', '/api/playbooks', {
    slug: 'session-rotation-release-gate',
    title: 'Release Gate · Session Rotation',
    markdown: playbookMarkdown,
  });

  await api('POST', `/api/playbooks/${playbook.id}/run`, {
    agent_id: mizu.id,
    thread_id: mainThread.id,
    inputs: { pr_ref: 'acme/acme-api#142' },
  });

  // 5. Track a real PR #142 with a genuine unified diff -> Rust ReviewGuideEngine builds a ready 60s guide!
  const sampleUnifiedDiff = [
    'diff --git a/src/auth/session.rs b/src/auth/session.rs',
    'index 12a9b4c..9f82e10 100644',
    '--- a/src/auth/session.rs',
    '+++ b/src/auth/session.rs',
    '@@ -1,5 +1,14 @@',
    ' pub const SESSION_TTL_DAYS: u64 = 30;',
    '+pub const SLIDING_RENEW_AFTER_HOURS: u64 = 12;',
    ' ',
    ' pub fn should_rotate_session(age_days: u64) -> bool {',
    '     age_days >= 1',
    ' }',
    '+',
    '+pub fn renew_sliding_expiry(now_epoch: u64, last_seen_epoch: u64) -> u64 {',
    '+    let elapsed_hours = now_epoch.saturating_sub(last_seen_epoch) / 3600;',
    '+    if elapsed_hours >= SLIDING_RENEW_AFTER_HOURS {',
    '+        now_epoch + SESSION_TTL_DAYS * 86_400',
    '+    } else {',
    '+        last_seen_epoch + SESSION_TTL_DAYS * 86_400',
    '+    }',
    '+}',
    'diff --git a/src/auth/rotation.rs b/src/auth/rotation.rs',
    'index 7c44120..d41e9aa 100644',
    '--- a/src/auth/rotation.rs',
    '+++ b/src/auth/rotation.rs',
    '@@ -1,3 +1,10 @@',
    ' pub fn verify_one_time_link(spent: bool, expired: bool) -> bool {',
    '     !spent && !expired',
    ' }',
    '+',
    '+pub fn assert_daemon_token_not_in_cookie(cookie_value: &str, token_hash: &str) -> bool {',
    '+    !cookie_value.contains(token_hash)',
    '+}',
    '',
  ].join('\n');

  await api('POST', '/api/forge/prs', {
    provider: 'gitea',
    host: 'git.acme.dev',
    repo: 'acme/acme-api',
    number: 142,
    title: 'Rotate 30-day sliding browser sessions without exposing daemon token',
    body: 'Sliding 30-day browser sessions renew on active use while one-time sign-in links remain single-use and the raw daemon token stays file-backed.',
    author: 'mizu-bot',
    branch: 'feat/session-rotation',
    base_branch: 'main',
    head_sha: '9f82e10d41e9aa3c7b2015a8e41f0b1234567890',
    status: 'open',
    thread_id: mainThread.id,
    files: [
      { path: 'src/auth/session.rs', additions: 9, deletions: 0, status: 'modified' },
      { path: 'src/auth/rotation.rs', additions: 7, deletions: 0, status: 'modified' },
    ],
    unified_diff: sampleUnifiedDiff,
  });

  // 6. Create a real Vault Secret Request so Vault isolation is visible in Needs You
  await api('POST', '/api/secrets/requests', {
    thread_id: mainThread.id,
    agent_id: mizu.id,
    label: 'GITHUB_RELEASE_TOKEN',
    reason: 'Vault-brokered release token for tagging v0.4.2 on acme/acme-api. Write-only to the encrypted daemon vault — never placed into prompts or transcripts.',
    expires_in_seconds: 1800,
  });

  // 7. Install 4 curated MCP apps from the real 25-app directory
  for (const slug of ['github', 'linear', 'notion', 'playwright']) {
    await api('POST', '/api/applications', {
      slug,
      client_request_id: randomUUID(),
    });
  }

  // 8. Ingest real Quota Guard telemetry snapshots (two points per account -> real burn rate!)
  const nowMs = Date.now();
  const thirtyMinsAgoIso = new Date(nowMs - 30 * 60_000).toISOString();
  const nowIso = new Date(nowMs).toISOString();
  const quotaProfiles = [
    {
      provider: 'claude-code',
      accountId: 'claude-code:primary',
      label: 'Claude Code · Primary',
      email: 'eng@acme.dev',
      model: 'claude-sonnet-4-6',
      prevUsed: 38.5,
      currUsed: 42.0,
      resetAt: new Date(nowMs + 3.5 * 3600_000).toISOString(),
    },
    {
      provider: 'codex',
      accountId: 'codex:team',
      label: 'Codex · Team Pool',
      email: 'ops@acme.dev',
      model: 'gpt-5.4',
      prevUsed: 25.0,
      currUsed: 28.0,
      resetAt: new Date(nowMs + 5.2 * 3600_000).toISOString(),
    },
    {
      provider: 'gemini',
      accountId: 'gemini:workspace',
      label: 'Gemini CLI · Workspace',
      email: 'team@acme.dev',
      model: 'gemini-2.5-pro',
      prevUsed: 16.5,
      currUsed: 18.0,
      resetAt: new Date(nowMs + 11.4 * 3600_000).toISOString(),
    },
  ];

  for (const q of quotaProfiles) {
    for (const [checkedAt, usedPct] of [[thirtyMinsAgoIso, q.prevUsed], [nowIso, q.currUsed]]) {
      await api('POST', '/api/quota/snapshots', {
        provider: q.provider,
        label: q.label,
        account_email: q.email,
        snapshot: {
          provider_account_id: q.accountId,
          checked_at: checkedAt,
          windows: [{
            id: 'five_hour_session',
            kind: 'session',
            label: '5-hour rolling window',
            used_percent: usedPct,
            resets_at: q.resetAt,
            window_duration_mins: 300,
            model_ids: [q.model],
            provider_ids: [q.provider],
            unit: 'percent_only',
          }],
          zero_spend_cap: false,
          evidence: 'native_exact',
          staleness_seconds: 12,
        },
      });
    }
  }

  return { project, mizu, sora, kumo, mainThread };
}

/**
 * Injects a crisp visual cursor overlay (pointer + subtle water-ripple click ring)
 * purely in the headless recording browser so viewers can follow every glide and click.
 */
const CURSOR_OVERLAY_SCRIPT = `
(() => {
  if (window.__opensuiDemoCursorInstalled) return;
  window.__opensuiDemoCursorInstalled = true;

  const install = () => {
    if (!document.body || document.getElementById('opensui-demo-cursor')) return;
    const style = document.createElement('style');
    style.textContent = \`
      #opensui-demo-cursor {
        position: fixed;
        left: 0;
        top: 0;
        width: 24px;
        height: 24px;
        pointer-events: none;
        z-index: 2147483647;
        transform: translate3d(-100px, -100px, 0);
        filter: drop-shadow(0 2px 5px rgba(15, 23, 42, 0.34));
        will-change: transform;
      }
      #opensui-demo-cursor.pressing svg {
        transform: scale(0.88);
      }
      #opensui-demo-cursor svg {
        width: 24px;
        height: 24px;
        display: block;
        transition: transform 90ms ease-out;
      }
      .opensui-demo-ripple {
        position: fixed;
        width: 14px;
        height: 14px;
        margin-left: -7px;
        margin-top: -7px;
        border-radius: 999px;
        border: 2px solid rgba(14, 165, 233, 0.85);
        background: rgba(56, 189, 248, 0.22);
        pointer-events: none;
        z-index: 2147483646;
        animation: opensui-demo-ripple-anim 420ms cubic-bezier(0.22, 1, 0.36, 1) forwards;
      }
      @keyframes opensui-demo-ripple-anim {
        0% { transform: scale(0.5); opacity: 0.95; }
        100% { transform: scale(2.8); opacity: 0; }
      }
    \`;
    document.head.appendChild(style);

    const cursor = document.createElement('div');
    cursor.id = 'opensui-demo-cursor';
    cursor.innerHTML = \`
      <svg viewBox="0 0 24 24" fill="none" xmlns="http://www.w3.org/2000/svg">
        <path d="M5.2 3.2L19.1 12.1L12.6 13.5L9.5 19.6L5.2 3.2Z" fill="#0F172A" stroke="#FFFFFF" stroke-width="1.8" stroke-linejoin="round"/>
      </svg>
    \`;
    document.body.appendChild(cursor);

    window.addEventListener('mousemove', (event) => {
      cursor.style.transform = \`translate3d(\${event.clientX - 4}px, \${event.clientY - 2}px, 0)\`;
    }, { passive: true, capture: true });

    window.addEventListener('mousedown', (event) => {
      cursor.classList.add('pressing');
      const ripple = document.createElement('div');
      ripple.className = 'opensui-demo-ripple';
      ripple.style.left = \`\${event.clientX}px\`;
      ripple.style.top = \`\${event.clientY}px\`;
      document.body.appendChild(ripple);
      window.setTimeout(() => ripple.remove(), 460);
    }, { passive: true, capture: true });

    window.addEventListener('mouseup', () => {
      cursor.classList.remove('pressing');
    }, { passive: true, capture: true });
  };

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', install, { once: true });
  } else {
    install();
  }
})();
`;

function easeInOutCubic(t) {
  return t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2;
}

class SmoothPointer {
  constructor(page) {
    this.page = page;
    this.x = 640;
    this.y = 360;
  }

  async teleport(x, y) {
    this.x = x;
    this.y = y;
    await this.page.mouse.move(x, y);
  }

  async moveTo(targetX, targetY, durationMs = 460) {
    const startX = this.x;
    const startY = this.y;
    const startMs = Date.now();
    while (true) {
      const elapsed = Date.now() - startMs;
      const t = durationMs <= 0 ? 1 : Math.min(1, elapsed / durationMs);
      const k = easeInOutCubic(t);
      const nx = startX + (targetX - startX) * k;
      const ny = startY + (targetY - startY) * k;
      this.x = nx;
      this.y = ny;
      await this.page.mouse.move(nx, ny);
      if (t >= 1) break;
      await sleep(24);
    }
  }

  async centerOf(locator) {
    await locator.waitFor({ state: 'visible', timeout: 12_000 });
    await locator.scrollIntoViewIfNeeded().catch(() => undefined);
    const box = await locator.boundingBox();
    if (!box) throw new Error('target element has no bounding box');
    return {
      x: box.x + box.width / 2,
      y: box.y + box.height / 2,
      box,
    };
  }

  async glideAndClick(locator, { moveMs = 520, hoverMs = 180, afterMs = 350 } = {}) {
    const { x, y } = await this.centerOf(locator);
    await this.moveTo(x, y, moveMs);
    if (hoverMs > 0) await sleep(hoverMs);
    await this.page.mouse.down();
    await sleep(75);
    await this.page.mouse.up();
    if (afterMs > 0) await sleep(afterMs);
    return { x, y };
  }
}

async function startScreencastRecorder(cdp, framesOutDir) {
  await fsp.mkdir(framesOutDir, { recursive: true });
  const frames = [];
  const pendingWrites = new Set();
  let stopped = false;
  let seq = 0;

  cdp.on('Page.screencastFrame', (payload) => {
    const { data, metadata, sessionId } = payload;
    // Acknowledge immediately so Chromium keeps streaming smoothly.
    cdp.send('Page.screencastFrameAck', { sessionId }).catch(() => undefined);
    if (stopped) return;
    seq += 1;
    const filename = `frame-${String(seq).padStart(5, '0')}.jpg`;
    const filePath = path.join(framesOutDir, filename);
    const timestamp = typeof metadata?.timestamp === 'number' && Number.isFinite(metadata.timestamp)
      ? metadata.timestamp
      : Date.now() / 1000;
    const entry = { filePath, timestamp, seq };
    frames.push(entry);
    const writePromise = fsp.writeFile(filePath, Buffer.from(data, 'base64'))
      .finally(() => pendingWrites.delete(writePromise));
    pendingWrites.add(writePromise);
  });

  await cdp.send('Page.startScreencast', {
    format: 'jpeg',
    quality: 95,
    everyNthFrame: 1,
    maxWidth: VIEWPORT_WIDTH,
    maxHeight: VIEWPORT_HEIGHT,
  });

  return {
    async stop() {
      stopped = true;
      await cdp.send('Page.stopScreencast').catch(() => undefined);
      await Promise.all(Array.from(pendingWrites));
      const endTimestamp = Date.now() / 1000;
      return { frames, endTimestamp };
    },
    count() {
      return frames.length;
    },
  };
}

async function buildConcatList(frames, endTimestamp, listPath) {
  if (frames.length < 2) {
    throw new Error(`too few screencast frames captured (${frames.length})`);
  }
  const lines = ['ffconcat version 1.0'];
  for (let i = 0; i < frames.length; i += 1) {
    const current = frames[i];
    const isLast = i + 1 === frames.length;
    const nextTs = !isLast ? frames[i + 1].timestamp : endTimestamp;
    const rawDt = nextTs - current.timestamp;
    const maxHold = isLast ? 0.65 : 1.5;
    const dt = Number.isFinite(rawDt) ? Math.max(0.016, Math.min(rawDt, maxHold)) : 1 / MP4_FPS;
    lines.push(`file '${current.filePath.replaceAll("'", "'\\''")}'`);
    lines.push(`duration ${dt.toFixed(6)}`);
  }
  // Repeat final frame per ffmpeg concat demuxer spec so it holds for its full duration.
  const last = frames[frames.length - 1];
  lines.push(`file '${last.filePath.replaceAll("'", "'\\''")}'`);
  await fsp.writeFile(listPath, `${lines.join('\n')}\n`, 'utf8');
}

async function probeMedia(filePath) {
  const ffprobe = await binaryPath('FFPROBE_PATH', '/usr/bin/ffprobe', 'ffprobe');
  const { stdout } = await execFileAsync(ffprobe, [
    '-v', 'error',
    '-show_entries', 'format=duration,size:stream=width,height,codec_name,pix_fmt,r_frame_rate',
    '-of', 'json',
    filePath,
  ]);
  const parsed = JSON.parse(stdout);
  const stream = parsed.streams?.[0] ?? {};
  const stat = await fsp.stat(filePath);
  return {
    width: stream.width,
    height: stream.height,
    codec: stream.codec_name,
    pixFmt: stream.pix_fmt,
    durationSec: Number(parsed.format?.duration ?? 0),
    bytes: stat.size,
  };
}

async function encodeMp4(concatListPath, mp4Out) {
  const ffmpeg = await binaryPath('FFMPEG_PATH', '/usr/bin/ffmpeg', 'ffmpeg');
  await fsp.mkdir(path.dirname(mp4Out), { recursive: true });
  await execFileAsync(ffmpeg, [
    '-hide_banner',
    '-loglevel', 'error',
    '-y',
    '-f', 'concat',
    '-safe', '0',
    '-i', concatListPath,
    '-vf', `fps=${MP4_FPS},scale=${VIEWPORT_WIDTH}:${VIEWPORT_HEIGHT}:flags=lanczos:in_range=full:out_range=tv,format=yuv420p`,
    '-c:v', 'libx264',
    '-preset', 'slow',
    '-crf', '18',
    '-pix_fmt', 'yuv420p',
    '-color_range', 'tv',
    '-colorspace', 'bt709',
    '-color_primaries', 'bt709',
    '-color_trc', 'bt709',
    '-movflags', '+faststart',
    '-an',
    mp4Out,
  ]);
  return probeMedia(mp4Out);
}

async function encodeAnimatedWebp(mp4Path, webpOut) {
  const ffmpeg = await binaryPath('FFMPEG_PATH', '/usr/bin/ffmpeg', 'ffmpeg');
  await fsp.mkdir(path.dirname(webpOut), { recursive: true });

  // Try crispest settings first and dial down slightly only if over the 4.5 MiB target budget.
  const presets = [
    { fps: 13, quality: 76, width: WEBP_WIDTH, height: WEBP_HEIGHT },
    { fps: 12, quality: 72, width: 1200, height: 675 },
    { fps: 12, quality: 68, width: 1200, height: 675 },
    { fps: 10, quality: 62, width: 1120, height: 630 },
  ];

  let lastInfo = null;
  for (const preset of presets) {
    await execFileAsync(ffmpeg, [
      '-hide_banner',
      '-loglevel', 'error',
      '-y',
      '-i', mp4Path,
      '-vf', `fps=${preset.fps},scale=${preset.width}:${preset.height}:flags=lanczos`,
      '-c:v', 'libwebp_anim',
      '-lossless', '0',
      '-q:v', String(preset.quality),
      '-compression_level', '6',
      '-preset', 'drawing',
      '-loop', '0',
      '-an',
      webpOut,
    ]);
    const stat = await fsp.stat(webpOut);
    lastInfo = { ...preset, bytes: stat.size };
    if (stat.size <= MAX_WEBP_BYTES) {
      return lastInfo;
    }
  }
  return lastInfo;
}

async function extractInspectionFrames(mp4Path, durationSec, framesDir, marks) {
  const ffmpeg = await binaryPath('FFMPEG_PATH', '/usr/bin/ffmpeg', 'ffmpeg');
  await fsp.mkdir(framesDir, { recursive: true });
  const targets = marks.length > 0
    ? marks
    : [
      { name: '01-workspace-landing', ts: durationSec * 0.03 },
      { name: '02-droplet-studio-3d', ts: durationSec * 0.14 },
      { name: '03-droplet-studio-materials', ts: durationSec * 0.21 },
      { name: '04-thread-execution-model', ts: durationSec * 0.33 },
      { name: '05-live-chat-reply', ts: durationSec * 0.48 },
      { name: '06-needs-you-pr-guide', ts: durationSec * 0.61 },
      { name: '07-needs-you-approved', ts: durationSec * 0.74 },
      { name: '08-apps-directory', ts: durationSec * 0.85 },
      { name: '09-quota-guard', ts: durationSec * 0.92 },
      { name: '10-calm-workspace-return', ts: durationSec * 0.98 },
    ];
  const extracted = [];
  for (const item of targets) {
    const ts = Math.max(0.15, Math.min(durationSec - 0.15, item.ts));
    const outPath = path.join(framesDir, `${item.name}.png`);
    await execFileAsync(ffmpeg, [
      '-hide_banner',
      '-loglevel', 'error',
      '-y',
      '-ss', ts.toFixed(2),
      '-i', mp4Path,
      '-frames:v', '1',
      outPath,
    ]);
    extracted.push({ name: item.name, ts: Number(ts.toFixed(2)), path: outPath });
  }
  return extracted;
}

async function run() {
  const options = parseArgs(process.argv.slice(2));
  if (options.help) {
    usage();
    return;
  }

  if (!await pathExists(options.binary)) {
    throw new Error(`compiled opensui binary not found at ${displayPath(options.binary)}; build it with: pnpm --dir apps/web-ui build && cargo build --release --locked --bin opensui --features embed-web-ui`);
  }

  const chromiumPath = await discoverChromium();
  const { chromium } = requireFromWebUi('playwright-core');

  const secrets = [];
  let scratchRoot = null;
  let llmStub = null;
  let daemon = null;
  let browser = null;
  let ownedRepoParent = null;
  let cleanupPromise = null;

  const cleanupResources = () => {
    if (cleanupPromise) return cleanupPromise;
    cleanupPromise = (async () => {
      if (browser) await browser.close().catch(() => undefined);
      await stopChildProcess(daemon);
      if (llmStub) await llmStub.close().catch(() => undefined);
      if (ownedRepoParent) await fsp.rm(ownedRepoParent, { recursive: true, force: true }).catch(() => undefined);
      if (scratchRoot) await fsp.rm(scratchRoot, { recursive: true, force: true }).catch(() => undefined);
    })();
    return cleanupPromise;
  };

  const onSignal = (signalName, exitCode) => {
    console.error(`demo: received ${signalName}; cleaning up daemon and temporary files`);
    cleanupResources()
      .catch(() => undefined)
      .finally(() => {
        process.exit(exitCode);
      });
  };
  const onSigInt = () => onSignal('SIGINT', 130);
  const onSigTerm = () => onSignal('SIGTERM', 143);
  process.once('SIGINT', onSigInt);
  process.once('SIGTERM', onSigTerm);

  try {
    scratchRoot = await fsp.mkdtemp(path.join(os.tmpdir(), 'opensui-demo-'));
    const dataDir = path.join(scratchRoot, 'data');
    const daemonHome = path.join(scratchRoot, 'home');
    const framesRoot = path.join(scratchRoot, 'screencast');
    await fsp.mkdir(dataDir, { recursive: true, mode: 0o700 });
    await fsp.mkdir(daemonHome, { recursive: true, mode: 0o700 });

    const repoInfo = await createDemoGitRepo(scratchRoot, (dir) => {
      ownedRepoParent = dir;
    });
    const demoRepoDir = repoInfo.repoDir;
    llmStub = await startLocalLlmStub();
    const port = await getFreePort();
    const baseUrl = `http://127.0.0.1:${port}`;

    const daemonEnv = {
      PATH: process.env.PATH || '/usr/local/bin:/usr/bin:/bin',
      HOME: daemonHome,
      LANG: 'C.UTF-8',
      OPENSUI_DATA_DIR: dataDir,
      OPENSUI_LOCAL_OPENAI_URL: llmStub.baseUrl,
    };

    // Initialize clean SQLite + daemon.token
    await execFileAsync(options.binary, ['init'], { env: daemonEnv });
    const daemonToken = (await fsp.readFile(path.join(dataDir, 'daemon.token'), 'utf8')).trim();
    secrets.push(daemonToken);

    // Start the real compiled opensui daemon with embedded Web UI
    const daemonLogs = [];
    daemon = spawn(options.binary, ['serve', '--bind', `127.0.0.1:${port}`], {
      env: daemonEnv,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    daemon.stdout.on('data', (chunk) => daemonLogs.push(String(chunk)));
    daemon.stderr.on('data', (chunk) => daemonLogs.push(String(chunk)));

    await waitForHealth(baseUrl, daemon);
    console.log(`demo: real opensui daemon healthy at ${baseUrl}`);

    // Seed realistic workspace via real daemon REST API
    const api = makeDaemonApi(baseUrl, daemonToken);
    const seeded = await seedDemoWorkspace(api, demoRepoDir);
    console.log(`demo: seeded project "${seeded.project.name}", 3 droplets, PR #142, playbook gate, Vault request, 4 MCP apps, and 3 Quota Guard providers`);

    // Mint a real one-click `#signin=` link via `opensui link --json`
    const { stdout: linkJsonText } = await execFileAsync(
      options.binary,
      ['link', '--json'],
      { env: { ...daemonEnv, OPENSUI_DAEMON_URL: baseUrl } },
    );
    const linkData = JSON.parse(linkJsonText);
    const localLink = (linkData.links || []).find((entry) => entry.kind === 'local')?.url;
    if (!localLink || !localLink.startsWith(`${baseUrl}/#signin=`)) {
      throw new Error('opensui link --json did not return a valid local #signin= link');
    }
    const signInCode = localLink.split('#signin=')[1] ?? '';
    secrets.push(signInCode);

    // Launch headless Chromium with WebGL2 enabled via SwiftShader ANGLE
    browser = await chromium.launch({
      executablePath: chromiumPath,
      headless: true,
      args: [
        '--disable-dev-shm-usage',
        '--use-gl=angle',
        '--use-angle=swiftshader',
        '--enable-webgl',
        '--enable-unsafe-swiftshader',
        '--ignore-gpu-blocklist',
        '--font-render-hinting=none',
      ],
    });

    const context = await browser.newContext({
      viewport: { width: VIEWPORT_WIDTH, height: VIEWPORT_HEIGHT },
      deviceScaleFactor: 1,
      colorScheme: 'light',
      reducedMotion: 'no-preference',
    });

    await context.addInitScript(CURSOR_OVERLAY_SCRIPT);
    const page = await context.newPage();

    const pageErrors = [];
    const badResponses = [];
    let recordingActive = false;
    page.on('pageerror', (err) => pageErrors.push(err instanceof Error ? err.message : String(err)));
    page.on('response', (res) => {
      if (!recordingActive) return;
      if (res.status() >= 400) {
        badResponses.push(`${res.request().method()} ${res.url()} -> HTTP ${res.status()}`);
      }
    });

    // Sign in through the real one-click `#signin=` flow before starting recording
    const signInResp = page.waitForResponse(
      (res) => res.url().endsWith('/api/auth/sign-in') && res.request().method() === 'POST',
      { timeout: 15_000 },
    );
    await page.goto(localLink, { waitUntil: 'domcontentloaded' });
    const redeemed = await signInResp;
    if (redeemed.status() !== 200) {
      throw new Error(`sign-in link redemption failed with HTTP ${redeemed.status()}`);
    }

    // Wait for authenticated workspace, WebGL2 canvas, and hydrated Mizu thread
    await page.waitForSelector('textarea[aria-label="Message"]', { state: 'visible', timeout: 15_000 });
    await page.waitForFunction(() => {
      const canvases = document.querySelectorAll('canvas');
      return canvases.length === 1 && canvases[0].width > 0 && canvases[0].height > 0;
    }, undefined, { timeout: 15_000 });

    const webglCheck = await page.evaluate(() => {
      const c = document.createElement('canvas');
      const gl = c.getContext('webgl2');
      const renderer = gl ? gl.getParameter(gl.RENDERER) : null;
      gl?.getExtension('WEBGL_lose_context')?.loseContext();
      return { ok: Boolean(gl), renderer };
    });
    if (!webglCheck.ok) {
      throw new Error('WebGL2 context unavailable in headless Chromium; cannot render 3D Sui Droplet');
    }
    console.log(`demo: WebGL2 active (${webglCheck.renderer})`);

    // Pin Mizu in the sidebar so `Needs You`, `Working Now (Sora)`, `Pinned (Mizu)`,
    // and the `acme-api` project folder (Kumo) are all populated cleanly before recording starts!
    const mizuPinBtn = page.getByRole('button', { name: 'Pin Mizu' });
    if (await mizuPinBtn.count()) {
      await mizuPinBtn.first().click({ force: true });
      await sleep(300);
    }

    // Ensure Mizu is selected and Main Chat is open and settled
    const mizuRow = page.locator(`[data-agent-row="${seeded.mizu.id}"] button`).first();
    await mizuRow.click();
    await page.getByText('feat/session-rotation').first().waitFor({ state: 'visible', timeout: 10_000 });
    await sleep(900);

    recordingActive = true;
    const pointer = new SmoothPointer(page);
    await pointer.teleport(640, 340);

    // Start real CDP compositor screencast
    const cdp = await context.newCDPSession(page);
    const recorder = await startScreencastRecorder(cdp, framesRoot);
    const t0 = Date.now();
    const elapsedSec = () => (Date.now() - t0) / 1000;
    const elapsed = () => `${elapsedSec().toFixed(1)}s`;
    const marks = [];
    const mark = (name) => marks.push({ name, ts: elapsedSec() });

    // =========================================================================
    // SCENE 1 (0–7.5s): Warm aqua-glass workspace + Hero 3D Sui Droplet Studio
    // =========================================================================
    console.log(`demo [${elapsed()}]: Scene 1 — workspace landing & 3D Sui Droplet`);
    await sleep(600);
    mark('01-workspace-landing');
    await pointer.moveTo(540, 260, 340);

    // Open Mizu's 3D Droplet Studio to showcase the large real WebGL2 Sui Droplet
    const mizuStudioBtn = page.getByRole('button', { name: 'Customize Mizu in the 3D Droplet Studio' });
    await pointer.glideAndClick(mizuStudioBtn, { moveMs: 340, hoverMs: 100, afterMs: 380 });

    // Glide cursor smoothly around the big 3D hero droplet so viewers see WebGL2 eye tracking
    await pointer.moveTo(235, 255, 340);
    await pointer.moveTo(430, 315, 400);
    mark('02-droplet-studio-3d');
    await sleep(200);

    // Switch to the Look tab so viewers see all 5 droplet shapes & 4 3D materials
    const lookTab = page.getByRole('tab', { name: 'Look' });
    await pointer.glideAndClick(lookTab, { moveMs: 280, hoverMs: 90, afterMs: 850 });
    mark('03-droplet-studio-materials');

    // Close Droplet Studio smoothly
    const closeStudioBtn = page.getByRole('button', { name: 'Close droplet studio' });
    await pointer.glideAndClick(closeStudioBtn, { moveMs: 280, hoverMs: 80, afterMs: 280 });

    // =========================================================================
    // SCENE 2 (7.5–17.5s): Per-thread Model/Effort switcher, Queue/Steer & live streamed turn
    // =========================================================================
    console.log(`demo [${elapsed()}]: Scene 2 — model/effort switching, Queue/Steer & live turn`);

    // Open per-thread Model / Effort execution switcher in header
    const execTrigger = page.getByRole('button', { name: /^Thread execution:/ });
    await pointer.glideAndClick(execTrigger, { moveMs: 340, hoverMs: 100, afterMs: 300 });

    // Switch reasoning effort to `xhigh` and apply live
    const effortSelect = page.getByLabel('Reasoning effort');
    const effortPos = await pointer.centerOf(effortSelect);
    await pointer.moveTo(effortPos.x, effortPos.y, 240);
    await effortSelect.selectOption('xhigh');
    await sleep(200);
    mark('04-thread-execution-model');

    const applyExecBtn = page.getByRole('button', { name: 'Apply execution target' });
    await pointer.glideAndClick(applyExecBtn, { moveMs: 260, hoverMs: 80, afterMs: 340 });

    // Open the Queue / Steer / Restart mode menu and pick Steer
    const modeTrigger = page.getByRole('button', { name: /^Message mode:/ });
    await pointer.glideAndClick(modeTrigger, { moveMs: 300, hoverMs: 80, afterMs: 360 });
    const steerOption = page.locator('[role="menuitemradio"][data-mode="steer"]');
    await pointer.glideAndClick(steerOption, { moveMs: 240, hoverMs: 80, afterMs: 160 });

    // Compose and send a live follow-up -> real daemon turn streams Mizu's response live!
    const composer = page.locator('textarea[aria-label="Message"]');
    await pointer.glideAndClick(composer, { moveMs: 260, hoverMs: 60, afterMs: 80 });
    await page.keyboard.type('Verify zero secret leaks before PR #142.', { delay: 11 });
    await sleep(140);

    const sendBtn = page.getByRole('button', { name: 'Send message' });
    await pointer.glideAndClick(sendBtn, { moveMs: 240, hoverMs: 80, afterMs: 160 });

    // Wait for Mizu's live streamed reply to finish cleanly
    await page.getByText('Ready for your approval on').first().waitFor({ state: 'visible', timeout: 12_000 });
    await sleep(750);
    mark('05-live-chat-reply');

    // =========================================================================
    // SCENE 3 (17.5–26.5s): Needs You inbox, 60s PR Review Guide & live Approvals
    // =========================================================================
    console.log(`demo [${elapsed()}]: Scene 3 — Needs You inbox, 60s PR guide & live approvals`);

    // Click the Needs You pill in the sidebar (showing live badge!)
    const needsYouSidebarBtn = page.locator('aside button', { hasText: 'Needs You' }).first();
    await pointer.glideAndClick(needsYouSidebarBtn, { moveMs: 360, hoverMs: 110, afterMs: 450 });
    await pointer.moveTo(640, 220, 220);
    await sleep(250);
    mark('06-needs-you-inbox');

    // Expand PR #142's real Rust-generated 60s review guide
    const reviewGuideBtn = page.getByRole('button', { name: '60s review guide' }).first();
    await pointer.glideAndClick(reviewGuideBtn, { moveMs: 320, hoverMs: 100, afterMs: 1_150 });
    mark('07-needs-you-pr-guide');

    // Collapse the guide and smoothly ensure the top of the inbox is framed cleanly
    await pointer.glideAndClick(reviewGuideBtn, { moveMs: 240, hoverMs: 80, afterMs: 220 });
    await page.evaluate(() => {
      const scroller = document.querySelector('main > div');
      if (scroller) scroller.scrollTop = 0;
    });

    // Click Approve on the Playbook Gate card -> real daemon resolution & badge update!
    const approveGateBtn = page.locator('[data-attention-id]').getByRole('button', { name: 'Approve' }).first();
    await pointer.glideAndClick(approveGateBtn, { moveMs: 320, hoverMs: 120, afterMs: 600 });

    // Click Approve PR #142 -> real daemon review decision + confirmation banner!
    const approvePrBtn = page.getByRole('button', { name: 'Approve PR #142' });
    await pointer.glideAndClick(approvePrBtn, { moveMs: 320, hoverMs: 110, afterMs: 850 });
    mark('08-needs-you-approved');

    // =========================================================================
    // SCENE 4 (26.5–36s): 25 MCP Applications + Quota Guard + Calm Workspace Return
    // =========================================================================
    console.log(`demo [${elapsed()}]: Scene 4 — Applications (25 MCP), Quota Guard & calm return`);

    const clearRailFocus = () => page.evaluate(() => {
      if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    });

    // Open Applications from the Left Rail and blur rail button so hover/focus tooltip clears cleanly
    const appsNavBtn = page.getByRole('button', { name: 'Applications' });
    await pointer.glideAndClick(appsNavBtn, { moveMs: 300, hoverMs: 70, afterMs: 140 });
    await clearRailFocus();
    await pointer.moveTo(760, 185, 260);
    await sleep(420);

    // Switch to the App directory (25) tab
    const directoryTab = page.getByRole('tab', { name: /App directory/ });
    await pointer.glideAndClick(directoryTab, { moveMs: 240, hoverMs: 70, afterMs: 850 });
    mark('09-apps-directory');

    // Open Quota & usage from the Left Rail and move pointer cleanly onto stage
    const quotaNavBtn = page.getByRole('button', { name: 'Quota & usage' });
    await pointer.glideAndClick(quotaNavBtn, { moveMs: 300, hoverMs: 70, afterMs: 140 });
    await clearRailFocus();
    await pointer.moveTo(640, 260, 280);
    await sleep(1_150);
    mark('10-quota-guard');

    // Return smoothly to Chats -> calm workspace with happy Mizu 3D Droplet
    const chatsNavBtn = page.getByRole('button', { name: 'Chats' });
    await pointer.glideAndClick(chatsNavBtn, { moveMs: 300, hoverMs: 70, afterMs: 180 });
    await clearRailFocus();
    await pointer.moveTo(640, 340, 340);
    // Gentle follow-through movement ensures Chromium flushes fresh post-transition compositor frames
    // with the rail tooltip fully dismissed before stopping screencast.
    await sleep(320);
    await pointer.moveTo(652, 336, 220);
    await sleep(450);
    mark('11-calm-workspace-return');

    console.log(`demo [${elapsed()}]: stopping screencast (${recorder.count()} raw frames)`);
    const { frames, endTimestamp } = await recorder.stop();
    recordingActive = false;

    if (pageErrors.length > 0) {
      throw new Error(`browser page errors during recording:\n${pageErrors.join('\n')}`);
    }
    if (badResponses.length > 0) {
      throw new Error(`HTTP >=400 responses during recording:\n${badResponses.join('\n')}`);
    }

    const concatListPath = path.join(scratchRoot, 'frames.ffconcat');
    await buildConcatList(frames, endTimestamp, concatListPath);

    console.log(`demo: encoding MP4 (${VIEWPORT_WIDTH}x${VIEWPORT_HEIGHT} @ ${MP4_FPS}fps) -> ${displayPath(options.mp4Out)}`);
    const mp4Info = await encodeMp4(concatListPath, options.mp4Out);
    console.log(`demo: MP4 ready — ${mp4Info.width}x${mp4Info.height}, ${mp4Info.durationSec.toFixed(2)}s, ${(mp4Info.bytes / 1024 / 1024).toFixed(2)} MiB`);

    let webpInfo = null;
    if (!options.skipWebp) {
      console.log(`demo: encoding animated WebP -> ${displayPath(options.webpOut)}`);
      webpInfo = await encodeAnimatedWebp(options.mp4Out, options.webpOut);
      console.log(`demo: WebP ready — ${webpInfo.width}x${webpInfo.height} @ ${webpInfo.fps}fps (q=${webpInfo.quality}), ${(webpInfo.bytes / 1024 / 1024).toFixed(2)} MiB`);
    }

    if (options.framesDir) {
      const extracted = await extractInspectionFrames(options.mp4Out, mp4Info.durationSec, options.framesDir, marks);
      console.log(`demo: extracted ${extracted.length} inspection frames into ${displayPath(options.framesDir)}`);
      for (const item of extracted) {
        console.log(`  - ${item.name}.png @ ${item.ts}s`);
      }
    }
  } catch (error) {
    const message = error instanceof Error ? (error.stack || error.message) : String(error);
    throw new Error(redactSecrets(message, secrets));
  } finally {
    process.removeListener('SIGINT', onSigInt);
    process.removeListener('SIGTERM', onSigTerm);
    await cleanupResources();
  }
}

run().catch((error) => {
  console.error(redactSecrets(error instanceof Error ? error.message : String(error), []));
  process.exitCode = 1;
});

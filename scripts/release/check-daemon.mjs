#!/usr/bin/env node
// Start an installed OpenSUI daemon on loopback with throwaway state and verify /health.
import { once } from 'node:events';
import fs from 'node:fs';
import net from 'node:net';
import path from 'node:path';
import { spawn } from 'node:child_process';

function usage() {
  console.error('usage: node scripts/release/check-daemon.mjs --binary FILE --data-dir DIR --home DIR');
}

function parseArgs(argv) {
  const options = {};
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (index + 1 >= argv.length) throw new Error(`${arg} requires a value`);
    index += 1;
    if (arg === '--binary') options.binary = argv[index];
    else if (arg === '--data-dir') options.dataDir = argv[index];
    else if (arg === '--home') options.home = argv[index];
    else throw new Error(`unknown option '${arg}'`);
  }
  if (!options.binary || !options.dataDir || !options.home) {
    usage();
    throw new Error('--binary, --data-dir and --home are required');
  }
  return options;
}

function sleep(milliseconds) {
  return new Promise((resolve) => setTimeout(resolve, milliseconds));
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close((error) => (error ? reject(error) : resolve(port)));
    });
  });
}

function childEnvironment(home, dataDir) {
  const environment = {
    HOME: home,
    LANG: 'C.UTF-8',
    OPENSUI_DATA_DIR: dataDir,
    PATH: process.env.PATH ?? '',
  };
  if (process.platform === 'win32') {
    environment.USERPROFILE = home;
    for (const name of ['COMSPEC', 'SystemRoot', 'TEMP', 'TMP']) {
      if (process.env[name]) environment[name] = process.env[name];
    }
  }
  return environment;
}

function appendCaptured(current, chunk) {
  return `${current}${chunk}`.slice(-12_000);
}

async function stopChild(child, exitPromise) {
  if (child.exitCode !== null || child.signalCode !== null) return;
  child.kill('SIGTERM');
  const graceful = await Promise.race([
    exitPromise.then(() => true),
    sleep(5_000).then(() => false),
  ]);
  if (!graceful && child.exitCode === null && child.signalCode === null) {
    child.kill('SIGKILL');
    await Promise.race([exitPromise, sleep(2_000)]);
  }
}

async function fetchHealth(port, childState) {
  const deadline = Date.now() + 15_000;
  let lastError = 'no response yet';
  while (Date.now() < deadline) {
    if (childState.spawnError) {
      throw childState.spawnError;
    }
    if (childState.exit) {
      throw new Error(`daemon exited before becoming healthy (code ${childState.exit.code}, signal ${childState.exit.signal ?? 'none'})`);
    }
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), 1_000);
    try {
      const response = await fetch(`http://127.0.0.1:${port}/health`, {
        signal: controller.signal,
      });
      if (response.ok) {
        const text = await response.text();
        let health;
        try {
          health = JSON.parse(text);
        } catch {
          throw new Error(`/health did not return JSON: ${text.slice(0, 200)}`);
        }
        if (health.service !== 'opensui-server') {
          throw new Error(`/health returned service ${JSON.stringify(health.service)}, expected "opensui-server"`);
        }
        return health;
      }
      lastError = `/health returned HTTP ${response.status}`;
    } catch (error) {
      if (error instanceof Error && error.message.startsWith('/health')) throw error;
      lastError = error instanceof Error ? error.message : String(error);
    } finally {
      clearTimeout(timeout);
    }
    await sleep(100);
  }
  throw new Error(`daemon did not become healthy within 15 seconds (${lastError})`);
}

function annotateWithDaemonOutput(error, childState) {
  const details = [];
  const stderr = childState.stderr.trim().slice(-2_000);
  const stdout = childState.stdout.trim().slice(-1_000);
  if (stderr) details.push(`daemon stderr tail:\n${stderr}`);
  if (stdout) details.push(`daemon stdout tail:\n${stdout}`);
  if (details.length === 0) return error;
  const suffix = details.join('\n');
  if (error instanceof Error) {
    error.message = `${error.message}\n${suffix}`;
    return error;
  }
  return new Error(`${String(error)}\n${suffix}`);
}

async function tryDaemon(binary, dataDir, home) {
  const port = await freePort();
  const args = ['--data-dir', dataDir, 'serve', '--bind', `127.0.0.1:${port}`];
  const child = spawn(binary, args, {
    cwd: home,
    env: childEnvironment(home, dataDir),
    stdio: ['ignore', 'pipe', 'pipe'],
    windowsHide: true,
  });
  const childState = { exit: null, spawnError: null, stdout: '', stderr: '' };
  child.stdout.on('data', (chunk) => {
    childState.stdout = appendCaptured(childState.stdout, chunk);
  });
  child.stderr.on('data', (chunk) => {
    childState.stderr = appendCaptured(childState.stderr, chunk);
  });
  child.once('error', (error) => {
    childState.spawnError = error;
  });
  const exitPromise = once(child, 'exit').then(([code, signal]) => {
    childState.exit = { code, signal };
    return childState.exit;
  });

  try {
    if (childState.spawnError) throw childState.spawnError;
    const health = await fetchHealth(port, childState);
    await sleep(150);
    if (childState.exit) {
      throw new Error(`daemon exited immediately after becoming healthy (code ${childState.exit.code})`);
    }
    return { health, port };
  } catch (error) {
    throw annotateWithDaemonOutput(error, childState);
  } finally {
    await stopChild(child, exitPromise);
  }
}

const options = parseArgs(process.argv.slice(2));
const binary = path.resolve(options.binary);
const dataDir = path.resolve(options.dataDir);
const home = path.resolve(options.home);
if (!fs.statSync(binary, { throwIfNoEntry: false })?.isFile()) throw new Error(`binary does not exist: ${binary}`);
fs.mkdirSync(dataDir, { recursive: true, mode: 0o700 });
fs.mkdirSync(home, { recursive: true, mode: 0o700 });

let lastError = null;
for (let attempt = 1; attempt <= 5; attempt += 1) {
  try {
    const result = await tryDaemon(binary, dataDir, home);
    console.log(`daemon health check passed on loopback port ${result.port}: ${JSON.stringify(result.health)}`);
    process.exit(0);
  } catch (error) {
    lastError = error;
    const message = error instanceof Error ? error.message : String(error);
    if (!/address already in use|os error 98|10048/i.test(message)) break;
    console.error(`loopback port was claimed before bind; retrying (${attempt}/5)`);
  }
}

console.error(`check-daemon: error: ${lastError instanceof Error ? lastError.message : String(lastError)}`);
process.exit(1);

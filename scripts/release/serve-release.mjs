#!/usr/bin/env node
// Serve a prepared release directory on an OS-assigned loopback port for installer tests.
import fs from 'node:fs/promises';
import http from 'node:http';
import path from 'node:path';

function usage() {
  console.error('usage: node scripts/release/serve-release.mjs --root DIR --port-file FILE');
}

function parseArgs(argv) {
  const options = {};
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (index + 1 >= argv.length) throw new Error(`${arg} requires a value`);
    index += 1;
    if (arg === '--root') options.root = argv[index];
    else if (arg === '--port-file') options.portFile = argv[index];
    else throw new Error(`unknown option '${arg}'`);
  }
  if (!options.root || !options.portFile) {
    usage();
    throw new Error('--root and --port-file are required');
  }
  return options;
}

function sendText(response, status, message) {
  response.writeHead(status, { 'content-type': 'text/plain; charset=utf-8' });
  response.end(message);
}

async function serveFile(root, request, response) {
  if (request.method !== 'GET' && request.method !== 'HEAD') {
    sendText(response, 405, 'method not allowed\n');
    return;
  }

  let decodedPath;
  try {
    decodedPath = decodeURIComponent(new URL(request.url, 'http://127.0.0.1').pathname);
  } catch {
    sendText(response, 400, 'bad request path\n');
    return;
  }
  if (decodedPath.includes('\0')) {
    sendText(response, 400, 'bad request path\n');
    return;
  }

  const relativePath = path.normalize(decodedPath.replace(/^\/+/, ''));
  if (
    relativePath.length === 0 ||
    relativePath === '..' ||
    relativePath.startsWith(`..${path.sep}`) ||
    path.isAbsolute(relativePath)
  ) {
    sendText(response, 403, 'forbidden\n');
    return;
  }

  const filePath = path.resolve(root, relativePath);
  if (filePath !== root && !filePath.startsWith(`${root}${path.sep}`)) {
    sendText(response, 403, 'forbidden\n');
    return;
  }

  let stat;
  try {
    stat = await fs.stat(filePath);
  } catch {
    sendText(response, 404, 'not found\n');
    return;
  }
  if (!stat.isFile()) {
    sendText(response, 404, 'not found\n');
    return;
  }

  response.writeHead(200, {
    'cache-control': 'no-store',
    'content-length': stat.size,
    'content-type': 'application/octet-stream',
  });
  if (request.method === 'HEAD') {
    response.end();
    return;
  }
  const stream = (await import('node:fs')).createReadStream(filePath);
  stream.on('error', () => response.destroy());
  stream.pipe(response);
}

const options = parseArgs(process.argv.slice(2));
const root = path.resolve(options.root);
const rootStat = await fs.stat(root).catch(() => null);
if (!rootStat?.isDirectory()) throw new Error(`release root does not exist: ${root}`);

const server = http.createServer((request, response) => {
  serveFile(root, request, response).catch((error) => {
    console.error(error instanceof Error ? error.message : String(error));
    if (!response.headersSent) sendText(response, 500, 'internal server error\n');
    else response.destroy();
  });
});

await new Promise((resolve, reject) => {
  server.once('error', reject);
  server.listen(0, '127.0.0.1', resolve);
});
const { port } = server.address();
await fs.writeFile(options.portFile, `${port}\n`, 'utf8');
console.log(`release-server-port=${port}`);

for (const signal of ['SIGINT', 'SIGTERM']) {
  process.on(signal, () => {
    server.close(() => process.exit(0));
  });
}

/* OpenSUI offline app shell. API payloads and credentials are deliberately never cached. */
const VERSION = 'opensui-shell-v1';
const STATIC_CACHE = `${VERSION}-static`;
const NAVIGATION_CACHE = `${VERSION}-navigation`;
const STATIC_ASSETS = ['/', '/index.html', '/manifest.webmanifest'];

function assetUrls(html) {
  const urls = new Set();
  for (const match of html.matchAll(/(?:src|href)=["']([^"']+)["']/g)) {
    try {
      const url = new URL(match[1], self.location.origin);
      if (url.origin === self.location.origin && /\.(?:js|css)(?:\?|$)/.test(url.pathname)) urls.add(url.pathname);
    } catch {
      // Ignore malformed asset references; runtime stale-while-revalidate is the fallback.
    }
  }
  return Array.from(urls);
}

function fontUrls(css) {
  const urls = new Set();
  for (const match of css.matchAll(/url\((?:["']?)([^"')]+)(?:["']?)\)/g)) {
    try {
      const url = new URL(match[1], self.location.origin);
      if (url.origin === self.location.origin && /\.(?:woff2?|ttf|otf)(?:\?|$)/.test(url.pathname)) urls.add(url.pathname);
    } catch {
      // Ignore malformed font references.
    }
  }
  return Array.from(urls);
}

async function precacheOne(cache, path) {
  try {
    const response = await fetch(path, { cache: 'no-cache' });
    if (response.ok && !uncacheable(response)) {
      await cache.put(path, response.clone());
      return response;
    }
    await cache.delete(path);
  } catch {
    // Offline install/update is not fatal; runtime stale-while-revalidate will retry later.
  }
  return null;
}

async function precacheShell() {
  const cache = await caches.open(STATIC_CACHE);
  await Promise.all(STATIC_ASSETS.map((path) => precacheOne(cache, path)));
  const index = await cache.match('/index.html');
  if (!index) return;
  const html = await index.text();
  const assets = assetUrls(html);
  if (assets.length) await Promise.all(assets.map((path) => precacheOne(cache, path)));
  const fonts = new Set();
  for (const asset of assets.filter((path) => path.endsWith('.css'))) {
    try {
      const response = await cache.match(asset) || await fetch(asset);
      if (response?.ok && !uncacheable(response)) fontUrls(await response.text()).forEach((path) => fonts.add(path));
    } catch {
      // Fonts are also cached by stale-while-revalidate once the controlled shell has run.
    }
  }
  if (fonts.size) await Promise.all(Array.from(fonts).map((path) => precacheOne(cache, path)));
}

self.addEventListener('install', (event) => {
  event.waitUntil(precacheShell().then(() => self.skipWaiting()));
});

self.addEventListener('activate', (event) => {
  event.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((key) => !key.startsWith(VERSION)).map((key) => caches.delete(key))))
      .then(() => self.clients.claim()),
  );
});

self.addEventListener('message', (event) => {
  if (event.data?.type === 'SKIP_WAITING') self.skipWaiting();
});

function sensitive(request) {
  const path = new URL(request.url).pathname;
  return path === '/api' || path.startsWith('/api/')
    || path === '/ws' || path.startsWith('/ws/')
    || path === '/feeds' || path.startsWith('/feeds/')
    || path === '/routines' || path.startsWith('/routines/')
    || path === '/mcp' || path.startsWith('/mcp/')
    || path === '/health'
    || request.headers.has('authorization');
}

// Browsers filter `Set-Cookie` out of JS-visible Fetch responses inside service workers, so
// auth-cookie protection relies on (1) path-level exclusion of all API/auth/feed routes in
// `sensitive()`, (2) skipping requests with Authorization headers, and (3) `Cache-Control:
// no-store, private` sent by the daemon on every auth/session endpoint.
function uncacheable(response) {
  const cacheControl = response.headers.get('cache-control') || '';
  return /(?:private|no-store)/i.test(cacheControl) || response.headers.has('set-cookie');
}

async function navigation(request) {
  try {
    const fresh = await fetch(request);
    const cache = await caches.open(NAVIGATION_CACHE);
    if (fresh.ok && !uncacheable(fresh) && (fresh.headers.get('content-type') || '').includes('text/html')) {
      await cache.put('/index.html', fresh.clone());
    } else if (!fresh.ok || uncacheable(fresh)) {
      await cache.delete('/index.html');
    }
    return fresh;
  } catch {
    return (await caches.match('/index.html')) || (await caches.match('/')) || Response.error();
  }
}

async function staticAsset(request) {
  const cached = await caches.match(request);
  const fresh = fetch(request)
    .then(async (response) => {
      const cache = await caches.open(STATIC_CACHE);
      if (response.ok && !uncacheable(response) && new URL(request.url).origin === self.location.origin) {
        await cache.put(request, response.clone());
      } else if (response.ok && uncacheable(response)) {
        await cache.delete(request);
      }
      return response;
    })
    .catch(() => null);
  return cached || (await fresh) || Response.error();
}

self.addEventListener('fetch', (event) => {
  const request = event.request;
  if (request.method !== 'GET' || sensitive(request)) return;
  if (request.mode === 'navigate') {
    event.respondWith(navigation(request));
    return;
  }
  const url = new URL(request.url);
  // theme-boot.js is unversioned and runs before first paint: always prefer the network copy so a
  // deploy that changes only this file is not masked by an older cached one.
  if (url.origin === self.location.origin && url.pathname === '/theme-boot.js') {
    event.respondWith(fetch(request).catch(async () => (await caches.match(request)) || Response.error()));
    return;
  }
  if (url.origin === self.location.origin && /\.(?:js|css|woff2?|png|svg|webp|ico|webmanifest)$/.test(url.pathname)) {
    event.respondWith(staticAsset(request));
  }
});

#!/usr/bin/env node
import { execFile } from 'node:child_process';
import fsp from 'node:fs/promises';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { createRequire } from 'node:module';
import { promisify } from 'node:util';

const execFileAsync = promisify(execFile);
const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(SCRIPT_DIR, '..', '..');
const OUT_DIR = path.join(ROOT, 'docs', 'assets', 'readme');
const PREVIEW_BASE_HREF = pathToFileURL(`${ROOT}${path.sep}`).href;
const BACKDROP_PATH = path.join(SCRIPT_DIR, 'assets', 'backdrop-mist-collage.webp');
const WEB_UI_PACKAGE = path.join(ROOT, 'apps', 'web-ui', 'package.json');
const requireFromWebUi = createRequire(WEB_UI_PACKAGE);
const PNG_SIGNATURE = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
const SOCIAL_PREVIEW_WIDTH = 1280;
const SOCIAL_PREVIEW_HEIGHT = 640;

function loadChromium() {
  return requireFromWebUi('playwright-core').chromium;
}

const FONT_FILES = {
  plus: path.join(ROOT, 'apps', 'web-ui', 'node_modules', '@fontsource-variable', 'plus-jakarta-sans', 'files', 'plus-jakarta-sans-latin-wght-normal.woff2'),
  mono: path.join(ROOT, 'apps', 'web-ui', 'node_modules', '@fontsource-variable', 'jetbrains-mono', 'files', 'jetbrains-mono-latin-wght-normal.woff2'),
};
const FORBIDDEN_TEMPLATE_GLYPH = /[\u{1F000}-\u{1FAFF}\u{2600}-\u{27BF}\u{25A0}-\u{25FF}\u{2318}\u{2022}]/u;
const MAX_README_ASSET_BYTES = 2.5 * 1024 * 1024;
const LIVE_DEMO_WEBP_FILE = 'live-demo.webp';
const MAX_LIVE_DEMO_WEBP_BYTES = 5 * 1024 * 1024;
const MIN_LIVE_DEMO_WIDTH = 960;
const MIN_LIVE_DEMO_HEIGHT = 540;
const MIN_LIVE_DEMO_FRAMES = 20;

const MODES = {
  light: {
    ink: '#0f172a',
    body: '#475569',
    muted: '#64748b',
    dot: '#b9c7d8',
    dotOpacity: 0.62,
    headingDot: '#bccad9',
    accent: '#0ea5e9',
    headingAccent: '#0284c7',
    eyebrow: '#64748b',
    pill: '#ffffff',
    pillInk: '#0f172a',
    pillBorder: 'rgba(15,23,42,0.13)',
  },
  dark: {
    ink: '#f8fafc',
    body: '#94a3b8',
    muted: '#a8b6c8',
    dot: '#384c66',
    dotOpacity: 0.58,
    headingDot: '#354963',
    accent: '#38bdf8',
    headingAccent: '#38bdf8',
    eyebrow: '#8fa2b8',
    pill: '#161b22',
    pillInk: '#e6edf3',
    pillBorder: 'rgba(230,237,243,0.16)',
  },
};

const HEADINGS = [
  ['workspace', 'On your machine,', 'under your control'],
  ['capabilities', 'Hand it', 'the hard engineering'],
  ['access', 'Open from Mac or phone', 'in one tap'],
  ['apps', 'Connected to your stack,', 'vault-isolated'],
  ['rules', 'Your machine. Your models.', 'Your rules.'],
  ['verified', 'Engineered & verified,', 'not promised'],
  ['hood', 'Under', 'the hood'],
  ['next', 'On', 'the roadmap'],
  ['answers', 'Straight', 'answers'],
  ['get', 'Get', 'OpenSUI'],
  ['build', 'Build', 'with us'],
];

const BUTTONS = [
  ['install', 'One-Line Install', 'terminal', 267],
  ['quickstart', 'Quick Start', 'droplet', 237],
  ['docs', 'Read the Docs', 'book', 252],
];

function escapeHtml(value) {
  return String(value)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

function usage() {
  console.log(`Usage: node scripts/readme/render-readme-assets.mjs [options]

Render OpenSUI's editorial README assets with Playwright Chromium and ffmpeg.

Options:
  --only NAME          Render one logical asset (for example hero, button-install,
                       heading-rules, showcase-needs-you, use-cases); mode suffixes
                       are accepted too
  --render             Force rendering assets even when combined with --validate or
                       --preview-readme
  --preview-readme     Render GitHub-style light/dark README previews to /tmp
  --validate           Validate README asset references, local links, and HTML tags
                       without mutating committed assets unless --render/--only is set
  --list               List logical renderer targets
  --help               Show this help
`);
}

function parseArgs(argv) {
  const options = { only: null, render: false, previewReadme: false, validate: false, list: false, help: false };
  for (const arg of argv) {
    if (arg === '--render') options.render = true;
    else if (arg === '--preview-readme') options.previewReadme = true;
    else if (arg === '--validate') options.validate = true;
    else if (arg === '--list') options.list = true;
    else if (arg === '--help' || arg === '-h') options.help = true;
    else if (arg.startsWith('--only=')) options.only = arg.slice('--only='.length);
    else if (arg === '--only') throw new Error('--only requires --only=NAME');
    else throw new Error(`unknown argument: ${arg}`);
  }
  return options;
}

async function pathExists(filePath) {
  try {
    await fsp.access(filePath);
    return true;
  } catch {
    return false;
  }
}

async function discoverChromium() {
  if (process.env.PLAYWRIGHT_CHROMIUM_PATH && await pathExists(process.env.PLAYWRIGHT_CHROMIUM_PATH)) {
    return process.env.PLAYWRIGHT_CHROMIUM_PATH;
  }
  const base = path.join(os.homedir(), '.cache', 'ms-playwright');
  const preferred = path.join(base, 'chromium-1248', 'chrome-linux64', 'chrome');
  if (await pathExists(preferred)) return preferred;
  let entries = [];
  try {
    entries = await fsp.readdir(base, { withFileTypes: true });
  } catch {
    throw new Error(`Chromium not found under ${base}; install Playwright Chromium or set PLAYWRIGHT_CHROMIUM_PATH`);
  }
  const candidates = entries
    .filter((entry) => entry.isDirectory() && /^chromium-\d+/.test(entry.name))
    .map((entry) => entry.name)
    .sort()
    .reverse();
  for (const name of candidates) {
    for (const suffix of ['chrome-linux64/chrome', 'chrome-linux/chrome']) {
      const candidate = path.join(base, name, suffix);
      if (await pathExists(candidate)) return candidate;
    }
  }
  throw new Error(`Chromium not found under ${base}; install Playwright Chromium or set PLAYWRIGHT_CHROMIUM_PATH`);
}

async function binaryPath(envName, preferred, fallback) {
  if (process.env[envName] && await pathExists(process.env[envName])) return process.env[envName];
  if (await pathExists(preferred)) return preferred;
  return fallback;
}

async function readBase64(filePath) {
  return (await fsp.readFile(filePath)).toString('base64');
}

function stripIconBackground(svg) {
  return svg.replace(/\s*<rect width="128" height="128" rx="30" fill="#f7f8fa"\/>/, '');
}

function dropletSvg(iconSource, uid, className = '') {
  return iconSource
    .replace('<svg ', `<svg class="${className}" aria-hidden="true" `)
    .replaceAll('id="body"', `id="body-${uid}"`)
    .replaceAll('id="pool"', `id="pool-${uid}"`)
    .replaceAll('url(#body)', `url(#body-${uid})`)
    .replaceAll('url(#pool)', `url(#pool-${uid})`);
}

function dotMatrixSvg({ id, width, height, color, opacity = 0.62, spacing = 20, radius = 1.7, top = 0 }) {
  return `<svg class="dot-matrix" viewBox="0 0 ${width} ${height}" width="${width}" height="${height}" aria-hidden="true">
    <defs>
      <pattern id="dots-${id}" width="${spacing}" height="${spacing}" patternUnits="userSpaceOnUse">
        <circle cx="2" cy="2" r="${radius}" fill="${color}" fill-opacity="${opacity}" />
      </pattern>
      <radialGradient id="fade-${id}" cx="50%" cy="38%" r="74%">
        <stop offset="0%" stop-color="white" stop-opacity="0.18" />
        <stop offset="30%" stop-color="white" stop-opacity="0.34" />
        <stop offset="48%" stop-color="white" stop-opacity="0.68" />
        <stop offset="64%" stop-color="white" stop-opacity="1" />
        <stop offset="100%" stop-color="white" stop-opacity="1" />
      </radialGradient>
      <mask id="mask-${id}">
        <rect width="${width}" height="${height}" fill="url(#fade-${id})" />
      </mask>
    </defs>
    <rect x="0" y="${top}" width="${width}" height="${height - top}" fill="url(#dots-${id})" mask="url(#mask-${id})" />
  </svg>`;
}

function headingDotsSvg({ width, height, color, spacing = 15, radius = 1.35 }) {
  const circles = [];
  const centerX = width / 2;
  for (let y = 8; y <= height - 6; y += spacing) {
    for (let x = 8; x <= width - 6; x += spacing) {
      const edgeFade = Math.min(1, x / 135, (width - x) / 135);
      const centerFade = 0.38 + 0.62 * Math.min(1, Math.abs(x - centerX) / 430);
      const opacity = edgeFade * centerFade;
      if (opacity > 0.025) {
        circles.push(`<circle cx="${x}" cy="${y}" r="${radius}" fill="${color}" fill-opacity="${opacity.toFixed(3)}" />`);
      }
    }
  }
  return `<svg class="dot-matrix heading-dots" viewBox="0 0 ${width} ${height}" width="${width}" height="${height}" aria-hidden="true" shape-rendering="geometricPrecision">${circles.join('')}</svg>`;
}

function iconGlyph(kind, color = 'currentColor') {
  if (kind === 'terminal') {
    return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><rect x="2.5" y="4" width="19" height="16" rx="4" stroke="${color}" stroke-width="1.9"/><path d="m6.8 9.2 3 2.8-3 2.8" stroke="${color}" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/><path d="M11.7 15h5" stroke="${color}" stroke-width="1.9" stroke-linecap="round"/></svg>`;
  }
  if (kind === 'droplet') {
    return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M12 3.2c-.8 0-1.5 1.1-2.5 2.8-2 3.4-4 5.9-4 9 0 3.4 2.8 5 6.5 5s6.5-1.6 6.5-5c0-3.1-2-5.6-4-9-1-1.7-1.7-2.8-2.5-2.8Z" fill="${color}" opacity=".92"/><path d="M8.6 13.1c.5 2 1.7 3 3.4 3" stroke="white" stroke-width="1.7" stroke-linecap="round" opacity=".72"/></svg>`;
  }
  return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M5.2 4.8c0-.9.7-1.6 1.6-1.6H19v15.4H7a2 2 0 0 0-1.8 1.1V4.8Z" stroke="${color}" stroke-width="1.8" stroke-linejoin="round"/><path d="M5.2 19.7c0-1 .8-1.8 1.8-1.8h12" stroke="${color}" stroke-width="1.8" stroke-linecap="round"/><path d="M9 7.3h6" stroke="${color}" stroke-width="1.8" stroke-linecap="round"/></svg>`;
}

function deviceIconSvg(kind, color = 'currentColor') {
  if (kind === 'laptop') {
    return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><rect x="4.2" y="4.7" width="15.6" height="10.8" rx="2.1" stroke="${color}" stroke-width="1.85"/><path d="M2.9 18.8h18.2" stroke="${color}" stroke-width="1.85" stroke-linecap="round"/><path d="M9.4 18.8h5.2" stroke="${color}" stroke-width="1.2" stroke-linecap="round" opacity=".45"/></svg>`;
  }
  return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><rect x="7.1" y="2.8" width="9.8" height="18.4" rx="2.35" stroke="${color}" stroke-width="1.85"/><path d="M10.9 18.2h2.2" stroke="${color}" stroke-width="1.85" stroke-linecap="round"/></svg>`;
}

function redactedDots() {
  return '<span class="redaction" aria-hidden="true"><i></i><i></i><i></i><i></i></span>';
}

function vaultIconSvg(color = 'currentColor') {
  return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M12 2.9 19.1 10 12 21.1 4.9 10Z" stroke="${color}" stroke-width="1.8" stroke-linejoin="round"/><path d="M12 8.1v4.1" stroke="${color}" stroke-width="1.8" stroke-linecap="round"/><circle cx="12" cy="14.9" r="1.15" fill="${color}"/></svg>`;
}

function appIconSvg(kind) {
  if (kind === 'github') {
    return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><circle cx="6.4" cy="5.7" r="2.15" stroke="currentColor" stroke-width="1.75"/><circle cx="6.4" cy="18.3" r="2.15" stroke="currentColor" stroke-width="1.75"/><circle cx="17.6" cy="8.1" r="2.15" stroke="currentColor" stroke-width="1.75"/><path d="M6.4 7.9v8.2" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/><path d="M17.6 10.3c0 3.1-2.6 4.7-6.1 4.7H8.7" stroke="currentColor" stroke-width="1.75" stroke-linecap="round"/></svg>`;
  }
  if (kind === 'linear') {
    return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><rect x="6.1" y="6.1" width="11.8" height="11.8" rx="2.5" transform="rotate(45 12 12)" stroke="currentColor" stroke-width="1.75"/><path d="M8.9 10.6h6.2" stroke="currentColor" stroke-width="1.65" stroke-linecap="round"/><path d="M10.1 13.5h3.8" stroke="currentColor" stroke-width="1.65" stroke-linecap="round"/></svg>`;
  }
  if (kind === 'notion') {
    return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M7 3.9h6.8l3.2 3.2v13H7Z" stroke="currentColor" stroke-width="1.75" stroke-linejoin="round"/><path d="M13.5 4.2v3.3h3.2" stroke="currentColor" stroke-width="1.6" stroke-linejoin="round"/><path d="M9.4 12h5.2M9.4 15.2h5.2" stroke="currentColor" stroke-width="1.55" stroke-linecap="round"/></svg>`;
  }
  return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><rect x="3.4" y="4.4" width="17.2" height="15.2" rx="3" stroke="currentColor" stroke-width="1.75"/><path d="M3.9 8.2h16.2" stroke="currentColor" stroke-width="1.45"/><circle cx="6.3" cy="6.3" r=".8" fill="currentColor"/><circle cx="8.8" cy="6.3" r=".8" fill="currentColor"/><path d="m10.5 11.2 4.6 2.7-4.6 2.7Z" fill="currentColor"/></svg>`;
}

function fontCss(fonts) {
  return `@font-face {
    font-family: 'Plus Jakarta Sans';
    font-style: normal;
    font-weight: 200 800;
    font-display: block;
    src: url(data:font/woff2;base64,${fonts.plus}) format('woff2-variations');
  }
  @font-face {
    font-family: 'JetBrains Mono';
    font-style: normal;
    font-weight: 100 800;
    font-display: block;
    src: url(data:font/woff2;base64,${fonts.mono}) format('woff2-variations');
  }`;
}

function baseCss(fonts) {
  return `${fontCss(fonts)}
  * { box-sizing: border-box; }
  html, body { margin: 0; padding: 0; width: 100%; height: 100%; overflow: hidden; }
  body {
    font-family: 'Plus Jakarta Sans', 'IPAPGothic', 'WenQuanYi Zen Hei', sans-serif;
    font-synthesis: none;
    text-rendering: geometricPrecision;
    -webkit-font-smoothing: antialiased;
    background: transparent;
  }
  .mono { font-family: 'JetBrains Mono', monospace; }
  .dot-matrix { position: absolute; pointer-events: none; }
  svg { display: block; }
  `;
}

function documentHtml({ width, height, css, body }) {
  return `<!doctype html><html><head><meta charset="utf-8" /><style>${css}</style></head><body style="width:${width}px;height:${height}px">${body}</body></html>`;
}

function heroTemplate(mode, iconSource, fonts) {
  const c = MODES[mode];
  const width = 1600;
  const height = 580;
  const grid = dotMatrixSvg({ id: `hero-${mode}`, width: 1472, height: 418, color: c.dot, opacity: c.dotOpacity, spacing: 20, radius: 1.7 });
  const icon = dropletSvg(iconSource, `hero-${mode}`, 'hero-droplet');
  const body = `<main class="hero ${mode}">
    <div class="hero-grid">${grid}</div>
    <section class="hero-content">
      <div class="lockup">
        ${icon}
        <span class="wordmark">OpenSUI</span>
        <span class="water-mark">水</span>
      </div>
      <div class="eyebrow mono"><span class="dot"></span><span>PERSISTENT AUTONOMOUS SOFTWARE TEAMS</span><span class="dot"></span></div>
      <h1>Meet OpenSU<span class="accent-i">I<i></i></span></h1>
      <p>Open-source Rust control plane for persistent<br />AI coding teammates</p>
    </section>
  </main>`;
  const css = `${baseCss(fonts)}
    .hero { position: relative; width: ${width}px; height: ${height}px; overflow: hidden; color: ${c.ink}; }
    .hero-grid { position: absolute; left: 64px; right: 64px; top: 150px; height: 418px; }
    .hero-content { position: relative; z-index: 2; height: 100%; display: flex; flex-direction: column; align-items: center; }
    .lockup { margin-top: 22px; height: 62px; display: flex; align-items: center; justify-content: center; gap: 15px; }
    .hero-droplet { width: 54px; height: 54px; filter: drop-shadow(0 8px 13px rgba(14,116,180,.22)); }
    .wordmark { font-size: 39px; line-height: 1; font-weight: 800; letter-spacing: -0.041em; color: ${c.ink}; }
    .water-mark { width: 42px; height: 42px; border-radius: 15px; display: grid; place-items: center; font-family: 'IPAPGothic', 'WenQuanYi Zen Hei', sans-serif; font-size: 27px; font-weight: 700; line-height: 1; color: white; background: linear-gradient(145deg, ${c.accent}, #0369a1); box-shadow: inset 0 1px 0 rgba(255,255,255,.36), 0 10px 24px rgba(14,165,233,.24); }
    .eyebrow { margin-top: 31px; display: flex; align-items: center; gap: 18px; color: ${c.eyebrow}; font-size: 15px; line-height: 1; font-weight: 700; letter-spacing: .18em; }
    .eyebrow .dot { width: 9px; height: 9px; border-radius: 999px; background: ${c.accent}; box-shadow: 0 0 0 5px color-mix(in srgb, ${c.accent} 12%, transparent); }
    h1 { position: relative; margin: 50px 0 0; font-size: 102px; line-height: .97; font-weight: 800; letter-spacing: -0.036em; color: ${c.ink}; }
    .accent-i { position: relative; display: inline-block; }
    .accent-i i { position: absolute; width: 17px; height: 17px; border-radius: 999px; background: linear-gradient(145deg, #67e8f9, ${c.accent}); left: calc(50% - 11px); top: 0; transform: translateX(-50%); box-shadow: inset 0 2px 3px rgba(255,255,255,.45), 0 5px 12px rgba(14,165,233,.28); }
    .hero p { margin: 30px 0 0; font-size: 30px; line-height: 1.3; font-weight: 500; letter-spacing: -0.018em; text-align: center; color: ${c.body}; }
  `;
  return { width, height, css, body, outWidth: 1600, outHeight: 580, transparent: true, quality: 90 };
}

function buttonTemplate(mode, key, label, iconKind, width, fonts) {
  const c = MODES[mode];
  const height = 56;
  const primary = key === 'install';
  const bg = primary
    ? (mode === 'light' ? '#0f172a' : '#38bdf8')
    : (mode === 'light' ? 'rgba(255,255,255,.92)' : '#161b22');
  const ink = primary
    ? (mode === 'light' ? '#f8fafc' : '#082f49')
    : c.pillInk;
  const border = primary
    ? (mode === 'light' ? 'rgba(255,255,255,.18)' : 'rgba(8,47,73,.16)')
    : c.pillBorder;
  const shadow = mode === 'light'
    ? '0 5px 10px rgba(15,23,42,.11), 0 1px 2px rgba(15,23,42,.08), inset 0 1px 0 rgba(255,255,255,.32)'
    : (primary ? '0 5px 11px rgba(56,189,248,.18), 0 1px 2px rgba(0,0,0,.16), inset 0 1px 0 rgba(255,255,255,.22)' : '0 5px 10px rgba(0,0,0,.25), 0 1px 2px rgba(0,0,0,.18), inset 0 1px 0 rgba(255,255,255,.06)');
  const body = `<div class="button-wrap"><div class="pill">${iconGlyph(iconKind)}<span>${escapeHtml(label)}</span></div></div>`;
  const css = `${baseCss(fonts)}
    .button-wrap { width: ${width}px; height: ${height}px; padding: 6px; display: grid; place-items: center; }
    .pill { width: ${width - 12}px; height: 44px; border-radius: 999px; display: flex; align-items: center; justify-content: center; gap: 10px; color: ${ink}; background: ${bg}; border: 1px solid ${border}; box-shadow: ${shadow}; font-size: 19px; font-weight: 760; letter-spacing: -0.012em; }
    .pill svg { width: 21px; height: 21px; flex: 0 0 auto; }
  `;
  return { width, height, css, body, outWidth: width * 2, outHeight: height * 2, transparent: true, quality: 92 };
}

function headingTemplate(mode, key, before, accent, fonts) {
  const c = MODES[mode];
  const width = 1200;
  const height = 136;
  const grid = headingDotsSvg({ width: 1110, height: 104, color: c.headingDot, spacing: 15, radius: 1.2 });
  const body = `<section class="heading-scene">
    <div class="heading-grid">${grid}</div>
    <h2><span class="base">${escapeHtml(before)}</span><span class="accent">${escapeHtml(accent)}</span></h2>
  </section>`;
  const css = `${baseCss(fonts)}
    .heading-scene { position: relative; width: ${width}px; height: ${height}px; overflow: hidden; display: grid; place-items: center; }
    .heading-grid { position: absolute; left: 45px; top: 16px; width: 1110px; height: 104px; }
    h2 { position: relative; z-index: 2; margin: 0; padding: 0 30px; display: flex; align-items: baseline; justify-content: center; gap: .27em; font-size: 44px; line-height: 1.1; font-weight: 800; letter-spacing: -0.025em; color: ${c.ink}; white-space: nowrap; }
    h2 .accent { color: ${c.headingAccent}; }
  `;
  return { width, height, css, body, outWidth: 2400, outHeight: 272, transparent: true, quality: 92 };
}

function paperShapes(variant) {
  return `<div class="paper-shape paper-a ${variant}"></div>
    <div class="paper-shape paper-b ${variant}"></div>
    <div class="glass glass-a"></div><div class="glass glass-b"></div><div class="glass glass-c"></div>`;
}

function captionHtml(iconSource, uid, title, subtitle) {
  return `<footer class="caption-strip">
    <div class="caption-emblem">${dropletSvg(iconSource, uid, 'caption-droplet')}</div>
    <div class="caption-copy"><strong>${escapeHtml(title)}</strong><span>${escapeHtml(subtitle)}</span></div>
  </footer>`;
}

function showcaseScaffold({ key, variant, iconSource, fonts, stageInner, captionTitle, captionSubtitle }) {
  const width = 1600;
  const height = 980;
  const backdropData = stageInner.backdropData;
  const body = `<main class="showcase-frame">
    <section class="stage ${variant}">
      <img class="backdrop-photo" src="data:image/webp;base64,${backdropData}" alt="" />
      <div class="tone"></div>
      ${paperShapes(variant)}
      ${stageInner.html}
    </section>
    ${captionHtml(iconSource, `caption-${key}`, captionTitle, captionSubtitle)}
  </main>`;
  const css = `${baseCss(fonts)}
    .showcase-frame { width: ${width}px; height: ${height}px; padding: 26px 26px 0; overflow: hidden; background: #f2f5f9; border: 1px solid rgba(15,23,42,.08); border-radius: 28px; color: #0f172a; }
    .stage { position: relative; height: 704px; overflow: hidden; border-radius: 22px; background: #e8f1f5; isolation: isolate; }
    .backdrop-photo { position: absolute; inset: -4%; width: 108%; height: 108%; object-fit: cover; filter: saturate(1.08) contrast(1.06) brightness(.985); transform-origin: center; }
    .stage.mint .backdrop-photo { transform: scaleX(-1) scale(1.12) translate(2.5%, -1.5%); }
    .stage.periwinkle .backdrop-photo { transform: rotate(2deg) scale(1.2) translate(-3%, 1%); filter: saturate(1.02) contrast(1.07) brightness(.99); }
    .stage.linen .backdrop-photo { transform: scale(1.28) translate(5%, -4%); filter: saturate(1) contrast(1.06) brightness(.995); }
    .tone { position: absolute; inset: 0; z-index: 1; pointer-events: none; }
    .stage.glacier .tone { background: linear-gradient(115deg, rgba(224,242,254,.18), rgba(14,165,233,.035) 48%, rgba(255,255,255,.045)); }
    .stage.mint .tone { background: linear-gradient(115deg, rgba(220,252,231,.2), rgba(45,212,191,.04) 52%, rgba(255,255,255,.04)); }
    .stage.periwinkle .tone { background: linear-gradient(115deg, rgba(224,231,255,.22), rgba(129,140,248,.045) 52%, rgba(255,255,255,.05)); }
    .stage.linen .tone { background: linear-gradient(115deg, rgba(254,249,195,.13), rgba(14,165,233,.04) 48%, rgba(255,255,255,.05)); }
    .paper-shape { position: absolute; z-index: 2; opacity: .68; box-shadow: 0 14px 30px rgba(78,98,118,.12); clip-path: polygon(1% 4%, 8% 1%, 18% 3%, 30% .5%, 44% 2%, 59% 1%, 73% 3%, 88% 1%, 99% 4%, 98% 96%, 90% 99%, 77% 97%, 63% 100%, 48% 98%, 32% 100%, 17% 97%, 5% 99%, 0 95%); }
    .paper-a { width: 360px; height: 480px; left: 100px; top: 82px; transform: rotate(-4deg); background: rgba(255,255,252,.58); }
    .paper-b { width: 390px; height: 500px; right: 95px; top: 66px; transform: rotate(3deg); background: rgba(224,242,254,.48); }
    .stage.glacier .paper-a { left: 72px; top: 88px; transform: rotate(-6deg); }
    .stage.glacier .paper-b { right: 70px; top: 92px; transform: rotate(4deg); }
    .stage.mint .paper-a { width: 410px; left: 36px; top: 142px; transform: rotate(5deg); background: rgba(248,255,252,.56); }
    .stage.mint .paper-b { width: 430px; right: 136px; top: 24px; transform: rotate(-5deg); background: rgba(220,252,231,.48); }
    .stage.periwinkle .paper-a { width: 330px; height: 510px; left: 158px; top: 32px; transform: rotate(7deg); background: rgba(255,255,252,.5); }
    .stage.periwinkle .paper-b { width: 420px; right: 38px; top: 142px; transform: rotate(-4deg); background: rgba(224,231,255,.52); }
    .stage.linen .paper-a { width: 430px; height: 460px; left: 44px; top: 126px; transform: rotate(-2deg); background: rgba(255,252,241,.58); }
    .stage.linen .paper-b { width: 370px; height: 530px; right: 126px; top: 38px; transform: rotate(6deg); background: rgba(254,249,195,.36); }
    .glass { position: absolute; z-index: 3; border-radius: 999px; background: radial-gradient(circle at 34% 27%, rgba(255,255,255,.82), rgba(125,211,252,.32) 34%, rgba(14,116,144,.18)); border: 1px solid rgba(255,255,255,.54); box-shadow: inset 0 2px 5px rgba(255,255,255,.5), 0 11px 22px rgba(14,116,144,.12); opacity: .78; }
    .glass-a { width: 72px; height: 72px; left: 182px; bottom: 105px; }
    .glass-b { width: 44px; height: 44px; right: 238px; top: 106px; }
    .glass-c { width: 30px; height: 30px; left: 345px; top: 142px; opacity: .64; }
    .ui-card { position: absolute; z-index: 5; left: 50%; top: 51%; transform: translate(-50%, -50%); width: 1148px; border-radius: 20px; border: 1px solid rgba(15,23,42,.09); background: rgba(255,255,255,.965); box-shadow: 0 32px 70px rgba(15,23,42,.17), 0 5px 16px rgba(15,23,42,.08), inset 0 1px 0 rgba(255,255,255,.85); }
    .caption-strip { height: 224px; display: flex; align-items: center; padding: 0 84px 26px; gap: 28px; }
    .caption-emblem { width: 60px; height: 60px; flex: 0 0 60px; display: grid; place-items: center; border-radius: 20px; background: rgba(255,255,255,.66); border: 1px solid rgba(15,23,42,.06); box-shadow: 0 8px 18px rgba(15,23,42,.07); }
    .caption-droplet { width: 47px; height: 47px; }
    .caption-copy { display: flex; flex-direction: column; justify-content: center; }
    .caption-copy strong { font-size: 37px; line-height: 1.1; font-weight: 800; letter-spacing: -0.032em; color: #111827; }
    .caption-copy span { margin-top: 7px; font-size: 23px; line-height: 1.24; font-weight: 500; color: #687384; }
  `;
  return { width, height, css, body, outWidth: 1600, outHeight: 980, transparent: true, quality: 89 };
}

function chatShowcase(iconSource, fonts, backdropData) {
  const html = `<article class="ui-card chat-card">
    <div class="chat-head">
      <div class="mini-avatar">${dropletSvg(iconSource, 'chat-avatar', 'mini-droplet')}</div>
      <div class="chat-title"><strong>Mizu</strong><span>finished in an isolated worktree</span></div>
      <div class="model-badge">Claude Sonnet · effort: high</div>
    </div>
    <div class="chat-message">Session rotation is implemented and verified. The daemon token remains file-backed, browser sign-in stays one-time, and expired links are rejected cleanly.</div>
    <div class="proof-row"><span>feat/session-rotation</span><span>worktree isolated</span><strong>18 tests passed</strong></div>
    <div class="queued-row"><em>Queued · Steer live</em><span>“Rebase onto main, then prepare the PR review guide.”</span></div>
  </article>`;
  const extra = `
    .chat-card { padding: 31px 34px 30px; }
    .chat-head { display: flex; align-items: center; gap: 18px; }
    .mini-avatar { width: 62px; height: 62px; display: grid; place-items: center; border-radius: 21px; background: linear-gradient(145deg,#e0f2fe,#f0fdff); border: 1px solid rgba(2,132,199,.12); }
    .mini-droplet { width: 50px; height: 50px; }
    .chat-title { flex: 1; min-width: 0; display: flex; flex-direction: column; }
    .chat-title strong { font-size: 27px; font-weight: 800; letter-spacing: -0.02em; }
    .chat-title span { margin-top: 2px; font-size: 19px; color: #64748b; }
    .model-badge { padding: 10px 15px; border-radius: 999px; color: #075985; background: #e0f2fe; border: 1px solid rgba(2,132,199,.14); font-size: 18px; font-weight: 700; }
    .chat-message { margin-top: 28px; padding: 24px 26px; border-radius: 18px; background: #f4f8fb; border: 1px solid rgba(15,23,42,.06); font-size: 23px; line-height: 1.39; letter-spacing: -0.012em; color: #1e293b; }
    .proof-row { margin-top: 22px; display: flex; align-items: center; flex-wrap: wrap; gap: 11px; }
    .proof-row span, .proof-row strong { padding: 9px 13px; border-radius: 999px; font-family: 'JetBrains Mono', monospace; font-size: 18px; font-weight: 650; }
    .proof-row span { color: #475569; background: #eef2f7; }
    .proof-row strong { color: #047857; background: #d1fae5; }
    .queued-row { margin-top: 25px; display: flex; align-items: center; gap: 16px; padding: 16px 18px; border-radius: 16px; background: linear-gradient(90deg,#effaff,#f8fbff); border: 1px dashed rgba(2,132,199,.28); }
    .queued-row em { flex: 0 0 auto; font-style: normal; font-family: 'JetBrains Mono', monospace; font-size: 18px; font-weight: 750; color: #0284c7; text-transform: uppercase; letter-spacing: .08em; }
    .queued-row span { font-size: 20px; line-height: 1.3; color: #334155; }
  `;
  const result = showcaseScaffold({
    key: 'chat-droplets', variant: 'glacier', iconSource, fonts,
    stageInner: { html, backdropData },
    captionTitle: 'Persistent AI teammates',
    captionSubtitle: 'durable threads, isolated Git worktrees, and warm 3D Sui Droplets',
  });
  result.css += extra;
  return result;
}

function approvalShowcase(iconSource, fonts, backdropData) {
  const html = `<article class="ui-card approval-card">
    <div class="approval-top"><span class="needs-pill">Needs You</span><span class="pr-meta">PR #142 · 30-day sliding browser sessions</span></div>
    <h3>Refresh sign-in sessions without exposing the daemon token</h3>
    <div class="review-stats"><strong>+84</strong><strong class="minus">−19</strong><span>2 files</span><span class="ci">CI green</span></div>
    <p class="review-brief">60-second review brief: sliding browser sessions renew on use, one-time sign-in links still expire, and the raw daemon token is never printed or pasted into the UI.</p>
    <div class="vault-row"><span class="vault-icon">${vaultIconSvg('#0284c7')}</span><strong>GITHUB_TOKEN</strong><span>Vault brokered — never in prompt</span></div>
    <div class="approval-actions"><button class="approve">Approve &amp; merge</button><button class="changes">Request changes</button></div>
  </article>`;
  const extra = `
    .approval-card { width: 1088px; padding: 34px 38px 34px; }
    .approval-top { display: flex; align-items: center; gap: 16px; }
    .needs-pill { padding: 10px 16px; border-radius: 999px; background: #e0f2fe; color: #0369a1; font-size: 18px; font-weight: 800; text-transform: uppercase; letter-spacing: .08em; }
    .pr-meta { font-family: 'JetBrains Mono', monospace; font-size: 18px; color: #64748b; font-weight: 650; }
    .approval-card h3 { margin: 22px 0 0; font-size: 31px; line-height: 1.18; letter-spacing: -0.025em; color: #0f172a; }
    .review-stats { margin-top: 22px; display: flex; align-items: center; gap: 12px; font-family: 'JetBrains Mono', monospace; font-size: 19px; }
    .review-stats strong { color: #047857; font-weight: 800; }
    .review-stats .minus { color: #be123c; }
    .review-stats span { color: #475569; padding: 7px 11px; border-radius: 999px; background: #eef2f7; }
    .review-stats .ci { color: #0369a1; background: #e0f2fe; }
    .review-brief { margin: 21px 0 0; font-size: 21px; line-height: 1.42; color: #334155; }
    .vault-row { margin-top: 22px; display: flex; align-items: center; gap: 11px; padding: 16px 18px; border-radius: 15px; background: #f8fafc; border: 1px solid rgba(15,23,42,.08); font-size: 19px; color: #475569; }
    .vault-row strong { font-family: 'JetBrains Mono', monospace; color: #0f172a; font-size: 18px; }
    .vault-icon { width: 23px; height: 23px; display: grid; place-items: center; color: #0284c7; }
    .vault-icon svg { width: 21px; height: 21px; }
    .approval-actions { margin-top: 26px; display: flex; gap: 14px; }
    .approval-actions button { appearance: none; border: 0; height: 52px; padding: 0 24px; border-radius: 999px; font-family: inherit; font-size: 20px; font-weight: 800; letter-spacing: -0.012em; }
    .approve { color: white; background: linear-gradient(145deg,#0284c7,#0369a1); box-shadow: 0 10px 20px rgba(2,132,199,.2); }
    .changes { color: #334155; background: #eef2f7; border: 1px solid rgba(15,23,42,.07) !important; }
  `;
  const result = showcaseScaffold({
    key: 'needs-you', variant: 'mint', iconSource, fonts,
    stageInner: { html, backdropData },
    captionTitle: 'Asks before it acts',
    captionSubtitle: '60-second PR guides, command approvals, and Vault-isolated secrets',
  });
  result.css += extra;
  return result;
}

function accessShowcase(iconSource, fonts, backdropData) {
  const html = `<div class="access-cluster">
    <article class="terminal-card">
      <div class="window-dots"><i></i><i></i><i></i></div>
      <div class="terminal-line command">$ opensui link</div>
      <div class="terminal-line muted">On this computer:</div>
      <div class="terminal-line">http://127.0.0.1:4310/#signin=${redactedDots()}</div>
      <div class="terminal-line muted tail">Tailscale (Mac / Phone):</div>
      <div class="terminal-line aqua">http://dev-box.ts.net:4310/#signin=${redactedDots()}</div>
    </article>
    <article class="session-card">
      <div class="device-row"><span class="device-icon">${deviceIconSvg('laptop')}</span><span class="device-icon phone">${deviceIconSvg('phone')}</span><strong>MacBook &amp; iPhone connected</strong></div>
      <p>via Tailscale · 30-day sliding session</p>
      <div class="zero-row">Zero SSH tunnels</div>
    </article>
  </div>`;
  const extra = `
    .access-cluster { position: absolute; z-index: 5; left: 50%; top: 51%; transform: translate(-50%, -50%); width: 1168px; height: 500px; }
    .terminal-card { position: absolute; left: 0; top: 28px; width: 720px; padding: 30px 34px; border-radius: 20px; color: #dbeafe; background: linear-gradient(145deg,#0a1020,#111a2e); border: 1px solid rgba(255,255,255,.1); box-shadow: 0 28px 65px rgba(15,23,42,.24), inset 0 1px 0 rgba(255,255,255,.08); font-family: 'JetBrains Mono', monospace; }
    .window-dots { display: flex; gap: 8px; margin-bottom: 28px; }
    .window-dots i { width: 12px; height: 12px; border-radius: 999px; background: #475569; }
    .window-dots i:nth-child(1) { background: #fb7185; }.window-dots i:nth-child(2) { background: #fbbf24; }.window-dots i:nth-child(3) { background: #34d399; }
    .terminal-line { font-size: 21px; line-height: 1.55; white-space: nowrap; }
    .terminal-line.command { color: #f8fafc; font-weight: 750; margin-bottom: 16px; }
    .terminal-line.muted { color: #7d8ca3; margin-top: 13px; }
    .terminal-line.aqua { color: #67e8f9; }
    .terminal-line.tail { margin-top: 23px; }
    .redaction { display: inline-flex; align-items: center; gap: 3.5px; margin-left: 1px; transform: translateY(-1px); }
    .redaction i { width: 4px; height: 4px; border-radius: 999px; background: currentColor; opacity: .86; }
    .session-card { position: absolute; right: 0; top: 164px; width: 520px; padding: 30px 32px; border-radius: 20px; background: rgba(255,255,255,.94); border: 1px solid rgba(15,23,42,.1); box-shadow: 0 28px 65px rgba(15,23,42,.16), inset 0 1px 0 rgba(255,255,255,.85); }
    .device-row { display: flex; align-items: center; gap: 12px; }
    .device-row strong { font-size: 23px; letter-spacing: -0.018em; color: #0f172a; }
    .device-icon { width: 38px; height: 38px; display: grid; place-items: center; border-radius: 13px; color: #0369a1; background: #e0f2fe; font-size: 20px; font-weight: 800; }
    .device-icon.phone { border-radius: 11px; color: #0f766e; background: #ccfbf1; }
    .device-icon svg { width: 22px; height: 22px; }
    .session-card p { margin: 17px 0 0; font-size: 21px; line-height: 1.35; color: #475569; }
    .zero-row { margin-top: 20px; display: inline-flex; padding: 10px 14px; border-radius: 999px; color: #047857; background: #d1fae5; font-size: 18px; font-weight: 800; }
  `;
  const result = showcaseScaffold({
    key: 'easy-access', variant: 'periwinkle', iconSource, fonts,
    stageInner: { html, backdropData },
    captionTitle: 'One tap from Mac or phone',
    captionSubtitle: 'automatic Tailscale access with 30-day sliding sessions',
  });
  result.css += extra;
  return result;
}

function appRow(kind, name, chip, tone) {
  return `<div class="app-row"><span class="app-icon ${tone}">${appIconSvg(kind)}</span><strong>${name}</strong><span>${chip}</span></div>`;
}

function appsShowcase(iconSource, fonts, backdropData) {
  const html = `<article class="ui-card apps-card">
    <div class="apps-head"><div><strong>Applications &amp; Providers</strong><span>per-droplet tools, brokered secrets, sandboxed execution</span></div><em>Control plane</em></div>
    <div class="provider-strip"><span>Claude</span><span>Codex</span><span>Devin</span><span>Gemini</span><span>Ollama</span><strong>+ ACP Registry</strong></div>
    <div class="apps-list">
      ${appRow('github', 'GitHub', 'Vault key · 3 tools allowed', 'ink')}
      ${appRow('linear', 'Linear', 'Vault key · scoped tools', 'violet')}
      ${appRow('notion', 'Notion', 'HTTP MCP · explicit grants', 'sand')}
      ${appRow('playwright', 'Playwright', 'Bubblewrap stdio · private netns', 'aqua')}
    </div>
  </article>`;
  const extra = `
    .apps-card { width: 1158px; padding: 31px 34px 30px; }
    .apps-head { display: flex; align-items: flex-start; justify-content: space-between; }
    .apps-head div { display: flex; flex-direction: column; }
    .apps-head strong { font-size: 28px; letter-spacing: -0.022em; }
    .apps-head span { margin-top: 4px; color: #64748b; font-size: 19px; }
    .apps-head em { font-style: normal; padding: 9px 13px; border-radius: 999px; background: #e0f2fe; color: #0369a1; font-size: 17px; font-weight: 800; text-transform: uppercase; letter-spacing: .07em; }
    .provider-strip { margin-top: 24px; display: flex; align-items: center; gap: 10px; padding: 13px; border-radius: 17px; background: #f4f8fb; border: 1px solid rgba(15,23,42,.06); }
    .provider-strip span, .provider-strip strong { padding: 9px 13px; border-radius: 999px; font-size: 18px; font-weight: 760; }
    .provider-strip span { color: #334155; background: white; border: 1px solid rgba(15,23,42,.07); }
    .provider-strip strong { margin-left: auto; color: #0369a1; background: #dff4ff; }
    .apps-list { margin-top: 20px; display: grid; grid-template-columns: 1fr 1fr; gap: 13px; }
    .app-row { min-height: 74px; display: flex; align-items: center; gap: 13px; padding: 13px 15px; border-radius: 17px; background: #fff; border: 1px solid rgba(15,23,42,.08); box-shadow: 0 4px 10px rgba(15,23,42,.035); }
    .app-icon { width: 42px; height: 42px; flex: 0 0 42px; display: grid; place-items: center; border-radius: 14px; }
    .app-icon svg { width: 24px; height: 24px; }
    .app-icon.ink { color: white; background: #111827; }.app-icon.violet { color: white; background: #5e6ad2; }.app-icon.sand { color: #713f12; background: #fef3c7; }.app-icon.aqua { color: #075985; background: #bae6fd; }
    .app-row strong { flex: 0 0 auto; font-size: 21px; letter-spacing: -0.015em; }
    .app-row > span:last-child { margin-left: auto; padding: 8px 11px; border-radius: 999px; background: #eef2f7; color: #475569; font-size: 18px; font-weight: 700; white-space: nowrap; }
  `;
  const result = showcaseScaffold({
    key: 'apps-providers', variant: 'linen', iconSource, fonts,
    stageInner: { html, backdropData },
    captionTitle: 'Every model & tool, isolated',
    captionSubtitle: 'official ACP agent registry, 25 curated MCP apps, and per-droplet permissions',
  });
  result.css += extra;
  return result;
}

const USE_CASES = [
  {
    key: 'repos', category: 'EXISTING REPOS', title: 'Drop into repos you own',
    copy: 'Add existing projects in place; every turn runs in an isolated Git worktree',
    texture: 'ledger', rotate: '-.35deg', align: 'bottom',
  },
  {
    key: 'providers', category: 'MULTI-PROVIDER', title: 'Mix Claude, Codex & Ollama',
    copy: 'Switch provider, model, and effort per thread across the official ACP registry',
    texture: 'ruled', rotate: '.28deg', align: 'top',
  },
  {
    key: 'line', category: 'TEAM CHANNELS', title: 'Run projects from LINE OA',
    copy: 'Assign droplet rosters per repo and approve actions right inside chat',
    texture: 'seaglass', rotate: '-.22deg', align: 'mid-lower',
  },
  {
    key: 'missions', category: 'MISSIONS', title: '24/7 work with DAG state',
    copy: 'Queue, steer, checkpoint, and recover safely without losing progress',
    texture: 'parchment', rotate: '.24deg', align: 'top',
  },
  {
    key: 'security', category: 'SECURITY', title: 'Secrets never hit prompts',
    copy: 'Vault-brokered keys, live redaction, and Rust-enforced sandbox tiers',
    texture: 'planner', rotate: '-.28deg', align: 'bottom',
  },
  {
    key: 'anywhere', category: 'ANYWHERE', title: 'Your phone is the cockpit',
    copy: 'One-click Tailscale links, zero-knowledge pairing, and quota reserve guards',
    texture: 'lavender', rotate: '.3deg', align: 'bottom',
  },
];

function hashSeed(value) {
  let hash = 2166136261;
  for (let index = 0; index < value.length; index += 1) {
    hash ^= value.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  return hash >>> 0;
}

function mulberry32(seed) {
  return () => {
    let value = seed += 0x6D2B79F5;
    value = Math.imul(value ^ (value >>> 15), value | 1);
    value ^= value + Math.imul(value ^ (value >>> 7), value | 61);
    return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
  };
}

function deckleClipPath(key) {
  const random = mulberry32(hashSeed(key));
  const points = [];
  const steps = 32;
  const xInset = () => 0.06 + random() * 0.42;
  const yInset = () => 0.05 + random() * 0.38;
  for (let index = 0; index <= steps; index += 1) {
    points.push(`${(index / steps * 100).toFixed(2)}% ${yInset().toFixed(2)}%`);
  }
  for (let index = 1; index <= steps; index += 1) {
    points.push(`${(100 - xInset()).toFixed(2)}% ${(index / steps * 100).toFixed(2)}%`);
  }
  for (let index = steps - 1; index >= 0; index -= 1) {
    points.push(`${(index / steps * 100).toFixed(2)}% ${(100 - yInset()).toFixed(2)}%`);
  }
  for (let index = steps - 1; index >= 1; index -= 1) {
    points.push(`${xInset().toFixed(2)}% ${(index / steps * 100).toFixed(2)}%`);
  }
  return `polygon(${points.join(', ')})`;
}

function useCasesTemplate(fonts) {
  const width = 1600;
  const height = 1220;
  const cards = USE_CASES.map((item) => `<div class="use-cell" style="--rotate:${item.rotate};">
      <article class="use-card ${item.texture} align-${item.align}" style="clip-path:${deckleClipPath(item.key)};">
        <div class="paper-grain"></div>
        <div class="surface-detail"></div>
        <div class="use-copy">
          <div class="category mono">${item.category}</div>
          <h3>${escapeHtml(item.title)}</h3>
          <p>${escapeHtml(item.copy)}</p>
        </div>
      </article>
    </div>`).join('\n');
  const body = `<main class="use-grid">${cards}</main>`;
  const css = `${baseCss(fonts)}
    .use-grid { width: ${width}px; height: ${height}px; padding: 9px; display: grid; grid-template-columns: repeat(3, 1fr); grid-template-rows: repeat(2, 1fr); gap: 28px; }
    .use-cell { position: relative; transform: rotate(var(--rotate)); filter: drop-shadow(0 13px 17px rgba(15,23,42,.085)); }
    .use-card { position: relative; width: 100%; height: 100%; overflow: hidden; padding: 44px 42px; display: flex; flex-direction: column; box-shadow: inset 0 0 0 1px rgba(42,53,66,.09); }
    .paper-grain { position: absolute; inset: 0; z-index: 0; opacity: .94; }
    .paper-grain::after { content: ''; position: absolute; inset: 0; background-image: radial-gradient(rgba(15,23,42,.055) .65px, transparent .75px), repeating-linear-gradient(97deg, rgba(15,23,42,.038) 0, rgba(15,23,42,.038) .6px, transparent .6px, transparent 7px), repeating-linear-gradient(8deg, rgba(255,255,255,.3) 0, rgba(255,255,255,.3) .7px, transparent .7px, transparent 9px); background-size: 8px 8px, 13px 13px, 17px 17px; opacity: .28; mix-blend-mode: multiply; pointer-events: none; }
    .surface-detail { position: absolute; inset: 0; z-index: 1; pointer-events: none; }
    .use-copy { position: relative; z-index: 2; margin-top: auto; }
    .align-top { padding-top: 28px; }
    .align-top .use-copy { margin-top: 0; }
    .align-mid-lower .use-copy { margin-top: 236px; }
    .category { color: rgba(15,23,42,.63); font-size: 18px; font-weight: 700; letter-spacing: .12em; }
    h3 { margin: 19px 0 0; font-size: 34px; line-height: 1.11; font-weight: 800; letter-spacing: -0.027em; color: #1d2430; }
    p { margin: 20px 0 0; max-width: 405px; font-size: 22px; line-height: 1.35; font-weight: 500; color: rgba(29,36,48,.78); }
    .ledger { background: #edf1ea; }
    .ledger .paper-grain { background-image: linear-gradient(rgba(83,101,91,.17) 1px, transparent 1px), linear-gradient(90deg, rgba(83,101,91,.17) 1px, transparent 1px); background-size: 31px 31px; }
    .ruled { background: #f4fbff; }
    .ruled .paper-grain { background-image: linear-gradient(rgba(56,189,248,.34) 1.5px, transparent 1.5px); background-size: 100% 43px; }
    .ruled .paper-grain::before { content:''; position:absolute; inset:0 0 auto; height:76px; background:rgba(14,165,233,.09); border-bottom:1px solid rgba(14,165,233,.2); }
    .seaglass { background: #eef8f6; }
    .seaglass .paper-grain { background-image: linear-gradient(rgba(15,118,110,.05) 1px, transparent 1px); background-size: 100% 37px; }
    .seaglass .paper-grain::before { content:''; position:absolute; inset:34px; border:1px solid rgba(15,118,110,.2); }
    .seaglass .surface-detail::before { content:''; position:absolute; left:34px; right:34px; top:34px; height:38px; border-bottom:1px solid rgba(15,118,110,.16); background-image:repeating-linear-gradient(90deg, rgba(15,118,110,.28) 0, rgba(15,118,110,.28) 1px, transparent 1px, transparent 17px); background-size:100% 10px; background-repeat:no-repeat; opacity:.55; }
    .parchment { background: #f4efe5; }
    .parchment .paper-grain { background-image: linear-gradient(rgba(120,93,55,.15) 1px, transparent 1px), linear-gradient(90deg, rgba(120,93,55,.15) 1px, transparent 1px); background-size: 27px 27px; }
    .planner { background: #eceff1; }
    .planner .paper-grain { background-image: linear-gradient(rgba(51,65,85,.18) 1px, transparent 1px), linear-gradient(90deg, rgba(51,65,85,.18) 1px, transparent 1px); background-size: 38px 38px; }
    .planner .paper-grain::before { content:''; position:absolute; inset:0 0 auto; height:58px; background:rgba(51,65,85,.055); }
    .planner .surface-detail::before { content:''; position:absolute; left:0; right:0; top:0; height:58px; background-image:repeating-linear-gradient(90deg, rgba(51,65,85,.24) 0, rgba(51,65,85,.24) 1px, transparent 1px, transparent 76px); background-size:100% 13px; background-position:0 8px; background-repeat:no-repeat; opacity:.46; }
    .lavender { background: #f0efff; }
    .lavender .paper-grain { background-image: radial-gradient(rgba(99,102,241,.31) 1.45px, transparent 1.65px); background-size: 27px 27px; }
  `;
  return { width, height, css, body, outWidth: 1600, outHeight: 1220, transparent: true, quality: 90 };
}

function assetName(base, mode = null) {
  return mode ? `${base}-${mode}.webp` : `${base}.webp`;
}

function socialPillIconSvg(kind, color = 'currentColor') {
  if (kind === 'worktree') {
    return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><circle cx="6.5" cy="5.5" r="2.2" stroke="${color}" stroke-width="1.9"/><circle cx="6.5" cy="18.5" r="2.2" stroke="${color}" stroke-width="1.9"/><circle cx="17.5" cy="8.5" r="2.2" stroke="${color}" stroke-width="1.9"/><path d="M6.5 7.7v8.6" stroke="${color}" stroke-width="1.9" stroke-linecap="round"/><path d="M17.5 10.7c0 3-2.5 4.6-6 4.6H8.8" stroke="${color}" stroke-width="1.9" stroke-linecap="round"/></svg>`;
  }
  if (kind === 'shield') {
    return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M12 3.2 19 6.2v5.4c0 4.5-2.9 8.2-7 9.5-4.1-1.3-7-5-7-9.5V6.2l7-3Z" stroke="${color}" stroke-width="1.9" stroke-linejoin="round"/><path d="m9.1 12.1 2 2 3.9-4" stroke="${color}" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>`;
  }
  if (kind === 'binary') {
    return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><path d="M12 3.1 19.6 7.5v9L12 20.9 4.4 16.5v-9L12 3.1Z" stroke="${color}" stroke-width="1.9" stroke-linejoin="round"/><path d="M4.8 7.7 12 11.9l7.2-4.2M12 11.9v8.8" stroke="${color}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>`;
  }
  return `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><circle cx="12" cy="12" r="8.6" stroke="${color}" stroke-width="1.9"/><path d="m8.8 12.2 2.2 2.2 4.3-4.5" stroke="${color}" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/></svg>`;
}

function socialPreviewTemplate(iconSource, fonts) {
  const width = SOCIAL_PREVIEW_WIDTH;
  const height = SOCIAL_PREVIEW_HEIGHT;
  const grid = dotMatrixSvg({
    id: 'social-preview',
    width,
    height,
    color: '#7dd3fc',
    opacity: 0.2,
    spacing: 24,
    radius: 1.4,
  });
  const brandDroplet = dropletSvg(iconSource, 'social-brand', 'brand-droplet');
  const cardDroplet = dropletSvg(iconSource, 'social-card', 'hero-droplet');
  const pills = [
    ['worktree', 'Isolated Git Worktrees'],
    ['shield', 'Ask Before Acting'],
    ['binary', 'Single Binary'],
    ['license', 'MIT'],
  ].map(([kind, label]) => `<span class="value-pill">${socialPillIconSvg(kind, '#38bdf8')}<span>${escapeHtml(label)}</span></span>`).join('');
  const agents = ['Claude Code', 'Codex', 'Gemini CLI', 'OpenCode', 'Ollama']
    .map((name, idx) => `${idx > 0 ? '<span class="agent-sep" aria-hidden="true">·</span>' : ''}<span class="agent-name">${escapeHtml(name)}</span>`)
    .join('');

  const body = `<main class="social-canvas">
    <div class="bg-glow bg-glow-right"></div>
    <div class="bg-glow bg-glow-left"></div>
    <div class="bg-grid">${grid}</div>
    <div class="orb orb-a"></div>
    <div class="orb orb-b"></div>
    <div class="safe-frame">
      <section class="left-col">
        <div class="eyebrow mono">
          <span class="brand-chip">${brandDroplet}</span>
          <span class="dot"></span>
          <span>RUST CONTROL PLANE</span>
        </div>
        <div class="title-row">
          <h1>OpenSUI</h1>
          <span class="water-mark" aria-label="Sui">水</span>
        </div>
        <p class="subtitle">Open-source Rust control plane<br />for AI coding agents</p>
        <div class="pill-grid">${pills}</div>
        <div class="agents-bar">
          <span class="agents-label mono">AGENTS</span>
          <div class="agents-list">${agents}</div>
        </div>
      </section>
      <aside class="contrast-card">
        <div class="card-stage">
          <div class="stage-grid"></div>
          <div class="stage-bubble bubble-a"></div>
          <div class="stage-bubble bubble-b"></div>
          <div class="droplet-halo">${cardDroplet}</div>
          <div class="stage-chip">Mizu · isolated worktree</div>
        </div>
        <div class="card-body">
          <div class="card-top">
            <span class="needs-pill">Needs You</span>
            <span class="branch-pill mono">feat/auth-rotation</span>
          </div>
          <h2>Verify session rotation before merge</h2>
          <div class="proof-strip">
            <span class="vault-badge">${vaultIconSvg('#0284c7')}<span>Vault isolated</span></span>
            <span class="pass-badge mono">Checks passed</span>
          </div>
          <div class="card-actions">
            <span class="btn-approve">Approve &amp; merge</span>
            <span class="btn-changes">Request changes</span>
          </div>
        </div>
      </aside>
    </div>
  </main>`;

  const css = `${baseCss(fonts)}
    .social-canvas {
      position: relative;
      width: ${width}px;
      height: ${height}px;
      overflow: hidden;
      background: linear-gradient(135deg, #07111f 0%, #0b1b30 50%, #0a2a46 100%);
      color: #f8fafc;
    }
    .bg-glow { position: absolute; border-radius: 999px; pointer-events: none; }
    .bg-glow-right {
      width: 680px; height: 680px; right: -80px; top: -60px;
      background: radial-gradient(circle, rgba(56,189,248,0.28) 0%, rgba(14,165,233,0.12) 42%, transparent 72%);
    }
    .bg-glow-left {
      width: 520px; height: 520px; left: -120px; bottom: -170px;
      background: radial-gradient(circle, rgba(45,212,191,0.16) 0%, rgba(14,165,233,0.06) 46%, transparent 74%);
    }
    .bg-grid { position: absolute; inset: 0; opacity: 0.72; }
    .orb {
      position: absolute; border-radius: 999px; pointer-events: none;
      background: radial-gradient(circle at 32% 28%, rgba(255,255,255,0.42), rgba(125,211,252,0.16) 40%, rgba(14,116,144,0.08));
      border: 1px solid rgba(186,230,253,0.22);
    }
    .orb-a { width: 42px; height: 42px; left: 686px; top: 44px; opacity: 0.6; }
    .orb-b { width: 26px; height: 26px; right: 38px; bottom: 42px; opacity: 0.55; }
    .safe-frame {
      position: relative; z-index: 2;
      width: 100%; height: 100%;
      padding: 56px 64px;
      display: flex; align-items: center; justify-content: space-between; gap: 46px;
    }
    .left-col {
      flex: 1; min-width: 0; height: 100%;
      display: flex; flex-direction: column; justify-content: center;
    }
    .eyebrow {
      display: inline-flex; align-items: center; gap: 12px;
      font-size: 14px; font-weight: 750; letter-spacing: 0.16em; color: #bae6fd;
    }
    .brand-chip {
      width: 34px; height: 34px; border-radius: 11px;
      display: grid; place-items: center;
      background: rgba(255,255,255,0.09); border: 1px solid rgba(186,230,253,0.24);
    }
    .brand-droplet { width: 24px; height: 24px; }
    .eyebrow .dot {
      width: 8px; height: 8px; border-radius: 999px;
      background: #38bdf8; box-shadow: 0 0 0 4px rgba(56,189,248,0.18);
    }
    .title-row {
      margin-top: 22px;
      display: flex; align-items: center; gap: 18px;
    }
    h1 {
      margin: 0;
      font-size: 80px; line-height: 0.96; font-weight: 800; letter-spacing: -0.04em;
      color: #f8fafc;
    }
    .water-mark {
      width: 58px; height: 58px; flex: 0 0 auto; border-radius: 19px;
      display: grid; place-items: center;
      font-family: 'IPAPGothic', 'WenQuanYi Zen Hei', sans-serif;
      font-size: 36px; font-weight: 700; line-height: 1; color: #ffffff;
      background: linear-gradient(145deg, #38bdf8, #0284c7);
      border: 1px solid rgba(186,230,253,0.35);
      box-shadow: inset 0 1px 0 rgba(255,255,255,0.42), 0 12px 28px rgba(14,165,233,0.34);
    }
    .subtitle {
      margin: 22px 0 0;
      font-size: 28px; line-height: 1.32; font-weight: 500; letter-spacing: -0.018em;
      color: #cbd5e1;
    }
    .pill-grid {
      margin-top: 28px;
      display: flex; flex-wrap: wrap; gap: 11px;
      max-width: 500px;
    }
    .value-pill {
      display: inline-flex; align-items: center; gap: 9px;
      padding: 10px 16px; border-radius: 999px;
      background: rgba(15, 28, 48, 0.72);
      border: 1px solid rgba(125, 211, 252, 0.28);
      box-shadow: inset 0 1px 0 rgba(255,255,255,0.08);
      font-size: 16.5px; line-height: 1; font-weight: 700; color: #e0f2fe;
      white-space: nowrap;
    }
    .value-pill svg { width: 18px; height: 18px; flex: 0 0 auto; }
    .agents-bar {
      margin-top: 30px;
      padding: 13px 18px;
      border-radius: 16px;
      background: rgba(8, 17, 32, 0.62);
      border: 1px solid rgba(148, 163, 184, 0.2);
      display: inline-flex; align-items: center; gap: 14px;
      width: fit-content; max-width: 100%;
    }
    .agents-label {
      font-size: 12.5px; font-weight: 750; letter-spacing: 0.14em;
      color: #38bdf8; flex: 0 0 auto;
    }
    .agents-list {
      display: flex; align-items: center; flex-wrap: wrap; gap: 9px;
      font-size: 16px; font-weight: 650; color: #e2e8f0; white-space: nowrap;
    }
    .agent-sep { color: #38bdf8; font-weight: 800; }
    .contrast-card {
      width: 432px; flex: 0 0 432px;
      border-radius: 26px;
      padding: 16px;
      background: #f8fbff;
      border: 1px solid rgba(224, 242, 254, 0.75);
      box-shadow: 0 28px 65px rgba(2, 8, 23, 0.55), 0 0 0 1px rgba(14,165,233,0.18), inset 0 1px 0 #ffffff;
      color: #0f172a;
    }
    .card-stage {
      position: relative;
      height: 214px;
      border-radius: 18px;
      overflow: hidden;
      background: linear-gradient(145deg, #dcf1fe 0%, #eff9ff 58%, #e4fbf6 100%);
      border: 1px solid rgba(2, 132, 199, 0.12);
      display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 14px;
    }
    .stage-grid {
      position: absolute; inset: 0;
      background-image: linear-gradient(rgba(14,165,233,0.1) 1px, transparent 1px), linear-gradient(90deg, rgba(14,165,233,0.1) 1px, transparent 1px);
      background-size: 24px 24px;
    }
    .stage-bubble {
      position: absolute; border-radius: 999px;
      background: radial-gradient(circle at 34% 27%, rgba(255,255,255,0.88), rgba(125,211,252,0.34) 40%, rgba(14,116,144,0.16));
      border: 1px solid rgba(255,255,255,0.7);
      box-shadow: 0 8px 18px rgba(14,116,144,0.12);
    }
    .bubble-a { width: 38px; height: 38px; left: 26px; top: 24px; }
    .bubble-b { width: 24px; height: 24px; right: 34px; bottom: 26px; }
    .droplet-halo {
      position: relative; z-index: 2; flex: 0 0 auto;
      width: 106px; height: 106px; border-radius: 30px;
      display: grid; place-items: center;
      background: rgba(255,255,255,0.88);
      border: 1px solid rgba(2, 132, 199, 0.14);
      box-shadow: 0 14px 28px rgba(14, 116, 180, 0.14), inset 0 1px 0 #ffffff;
    }
    .hero-droplet { width: 82px; height: 82px; filter: drop-shadow(0 8px 14px rgba(14,116,180,0.22)); }
    .stage-chip {
      position: relative; z-index: 2;
      padding: 6px 13px; border-radius: 999px;
      background: rgba(255,255,255,0.92);
      border: 1px solid rgba(2,132,199,0.16);
      font-size: 14px; font-weight: 700; color: #0369a1;
    }
    .card-body { padding: 18px 8px 6px; }
    .card-top { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
    .needs-pill {
      padding: 6px 12px; border-radius: 999px;
      background: #e0f2fe; color: #0369a1;
      font-size: 12.5px; font-weight: 800; letter-spacing: 0.08em; text-transform: uppercase;
    }
    .branch-pill {
      font-size: 13.5px; font-weight: 650; color: #475569;
      background: #eef2f7; padding: 5px 10px; border-radius: 999px;
    }
    .card-body h2 {
      margin: 14px 0 0;
      font-size: 21px; line-height: 1.24; font-weight: 800; letter-spacing: -0.022em; color: #0f172a;
    }
    .proof-strip {
      margin-top: 14px; display: flex; align-items: center; gap: 8px; flex-wrap: wrap;
    }
    .vault-badge {
      display: inline-flex; align-items: center; gap: 6px;
      padding: 7px 11px; border-radius: 999px;
      background: #f1f5f9; border: 1px solid rgba(15,23,42,0.08);
      font-size: 13.5px; font-weight: 700; color: #334155;
    }
    .vault-badge svg { width: 15px; height: 15px; }
    .pass-badge {
      padding: 7px 11px; border-radius: 999px;
      background: #d1fae5; color: #047857;
      font-size: 13px; font-weight: 700;
    }
    .card-actions { margin-top: 16px; display: flex; gap: 10px; }
    .btn-approve, .btn-changes {
      height: 40px; padding: 0 16px; border-radius: 999px;
      display: inline-flex; align-items: center; justify-content: center;
      font-size: 14.5px; font-weight: 800; letter-spacing: -0.01em;
    }
    .btn-approve {
      flex: 1; color: #ffffff;
      background: linear-gradient(145deg, #0284c7, #0369a1);
      box-shadow: 0 8px 18px rgba(2,132,199,0.22);
    }
    .btn-changes {
      color: #334155; background: #eef2f7; border: 1px solid rgba(15,23,42,0.08);
    }
  `;
  return {
    width,
    height,
    css,
    body,
    outWidth: width,
    outHeight: height,
    transparent: false,
    format: 'png',
  };
}

function buildAssets(context) {
  const { iconSource, fonts, backdropData } = context;
  const assets = [];
  for (const mode of ['light', 'dark']) {
    assets.push({
      key: `hero-${mode}`,
      logical: 'hero',
      file: mode === 'light' ? 'hero.webp' : 'hero-dark.webp',
      make: () => heroTemplate(mode, iconSource, fonts),
    });
    for (const [key, label, icon, width] of BUTTONS) {
      assets.push({
        key: `button-${key}-${mode}`,
        logical: `button-${key}`,
        file: mode === 'light' ? `button-${key}.webp` : `button-${key}-dark.webp`,
        make: () => buttonTemplate(mode, key, label, icon, width, fonts),
      });
    }
    for (const [key, before, accent] of HEADINGS) {
      assets.push({
        key: `heading-${key}-${mode}`,
        logical: `heading-${key}`,
        file: mode === 'light' ? `heading-${key}.webp` : `heading-${key}-dark.webp`,
        make: () => headingTemplate(mode, key, before, accent, fonts),
      });
    }
  }
  assets.push(
    { key: 'showcase-chat-droplets', logical: 'showcase-chat-droplets', file: 'showcase-chat-droplets.webp', make: () => chatShowcase(iconSource, fonts, backdropData) },
    { key: 'showcase-needs-you', logical: 'showcase-needs-you', file: 'showcase-needs-you.webp', make: () => approvalShowcase(iconSource, fonts, backdropData) },
    { key: 'showcase-easy-access', logical: 'showcase-easy-access', file: 'showcase-easy-access.webp', make: () => accessShowcase(iconSource, fonts, backdropData) },
    { key: 'showcase-apps-providers', logical: 'showcase-apps-providers', file: 'showcase-apps-providers.webp', make: () => appsShowcase(iconSource, fonts, backdropData) },
    { key: 'use-cases', logical: 'use-cases', file: 'use-cases.webp', make: () => useCasesTemplate(fonts) },
    { key: 'social-preview', logical: 'social-preview', file: 'social-preview.png', format: 'png', make: () => socialPreviewTemplate(iconSource, fonts) },
  );
  return assets;
}

async function runFfmpegResize({ pngPath, outPath, width, height, codecArgs }) {
  const ffmpeg = await binaryPath('FFMPEG_PATH', '/usr/bin/ffmpeg', 'ffmpeg');
  const args = ['-hide_banner', '-loglevel', 'error', '-y', '-i', pngPath];
  if (width && height) args.push('-vf', `scale=${width}:${height}:flags=lanczos`);
  args.push(...codecArgs, outPath);
  await execFileAsync(ffmpeg, args);
}

async function encodeWebp({ pngPath, outPath, width, height, quality }) {
  await runFfmpegResize({
    pngPath,
    outPath,
    width,
    height,
    codecArgs: ['-c:v', 'libwebp', '-quality', String(quality), '-compression_level', '6', '-method', '6'],
  });
}

async function encodePng({ pngPath, outPath, width, height, transparent }) {
  await runFfmpegResize({
    pngPath,
    outPath,
    width,
    height,
    codecArgs: ['-map_metadata', '-1', '-pix_fmt', transparent ? 'rgba' : 'rgb24', '-c:v', 'png', '-compression_level', '9'],
  });
}

const PNG_CRC32_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n += 1) {
    let c = n;
    for (let k = 0; k < 8; k += 1) {
      c = (c & 1) ? (0xedb88320 ^ (c >>> 1)) : (c >>> 1);
    }
    table[n] = c >>> 0;
  }
  return table;
})();

function pngCrc32(buf) {
  let c = 0xffffffff;
  for (let i = 0; i < buf.length; i += 1) {
    c = PNG_CRC32_TABLE[(c ^ buf[i]) & 0xff] ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

async function inspectPng(filePath) {
  const buf = await fsp.readFile(filePath);
  if (buf.length < 33 || !buf.subarray(0, 8).equals(PNG_SIGNATURE)) {
    throw new Error(`invalid PNG signature: ${filePath}`);
  }
  let offset = 8;
  let width = 0;
  let height = 0;
  let sawIhdr = false;
  let sawIdat = false;
  let sawIend = false;

  while (offset < buf.length) {
    if (offset + 12 > buf.length) {
      throw new Error(`truncated PNG chunk header at byte ${offset}: ${filePath}`);
    }
    const chunkLength = buf.readUInt32BE(offset);
    const typeStart = offset + 4;
    const dataStart = offset + 8;
    const dataEnd = dataStart + chunkLength;
    const crcEnd = dataEnd + 4;
    if (chunkLength > 0x7fffffff || crcEnd > buf.length) {
      throw new Error(`truncated PNG chunk payload at byte ${offset}: ${filePath}`);
    }
    const chunkType = buf.subarray(typeStart, dataStart).toString('ascii');
    const expectedCrc = buf.readUInt32BE(dataEnd);
    const actualCrc = pngCrc32(buf.subarray(typeStart, dataEnd));
    if (actualCrc !== expectedCrc) {
      throw new Error(`PNG CRC mismatch in ${chunkType} chunk: ${filePath}`);
    }
    if (!sawIhdr) {
      if (chunkType !== 'IHDR' || chunkLength !== 13) {
        throw new Error(`first PNG chunk must be 13-byte IHDR, got ${chunkType} (${chunkLength}): ${filePath}`);
      }
      width = buf.readUInt32BE(dataStart);
      height = buf.readUInt32BE(dataStart + 4);
      if (width === 0 || height === 0) {
        throw new Error(`invalid PNG dimensions ${width}x${height}: ${filePath}`);
      }
      sawIhdr = true;
    } else if (chunkType === 'IHDR') {
      throw new Error(`duplicate PNG IHDR chunk: ${filePath}`);
    } else if (chunkType === 'IDAT') {
      sawIdat = true;
    } else if (chunkType === 'IEND') {
      if (chunkLength !== 0) {
        throw new Error(`PNG IEND chunk must be 0 bytes, got ${chunkLength}: ${filePath}`);
      }
      sawIend = true;
      offset = crcEnd;
      break;
    }
    offset = crcEnd;
  }

  if (!sawIhdr || !sawIdat || !sawIend || offset !== buf.length) {
    throw new Error(`incomplete or trailing data in PNG chunk stream: ${filePath}`);
  }

  const ffmpeg = await binaryPath('FFMPEG_PATH', '/usr/bin/ffmpeg', 'ffmpeg');
  await execFileAsync(ffmpeg, ['-v', 'error', '-xerror', '-i', filePath, '-f', 'null', '-']);

  return {
    width,
    height,
    bytes: buf.length,
  };
}

async function probeWebp(filePath) {
  const ffprobe = await binaryPath('FFPROBE_PATH', '/usr/bin/ffprobe', 'ffprobe');
  const { stdout } = await execFileAsync(ffprobe, [
    '-v', 'error', '-select_streams', 'v:0', '-show_entries', 'stream=width,height,pix_fmt', '-of', 'json', filePath,
  ]);
  const parsed = JSON.parse(stdout);
  const stream = parsed.streams?.[0] ?? {};
  const stat = await fsp.stat(filePath);
  return { width: stream.width, height: stream.height, pixFmt: stream.pix_fmt, bytes: stat.size };
}

/**
 * Pure read-only RIFF/WebP parser for animated WebP previews (ffprobe cannot decode
 * `libwebp_anim` streams). Verifies the RIFF container length, VP8X canvas dimensions
 * and animation flag, ANIM global header, and ANMF frame chunk boundaries.
 */
async function inspectAnimatedWebp(filePath) {
  const buf = await fsp.readFile(filePath);
  if (buf.length < 30 || buf.subarray(0, 4).toString('ascii') !== 'RIFF' || buf.subarray(8, 12).toString('ascii') !== 'WEBP') {
    throw new Error(`invalid WebP container header: ${filePath}`);
  }
  const riffSize = buf.readUInt32LE(4);
  if (riffSize + 8 !== buf.length) {
    throw new Error(`truncated or mismatched WebP RIFF length (${riffSize + 8} != ${buf.length}): ${filePath}`);
  }
  let offset = 12;
  let width = 0;
  let height = 0;
  let animated = false;
  let hasAlpha = false;
  let sawVp8x = false;
  let sawAnim = false;
  let frames = 0;
  let durationMs = 0;

  while (offset < buf.length) {
    if (offset + 8 > buf.length) {
      throw new Error(`truncated WebP chunk header at byte ${offset}: ${filePath}`);
    }
    const fourcc = buf.subarray(offset, offset + 4).toString('ascii');
    const chunkSize = buf.readUInt32LE(offset + 4);
    const dataStart = offset + 8;
    const dataEnd = dataStart + chunkSize;
    const topPaddedEnd = dataEnd + (chunkSize % 2);
    if (topPaddedEnd > buf.length) {
      throw new Error(`truncated WebP ${fourcc} chunk at byte ${offset}: ${filePath}`);
    }
    if (chunkSize % 2 === 1 && buf[dataEnd] !== 0) {
      throw new Error(`non-zero WebP ${fourcc} chunk padding byte at byte ${dataEnd}: ${filePath}`);
    }
    if (fourcc === 'VP8X') {
      if (offset !== 12 || sawVp8x) {
        throw new Error(`VP8X chunk must appear first and at most once: ${filePath}`);
      }
      if (chunkSize !== 10) {
        throw new Error(`unexpected VP8X chunk length ${chunkSize}: ${filePath}`);
      }
      const flags = buf[dataStart];
      animated = (flags & 0x02) !== 0;
      hasAlpha = (flags & 0x10) !== 0;
      width = 1 + buf.readUIntLE(dataStart + 4, 3);
      height = 1 + buf.readUIntLE(dataStart + 7, 3);
      sawVp8x = true;
    } else if (fourcc === 'ANIM') {
      if (!sawVp8x || sawAnim || frames > 0) {
        throw new Error(`ANIM chunk must appear once after VP8X and before ANMF: ${filePath}`);
      }
      if (chunkSize !== 6) {
        throw new Error(`invalid ANIM chunk length ${chunkSize}: ${filePath}`);
      }
      sawAnim = true;
    } else if (fourcc === 'ANMF') {
      if (!sawVp8x || !sawAnim) {
        throw new Error(`ANMF chunk appeared before VP8X and ANIM headers: ${filePath}`);
      }
      if (chunkSize < 16) {
        throw new Error(`invalid ANMF chunk length ${chunkSize}: ${filePath}`);
      }
      const frameX = buf.readUIntLE(dataStart, 3) * 2;
      const frameY = buf.readUIntLE(dataStart + 3, 3) * 2;
      const frameW = 1 + buf.readUIntLE(dataStart + 6, 3);
      const frameH = 1 + buf.readUIntLE(dataStart + 9, 3);
      if (frameX + frameW > width || frameY + frameH > height) {
        throw new Error(`ANMF frame ${frames} bounds (${frameX},${frameY} ${frameW}x${frameH}) exceed canvas ${width}x${height}: ${filePath}`);
      }
      let subOffset = dataStart + 16;
      let sawBitstream = false;
      let sawAlph = false;
      while (subOffset < dataEnd) {
        if (subOffset + 8 > dataEnd) {
          throw new Error(`truncated inner chunk header in ANMF frame ${frames} at byte ${subOffset}: ${filePath}`);
        }
        const subFourcc = buf.subarray(subOffset, subOffset + 4).toString('ascii');
        const subSize = buf.readUInt32LE(subOffset + 4);
        const subDataStart = subOffset + 8;
        const subDataEnd = subDataStart + subSize;
        if (subSize === 0 || subDataEnd > dataEnd) {
          throw new Error(`corrupt inner ${subFourcc} chunk length (${subSize}) in ANMF frame ${frames}: ${filePath}`);
        }
        if (subFourcc === 'ALPH') {
          if (sawAlph || sawBitstream) {
            throw new Error(`unexpected ALPH chunk order in ANMF frame ${frames}: ${filePath}`);
          }
          sawAlph = true;
        } else if (subFourcc === 'VP8 ' || subFourcc === 'VP8L') {
          if (sawBitstream) {
            throw new Error(`duplicate bitstream chunk ${subFourcc} in ANMF frame ${frames}: ${filePath}`);
          }
          if (sawAlph && subFourcc === 'VP8L') {
            throw new Error(`invalid ALPH chunk paired with lossless VP8L bitstream in ANMF frame ${frames}: ${filePath}`);
          }
          if (subFourcc === 'VP8L' && buf[subDataStart] !== 0x2f) {
            throw new Error(`invalid VP8L signature byte in ANMF frame ${frames}: ${filePath}`);
          }
          if (subFourcc === 'VP8 ' && (subSize < 10 || (buf[subDataStart] & 1) !== 0 || buf[subDataStart + 3] !== 0x9d || buf[subDataStart + 4] !== 0x01 || buf[subDataStart + 5] !== 0x2a)) {
            throw new Error(`invalid VP8 keyframe/bitstream header in ANMF frame ${frames}: ${filePath}`);
          }
          sawBitstream = true;
        } else {
          throw new Error(`unexpected inner chunk ${subFourcc} in ANMF frame ${frames}: ${filePath}`);
        }
        const paddedEnd = subDataEnd + (subSize % 2);
        if (paddedEnd > dataEnd) {
          throw new Error(`inner ${subFourcc} chunk padding missing or overruns ANMF frame ${frames}: ${filePath}`);
        }
        if (subSize % 2 === 1 && buf[subDataEnd] !== 0) {
          throw new Error(`non-zero inner ${subFourcc} chunk padding byte in ANMF frame ${frames}: ${filePath}`);
        }
        subOffset = paddedEnd;
      }
      if (!sawBitstream) {
        throw new Error(`ANMF frame ${frames} missing VP8/VP8L bitstream chunk: ${filePath}`);
      }
      frames += 1;
      durationMs += buf.readUIntLE(dataStart + 12, 3);
    }
    offset = topPaddedEnd;
  }

  if (!sawVp8x || !animated || !sawAnim || frames < MIN_LIVE_DEMO_FRAMES) {
    throw new Error(`expected an animated WebP with >= ${MIN_LIVE_DEMO_FRAMES} frames (sawVp8x=${sawVp8x}, animated=${animated}, sawAnim=${sawAnim}, frames=${frames}): ${filePath}`);
  }
  if (width < MIN_LIVE_DEMO_WIDTH || height < MIN_LIVE_DEMO_HEIGHT) {
    throw new Error(`unexpected animated WebP dimensions ${width}x${height} (minimum ${MIN_LIVE_DEMO_WIDTH}x${MIN_LIVE_DEMO_HEIGHT}): ${filePath}`);
  }
  return { width, height, frames, durationMs, hasAlpha, bytes: buf.length };
}

async function renderAsset(browser, asset, tempRoot) {
  const spec = asset.make();
  const forbiddenGlyph = `${spec.body}\n${spec.css}`.match(FORBIDDEN_TEMPLATE_GLYPH)?.[0];
  if (forbiddenGlyph) {
    throw new Error(`unverified icon glyph ${JSON.stringify(forbiddenGlyph)} in ${asset.file}; use an inline SVG instead`);
  }
  const context = await browser.newContext({
    viewport: { width: spec.width, height: spec.height },
    deviceScaleFactor: 2,
    colorScheme: 'light',
  });
  const page = await context.newPage();
  const html = documentHtml(spec);
  await page.setContent(html, { waitUntil: 'load' });
  const fontStatus = await page.evaluate(async () => {
    await Promise.all([
      document.fonts.load('800 32px "Plus Jakarta Sans"', 'Meet OpenSUI'),
      document.fonts.load('700 16px "JetBrains Mono"', 'PERSISTENT'),
    ]);
    await document.fonts.ready;
    return {
      plus: document.fonts.check('800 32px "Plus Jakarta Sans"', 'Meet OpenSUI'),
      mono: document.fonts.check('700 16px "JetBrains Mono"', 'PERSISTENT'),
      cjk: document.fonts.check('700 28px IPAPGothic', '水') || document.fonts.check('700 28px "WenQuanYi Zen Hei"', '水'),
    };
  });
  if (!fontStatus.plus || !fontStatus.mono) {
    await context.close();
    throw new Error(`required fonts did not load for ${asset.file}: ${JSON.stringify(fontStatus)}`);
  }
  if (!fontStatus.cjk) console.warn(`warning: CJK fallback was not detected for ${asset.file}; continuing because Latin assets embed their fonts`);
  const pngPath = path.join(tempRoot, `${asset.key}.png`);
  const outPath = path.join(OUT_DIR, asset.file);
  await page.screenshot({ path: pngPath, omitBackground: spec.transparent, animations: 'disabled' });
  await context.close();
  const format = spec.format ?? asset.format ?? 'webp';
  if (format === 'png') {
    await encodePng({ pngPath, outPath, width: spec.outWidth, height: spec.outHeight, transparent: spec.transparent });
    const pngInfo = await inspectPng(outPath);
    if (pngInfo.width !== spec.outWidth || pngInfo.height !== spec.outHeight || pngInfo.bytes < 500) {
      throw new Error(`invalid PNG output for ${asset.file}: ${JSON.stringify(pngInfo)}`);
    }
    return { file: asset.file, ...pngInfo };
  }
  await encodeWebp({ pngPath, outPath, width: spec.outWidth, height: spec.outHeight, quality: spec.quality });
  const probed = await probeWebp(outPath);
  if (!probed.width || !probed.height || probed.bytes < 500) {
    throw new Error(`invalid or empty WebP output for ${asset.file}: ${JSON.stringify(probed)}`);
  }
  if (spec.transparent && !probed.pixFmt?.includes('a')) {
    throw new Error(`missing alpha channel in transparent asset ${asset.file}: ${JSON.stringify(probed)}`);
  }
  return { file: asset.file, ...probed };
}

function inlineMarkdown(text) {
  let out = escapeHtml(text);
  out = out.replace(/`([^`]+)`/g, '<code>$1</code>');
  out = out.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
  out = out.replace(/\[([^\]]+)\]\(([^)]+)\)/g, (_match, label, href) => `<a href="${escapeHtml(href)}">${label}</a>`);
  return out;
}

function markdownToHtml(markdown) {
  const lines = markdown.split('\n');
  const html = [];
  let paragraph = [];
  let list = [];
  let inCode = false;
  let codeLang = '';
  let code = [];
  let inTable = false;
  let tableRows = [];
  const flushParagraph = () => {
    if (paragraph.length) {
      html.push(`<p>${paragraph.map(inlineMarkdown).join('<br />')}</p>`);
      paragraph = [];
    }
  };
  const flushList = () => {
    if (list.length) {
      html.push(`<ul>${list.map((item) => `<li>${inlineMarkdown(item)}</li>`).join('')}</ul>`);
      list = [];
    }
  };
  const flushTable = () => {
    if (!tableRows.length) return;
    const rows = tableRows.map((row) => row.split('|').slice(1, -1).map((cell) => cell.trim()));
    const bodyRows = rows.filter((row) => !row.every((cell) => /^:?-{3,}:?$/.test(cell)));
    html.push(`<table>${bodyRows.map((row, rowIndex) => `<tr>${row.map((cell) => `<td>${rowIndex === 0 ? `<strong>${inlineMarkdown(cell)}</strong>` : inlineMarkdown(cell)}</td>`).join('')}</tr>`).join('')}</table>`);
    tableRows = [];
    inTable = false;
  };
  const flushAll = () => { flushParagraph(); flushList(); flushTable(); };
  for (const line of lines) {
    if (inCode) {
      if (line.startsWith('```')) {
        html.push(`<pre class="code-block"><code>${escapeHtml(code.join('\n'))}</code></pre>`);
        inCode = false; code = []; codeLang = '';
      } else code.push(line);
      continue;
    }
    if (line.startsWith('```')) {
      flushAll(); inCode = true; codeLang = line.slice(3); continue;
    }
    if (line.trim().startsWith('|') && line.trim().endsWith('|')) {
      flushParagraph(); flushList(); inTable = true; tableRows.push(line.trim()); continue;
    }
    if (inTable) flushTable();
    if (!line.trim()) { flushAll(); continue; }
    if (line.trim().startsWith('<')) {
      flushAll(); html.push(line); continue;
    }
    const heading = /^(#{1,4})\s+(.+)$/.exec(line);
    if (heading) {
      flushAll();
      const level = heading[1].length;
      html.push(`<h${level}>${inlineMarkdown(heading[2])}</h${level}>`);
      continue;
    }
    const bullet = /^[-*]\s+(.+)$/.exec(line);
    if (bullet) { flushParagraph(); list.push(bullet[1]); continue; }
    if (/^>\s?/.test(line)) {
      flushAll(); html.push(`<blockquote>${inlineMarkdown(line.replace(/^>\s?/, ''))}</blockquote>`); continue;
    }
    paragraph.push(line);
  }
  flushAll();
  return html.join('\n');
}

function previewHtml(markdownHtml, mode) {
  const dark = mode === 'dark';
  return `<!doctype html><html><head><meta charset="utf-8" /><base href="${PREVIEW_BASE_HREF}" /><style>
    ${fontCss({ plus: PREVIEW_FONTS.plus, mono: PREVIEW_FONTS.mono })}
    * { box-sizing: border-box; }
    body { margin: 0; background: ${dark ? '#0d1117' : '#ffffff'}; color: ${dark ? '#e6edf3' : '#1f2328'}; font-family: 'Plus Jakarta Sans', -apple-system, BlinkMacSystemFont, 'Segoe UI', sans-serif; -webkit-font-smoothing: antialiased; }
    main { width: 1056px; margin: 0 auto; padding: 48px 48px 80px; font-size: 16px; line-height: 1.55; }
    img { max-width: 100%; height: auto; vertical-align: middle; }
    a { color: ${dark ? '#4493f8' : '#0969da'}; text-decoration: none; }
    h1, h2, h3 { line-height: 1.25; margin: 28px 0 16px; }
    p { margin: 0 0 16px; }
    ul { margin: 0 0 16px 24px; padding: 0; }
    li { margin: 5px 0; }
    code { font-family: 'JetBrains Mono', monospace; font-size: .86em; border-radius: 6px; padding: .18em .4em; background: ${dark ? 'rgba(110,118,129,.24)' : 'rgba(175,184,193,.2)'}; }
    pre.code-block { overflow-x: auto; padding: 16px; border-radius: 8px; background: ${dark ? '#161b22' : '#f6f8fa'}; border: 1px solid ${dark ? '#30363d' : '#d1d9e0'}; }
    pre.code-block code { padding: 0; background: transparent; font-size: 13px; line-height: 1.5; }
    table { border-collapse: collapse; width: 100%; margin: 16px 0; }
    td { border: 1px solid ${dark ? '#30363d' : '#d1d9e0'}; padding: 9px 13px; vertical-align: top; }
    a[href$='#gh-${dark ? 'light' : 'dark'}-mode-only'] { display: none; }
    details { margin: 0 0 14px; padding: 10px 0; border-bottom: 1px solid ${dark ? '#30363d' : '#d1d9e0'}; }
    summary { cursor: pointer; }
    blockquote { margin: 0 0 16px; padding: 0 1em; color: ${dark ? '#9198a1' : '#59636e'}; border-left: 4px solid ${dark ? '#3d444d' : '#d1d9e0'}; }
  </style></head><body><main>${markdownHtml}</main></body></html>`;
}

let PREVIEW_FONTS = { plus: '', mono: '' };

async function inlineLocalPreviewImages(html) {
  const cache = new Map();
  const dataUrl = async (target) => {
    if (!target || /^(https?:|data:|#)/.test(target)) return target;
    if (!cache.has(target)) {
      const filePath = path.join(ROOT, target.split('#')[0]);
      const ext = path.extname(filePath).slice(1).toLowerCase() || 'webp';
      const mime = ext === 'svg' ? 'image/svg+xml' : `image/${ext === 'jpg' ? 'jpeg' : ext}`;
      cache.set(target, `data:${mime};base64,${await readBase64(filePath)}`);
    }
    return cache.get(target);
  };
  let out = html;
  const matches = [...html.matchAll(/\b(src|srcset)="([^"]+)"/g)];
  for (const match of matches) {
    const [raw, attr, value] = match;
    if (/^(https?:|data:)/.test(value)) continue;
    const parts = value.split(',').map((part) => part.trim());
    const rewritten = [];
    for (const part of parts) {
      const [url, ...descriptor] = part.split(/\s+/);
      rewritten.push([await dataUrl(url), ...descriptor].join(' '));
    }
    out = out.replace(raw, `${attr}="${rewritten.join(', ')}"`);
  }
  return out;
}

async function renderReadmePreviews(browser, fonts) {
  PREVIEW_FONTS = fonts;
  const readme = await fsp.readFile(path.join(ROOT, 'README.md'), 'utf8');
  const htmlBody = await inlineLocalPreviewImages(markdownToHtml(readme));
  for (const mode of ['light', 'dark']) {
    const context = await browser.newContext({ viewport: { width: 1152, height: 1200 }, deviceScaleFactor: 1, colorScheme: mode });
    const page = await context.newPage();
    await page.setContent(previewHtml(htmlBody, mode), { waitUntil: 'load' });
    await page.evaluate(async () => { await document.fonts.ready; });
    await page.screenshot({ path: `/tmp/opensui-readme-preview-${mode}.png`, fullPage: true });
    await context.close();
  }
}

function extractMarkdownLinks(markdown) {
  const links = [];
  const regex = /!?\[([^\]]*)\]\(([^)\s]+)(?:\s+"[^"]*")?\)/g;
  for (const match of markdown.matchAll(regex)) {
    links.push({ text: match[1], target: match[2], image: match[0].startsWith('![') });
  }
  return links;
}

function extractHtmlImages(markdown) {
  const images = [];
  const regex = /<(?:img|source)\b[^>]*(?:src|srcset)="([^"]+)"/g;
  for (const match of markdown.matchAll(regex)) images.push(match[1]);
  return images;
}

function stripAnchorAndHash(target) {
  return target.split('#')[0];
}

async function validateReadme() {
  const errors = [];
  const readmePath = path.join(ROOT, 'README.md');
  const markdown = await fsp.readFile(readmePath, 'utf8');
  if (/[A-Za-z]:\\|\/home\/|\/Users\//.test(markdown)) errors.push('README.md contains an absolute local path');

  const imageTargets = new Set([...extractHtmlImages(markdown), ...extractMarkdownLinks(markdown).filter((link) => link.image).map((link) => link.target)]);
  for (const target of imageTargets) {
    if (/^https?:/.test(target) || target.startsWith('data:')) continue;
    const clean = stripAnchorAndHash(target);
    if (!clean) continue;
    const filePath = path.join(ROOT, clean);
    if (!await pathExists(filePath)) errors.push(`missing image target: ${target}`);
    else if (clean.endsWith('.webp')) {
      const bytes = (await fsp.stat(filePath)).size;
      if (bytes < 500) errors.push(`empty or suspiciously small WebP: ${target}`);
      const head = await fsp.readFile(filePath);
      if (!(head.length > 12 && head.subarray(0, 4).toString('ascii') === 'RIFF' && head.subarray(8, 12).toString('ascii') === 'WEBP')) {
        errors.push(`invalid WebP signature: ${target}`);
      }
    }
  }

  for (const link of extractMarkdownLinks(markdown)) {
    if (link.image || /^(https?:|mailto:|#)/.test(link.target)) continue;
    const clean = stripAnchorAndHash(link.target);
    if (!clean) continue;
    if (!await pathExists(path.join(ROOT, clean))) errors.push(`missing markdown link target: ${link.target}`);
  }

  const stack = [];
  const tagRegex = /<\/?(picture|details|summary|p|table|tr|td|source|img|a|strong|sub|br)\b[^>]*>/g;
  for (const match of markdown.matchAll(tagRegex)) {
    const raw = match[0];
    const tag = match[1];
    if (['img', 'source', 'br'].includes(tag) || raw.endsWith('/>')) continue;
    if (raw.startsWith('</')) {
      const open = stack.pop();
      if (open !== tag) errors.push(`HTML tag mismatch: expected </${open ?? 'none'}>, saw </${tag}>`);
    } else stack.push(tag);
  }
  if (stack.length) errors.push(`unclosed HTML tags: ${stack.join(', ')}`);

  const scriptsDir = path.join(ROOT, 'scripts', 'readme');
  for (const entry of await fsp.readdir(scriptsDir)) {
    if (!entry.endsWith('.mjs')) continue;
    const content = await fsp.readFile(path.join(scriptsDir, entry), 'utf8');
    if (/\/home\/|\/Users\//.test(content)) errors.push(`absolute local path leaked into scripts/readme/${entry}`);
    const forbiddenGlyph = content.match(FORBIDDEN_TEMPLATE_GLYPH)?.[0];
    if (forbiddenGlyph) errors.push(`unverified icon glyph ${JSON.stringify(forbiddenGlyph)} in scripts/readme/${entry}`);
  }

  let assetBytes = 0;
  let alphaAssets = 0;
  let liveDemo = null;
  if (await pathExists(OUT_DIR)) {
    for (const entry of (await fsp.readdir(OUT_DIR)).sort()) {
      if (!entry.endsWith('.webp')) continue;
      const fullPath = path.join(OUT_DIR, entry);
      if (entry === LIVE_DEMO_WEBP_FILE) {
        try {
          const info = await inspectAnimatedWebp(fullPath);
          if (info.bytes > MAX_LIVE_DEMO_WEBP_BYTES) {
            errors.push(`animated WebP docs/assets/readme/${entry} is ${(info.bytes / 1024 / 1024).toFixed(2)} MiB, over the ${(MAX_LIVE_DEMO_WEBP_BYTES / 1024 / 1024).toFixed(1)} MiB budget`);
          }
          liveDemo = info;
        } catch (error) {
          errors.push(error.message);
        }
        continue;
      }
      const probed = await probeWebp(fullPath);
      assetBytes += probed.bytes;
      if (probed.pixFmt?.includes('a')) alphaAssets += 1;
      else errors.push(`missing alpha channel: docs/assets/readme/${entry} (${probed.pixFmt ?? 'unknown pixel format'})`);
    }
  }
  if (assetBytes > MAX_README_ASSET_BYTES) {
    errors.push(`README WebP assets are ${(assetBytes / 1024 / 1024).toFixed(2)} MiB, over the 2.5 MB budget`);
  }
  if (!liveDemo) {
    errors.push(`missing animated live demo asset: docs/assets/readme/${LIVE_DEMO_WEBP_FILE}`);
  }

  const socialPreviewPath = path.join(OUT_DIR, 'social-preview.png');
  let socialPreview = null;
  if (!await pathExists(socialPreviewPath)) {
    errors.push('missing social preview asset: docs/assets/readme/social-preview.png');
  } else {
    try {
      const png = await inspectPng(socialPreviewPath);
      if (png.bytes < 1024) {
        errors.push(`empty or suspiciously small PNG: docs/assets/readme/social-preview.png (${png.bytes} bytes)`);
      }
      if (png.width !== SOCIAL_PREVIEW_WIDTH || png.height !== SOCIAL_PREVIEW_HEIGHT) {
        errors.push(`unexpected PNG dimensions for docs/assets/readme/social-preview.png: expected ${SOCIAL_PREVIEW_WIDTH}x${SOCIAL_PREVIEW_HEIGHT}, got ${png.width}x${png.height}`);
      }
      socialPreview = png;
    } catch (error) {
      errors.push(error.message);
    }
  }

  if (errors.length) throw new Error(`README validation failed:\n- ${errors.join('\n- ')}`);
  return { images: imageTargets.size, links: extractMarkdownLinks(markdown).length, assetBytes, alphaAssets, liveDemo, socialPreview };
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  if (options.help) { usage(); return; }

  const shouldRenderAssets = options.render || Boolean(options.only) || (!options.validate && !options.previewReadme);

  if (options.list) {
    for (const asset of buildAssets({})) console.log(`${asset.key}\t${asset.file}`);
    return;
  }

  const results = [];
  if (shouldRenderAssets || options.previewReadme) {
    for (const [key, file] of Object.entries(FONT_FILES)) {
      if (!await pathExists(file)) throw new Error(`missing ${key} font at ${file}; run pnpm --dir apps/web-ui install --frozen-lockfile`);
    }
    if (!await pathExists(BACKDROP_PATH)) throw new Error('missing scripts/readme/assets/backdrop-mist-collage.webp');

    const [plus, mono, backdropData, rawIcon] = await Promise.all([
      readBase64(FONT_FILES.plus),
      readBase64(FONT_FILES.mono),
      readBase64(BACKDROP_PATH),
      fsp.readFile(path.join(ROOT, 'apps', 'web-ui', 'public', 'icon.svg'), 'utf8'),
    ]);
    const contextData = { fonts: { plus, mono }, backdropData, iconSource: stripIconBackground(rawIcon) };
    const assets = buildAssets(contextData);

    if (shouldRenderAssets) await fsp.mkdir(OUT_DIR, { recursive: true });
    const chromiumPath = await discoverChromium();
    const chromium = loadChromium();
    const browser = await chromium.launch({
      executablePath: chromiumPath,
      headless: true,
      args: ['--disable-dev-shm-usage', '--font-render-hinting=none'],
    });
    const tempRoot = await fsp.mkdtemp(path.join(os.tmpdir(), 'opensui-readme-render-'));
    try {
      let selected = assets;
      if (options.only) {
        selected = assets.filter((asset) => asset.key === options.only || asset.logical === options.only || asset.file === options.only);
        if (!selected.length) throw new Error(`unknown renderer target '${options.only}'; use --list`);
      }
      if (shouldRenderAssets) {
        for (const asset of selected) results.push(await renderAsset(browser, asset, tempRoot));
      }
      if (options.previewReadme) await renderReadmePreviews(browser, contextData.fonts);
    } finally {
      await browser.close();
      await fsp.rm(tempRoot, { recursive: true, force: true });
    }
  }

  if (options.validate) {
    const validation = await validateReadme();
    const liveDemoSummary = validation.liveDemo
      ? `, live-demo.webp ${validation.liveDemo.width}x${validation.liveDemo.height} (${validation.liveDemo.frames} frames, ${(validation.liveDemo.durationMs / 1000).toFixed(1)}s, ${(validation.liveDemo.bytes / 1024 / 1024).toFixed(2)} MiB)`
      : '';
    const socialSummary = validation.socialPreview
      ? `, social-preview.png ${validation.socialPreview.width}x${validation.socialPreview.height} (${(validation.socialPreview.bytes / 1024).toFixed(1)} KiB)`
      : '';
    console.log(`README validation passed (${validation.images} images, ${validation.links} markdown links, ${validation.alphaAssets} alpha WebP assets, ${(validation.assetBytes / 1024).toFixed(1)} KiB${liveDemoSummary}${socialSummary}).`);
  }

  if (results.length) {
    const total = results.reduce((sum, item) => sum + item.bytes, 0);
    for (const item of results) console.log(`${item.file}\t${item.width}×${item.height}\t${(item.bytes / 1024).toFixed(1)} KiB`);
    console.log(`rendered ${results.length} assets, ${(total / 1024).toFixed(1)} KiB in docs/assets/readme`);
  }
  if (options.previewReadme) console.log('README previews written to /tmp/opensui-readme-preview-light.png and /tmp/opensui-readme-preview-dark.png');
}

main().catch((error) => {
  console.error(error.stack || error.message || error);
  process.exitCode = 1;
});

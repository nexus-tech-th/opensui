import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const desktopRoot = path.resolve(scriptDir, '..');
const srcTauri = path.join(desktopRoot, 'src-tauri');
const configPath = path.join(srcTauri, 'tauri.conf.json');
const sidecarConfigPath = path.join(srcTauri, 'tauri.sidecar.conf.json');
const capabilityPath = path.join(srcTauri, 'capabilities', 'default.json');
const packagePath = path.join(desktopRoot, 'package.json');

const errors = [];
const notes = [];

function fail(message) {
  errors.push(message);
}

function note(message) {
  notes.push(message);
}

function readJson(file) {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8'));
  } catch (error) {
    fail(`${path.relative(desktopRoot, file)} is not valid JSON: ${error.message}`);
    return null;
  }
}

function expectEqual(actual, expected, label) {
  if (actual !== expected) {
    fail(`${label}: expected ${JSON.stringify(expected)}, received ${JSON.stringify(actual)}`);
  }
}

function expectType(value, type, label) {
  if (typeof value !== type) {
    fail(`${label}: expected type ${type}, received ${typeof value}`);
  }
}

const config = readJson(configPath);
const sidecarConfig = readJson(sidecarConfigPath);
const capability = readJson(capabilityPath);
const desktopPackage = readJson(packagePath);

async function schemaValidate() {
  if (!config) return { validateCapability: null };
  try {
    const require = createRequire(import.meta.url);
    const [{ default: Ajv }, { default: addFormats }] = await Promise.all([
      import('ajv'),
      import('ajv-formats'),
    ]);
    const schemaPath = require.resolve('@tauri-apps/cli/config.schema.json');
    const schema = JSON.parse(fs.readFileSync(schemaPath, 'utf8'));
    const ajv = new Ajv({ allErrors: true, strict: false, validateSchema: false, unicodeRegExp: false });
    addFormats(ajv);
    ajv.addFormat('uint8', { type: 'number', validate: (value) => Number.isInteger(value) && value >= 0 && value <= 255 });
    ajv.addFormat('uint32', { type: 'number', validate: (value) => Number.isInteger(value) && value >= 0 && value <= 4294967295 });
    const validateConfig = ajv.compile(schema);
    if (!validateConfig(config)) {
      for (const issue of validateConfig.errors ?? []) {
        fail(`tauri.conf.json schema violation at ${issue.instancePath || '/'}: ${issue.message}`);
      }
    } else {
      note(`tauri.conf.json validates against ${schema.$id}`);
    }

    if (sidecarConfig) {
      const mergedSidecarConfig = {
        ...config,
        ...sidecarConfig,
        bundle: {
          ...(config.bundle ?? {}),
          ...(sidecarConfig.bundle ?? {}),
        },
      };
      if (!validateConfig(mergedSidecarConfig)) {
        for (const issue of validateConfig.errors ?? []) {
          fail(`tauri.sidecar.conf.json merged schema violation at ${issue.instancePath || '/'}: ${issue.message}`);
        }
      } else {
        note('tauri.conf.json + tauri.sidecar.conf.json validates against the Tauri v2 schema');
      }
    }

    let validateCapability = null;
    if (capability) {
      validateCapability = ajv.compile({ $ref: `${schema.$id}#/definitions/Capability` });
      if (!validateCapability(capability)) {
        for (const issue of validateCapability.errors ?? []) {
          fail(`capabilities/default.json schema violation at ${issue.instancePath || '/'}: ${issue.message}`);
        }
      } else {
        note('capabilities/default.json validates against the Tauri v2 Capability schema');
      }
    }
    return { validateCapability };
  } catch (error) {
    fail(`Unable to load the pinned Tauri schema validator; run \`pnpm install\` in apps/desktop first (${error.message})`);
    return { validateCapability: null };
  }
}

function validateDesktopContract() {
  if (!config) return;
  expectEqual(config.productName, 'OpenSUI', 'productName');
  expectEqual(config.identifier, 'dev.opensui.desktop', 'identifier');
  expectType(desktopPackage?.version, 'string', 'package.json version');
  if (typeof desktopPackage?.version === 'string') {
    expectEqual(config.version, desktopPackage.version, 'version');
  }

  expectEqual(config.build?.beforeDevCommand, 'pnpm --dir ../web-ui dev', 'build.beforeDevCommand');
  expectEqual(config.build?.devUrl, 'http://127.0.0.1:5173', 'build.devUrl');
  expectEqual(config.build?.beforeBuildCommand, 'pnpm --dir ../web-ui build', 'build.beforeBuildCommand');
  expectEqual(config.build?.frontendDist, '../../web-ui/dist', 'build.frontendDist');

  const windows = config.app?.windows;
  if (!Array.isArray(windows)) {
    fail('app.windows must be an array');
    return;
  }
  const byLabel = new Map(windows.map((window) => [window.label, window]));
  const main = byLabel.get('main');
  const deskPet = byLabel.get('desk-pet');
  if (!main) fail('missing required window label "main"');
  if (!deskPet) fail('missing required window label "desk-pet"');

  if (main) {
    expectEqual(main.title, 'OpenSUI (水) — Your Autonomous AI Team', 'main.title');
    expectEqual(main.width, 1280, 'main.width');
    expectEqual(main.height, 840, 'main.height');
    expectEqual(main.minWidth, 960, 'main.minWidth');
    expectEqual(main.minHeight, 640, 'main.minHeight');
  }

  if (deskPet) {
    expectEqual(deskPet.width, 180, 'desk-pet.width');
    expectEqual(deskPet.height, 180, 'desk-pet.height');
    expectEqual(deskPet.decorations, false, 'desk-pet.decorations');
    expectEqual(deskPet.transparent, true, 'desk-pet.transparent');
    expectEqual(deskPet.alwaysOnTop, true, 'desk-pet.alwaysOnTop');
    expectEqual(deskPet.resizable, false, 'desk-pet.resizable');
    expectEqual(deskPet.skipTaskbar, true, 'desk-pet.skipTaskbar');
    expectEqual(deskPet.visible, false, 'desk-pet.visible');
    expectEqual(deskPet.url, 'index.html?mode=desk-pet', 'desk-pet.url');
  }

  const csp = config.app?.security?.csp;
  expectType(csp, 'string', 'app.security.csp');
  if (typeof csp === 'string') {
    for (const required of ['http://127.0.0.1:4310', 'ws://127.0.0.1:4310', 'http://127.0.0.1:5173', 'ws://127.0.0.1:5173', 'ipc:', 'http://ipc.localhost']) {
      if (!csp.includes(required)) fail(`app.security.csp does not allow required daemon/IPC source ${required}`);
    }
    const connect = csp.split(';').find((rule) => rule.trim().startsWith('connect-src '));
    if (!connect || /https:|github\.com|githubusercontent\.com|\*/i.test(connect)) {
      fail('keep release traffic in Rust and connect-src limited to local daemon and IPC sources');
    }
  }

  if (config.bundle?.externalBin !== undefined && config.bundle?.externalBin !== null) {
    fail('tauri.conf.json must not set bundle.externalBin so CI cargo check succeeds without prebuilt binaries; use tauri.sidecar.conf.json instead');
  }
  if (sidecarConfig) {
    const externalBin = sidecarConfig.bundle?.externalBin;
    if (!Array.isArray(externalBin) || externalBin.length !== 1 || externalBin[0] !== 'binaries/opensui') {
      fail('tauri.sidecar.conf.json bundle.externalBin must be exactly ["binaries/opensui"]');
    }
  }
}

function validateCapabilityContract() {
  if (!capability) return;
  expectType(capability.identifier, 'string', 'capability.identifier');
  if (!Array.isArray(capability.windows) || capability.windows.length === 0) {
    fail('capability.windows must be a non-empty array');
  } else {
    for (const label of ['main', 'desk-pet']) {
      if (!capability.windows.includes(label)) fail(`capability.windows does not include ${label}`);
    }
  }
  if (!Array.isArray(capability.permissions)) {
    fail('capability.permissions must be an array');
  } else {
    for (const entry of capability.permissions) {
      const permission = typeof entry === 'string' ? entry : entry?.identifier;
      if (typeof permission !== 'string') continue;
      if (permission.startsWith('updater:') || permission === 'process:allow-restart') {
        fail(`desktop_update must remain the only way to update and restart from the UI, found ${permission}`);
      }
      if (permission === 'core:default' || permission.endsWith(':default') || permission.includes('*')) {
        fail(`over-broad capability permission ${permission}`);
      }
    }
    for (const required of ['core:event:allow-listen', 'core:event:allow-unlisten']) {
      if (!capability.permissions.includes(required)) fail(`missing least-privilege permission ${required}`);
    }
  }
  if (capability.remote) {
    fail('capability.remote must remain unset; remote web content must not receive desktop IPC privileges');
  }
}

function pngInfo(iconPath) {
  const bytes = fs.readFileSync(iconPath);
  const pngMagic = bytes.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));
  if (!pngMagic || bytes.length < 33 || bytes.toString('ascii', 12, 16) !== 'IHDR') {
    return null;
  }
  return {
    bytes,
    width: bytes.readUInt32BE(16),
    height: bytes.readUInt32BE(20),
    bitDepth: bytes[24],
    colorType: bytes[25],
    interlace: bytes[28],
  };
}

function validatePngIcon(relativeIcon, expectedSize) {
  const iconPath = path.join(srcTauri, relativeIcon);
  if (!fs.existsSync(iconPath)) {
    fail(`required bundle icon ${relativeIcon} does not exist`);
    return;
  }
  const info = pngInfo(iconPath);
  if (!info) {
    fail(`bundle icon ${relativeIcon} is not a valid PNG with an IHDR chunk`);
    return;
  }
  if (info.width !== expectedSize || info.height !== expectedSize) {
    fail(`bundle icon ${relativeIcon} must be ${expectedSize}x${expectedSize}px (received ${info.width}x${info.height})`);
  }
  if (info.bitDepth !== 8 || info.colorType !== 6 || info.interlace !== 0) {
    fail(`bundle icon ${relativeIcon} must be non-interlaced 8-bit RGBA PNG`);
  }
}

function validateIcoIcon(relativeIcon) {
  const iconPath = path.join(srcTauri, relativeIcon);
  if (!fs.existsSync(iconPath)) {
    fail(`required bundle icon ${relativeIcon} does not exist`);
    return;
  }
  const bytes = fs.readFileSync(iconPath);
  if (bytes.length < 6 || bytes.readUInt16LE(0) !== 0 || bytes.readUInt16LE(2) !== 1) {
    fail(`bundle icon ${relativeIcon} does not have a valid ICO header`);
    return;
  }
  const count = bytes.readUInt16LE(4);
  if (count === 0 || bytes.length < 6 + count * 16) {
    fail(`bundle icon ${relativeIcon} has an invalid ICO directory`);
    return;
  }
  const sizes = new Set();
  for (let index = 0; index < count; index += 1) {
    const entry = 6 + index * 16;
    const width = bytes[entry] === 0 ? 256 : bytes[entry];
    const height = bytes[entry + 1] === 0 ? 256 : bytes[entry + 1];
    const payloadLength = bytes.readUInt32LE(entry + 8);
    const payloadOffset = bytes.readUInt32LE(entry + 12);
    if (width !== height) {
      fail(`ICO entry ${index} is not square (${width}x${height})`);
      continue;
    }
    if (payloadOffset + payloadLength > bytes.length || payloadLength < 8) {
      fail(`ICO entry ${index} points outside the icon payload`);
      continue;
    }
    const payload = bytes.subarray(payloadOffset, payloadOffset + payloadLength);
    const isPng = payload.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));
    const isBmp = payload.length >= 4 && payload.readUInt32LE(0) === 40;
    if (!isPng && !isBmp) {
      fail(`ICO entry ${index} is neither PNG-compressed nor a BMP DIB image`);
      continue;
    }
    if (isPng) {
      const pngWidth = payload.readUInt32BE(16);
      const pngHeight = payload.readUInt32BE(20);
      if (pngWidth !== width || pngHeight !== height) {
        fail(`ICO entry ${index} directory size ${width}x${height} does not match PNG size ${pngWidth}x${pngHeight}`);
        continue;
      }
    }
    sizes.add(width);
  }
  for (const required of [16, 32, 48, 256]) {
    if (!sizes.has(required)) fail(`icon.ico is missing required ${required}x${required} image`);
  }
}

function validateIcons() {
  if (!config) return;
  const svgPath = path.join(srcTauri, 'icons', 'icon.svg');
  if (!fs.existsSync(svgPath)) {
    fail('missing icons/icon.svg');
  } else {
    const svg = fs.readFileSync(svgPath, 'utf8');
    if (!svg.includes('<svg') || !svg.includes('viewBox=')) fail('icons/icon.svg is not a well-formed SVG image');
    if (/<script\b|\son[a-z]+\s*=/i.test(svg)) fail('icons/icon.svg must not contain scripts or event handlers');
  }

  const icons = config.bundle?.icon;
  if (!Array.isArray(icons) || icons.length === 0) {
    fail('bundle.icon must contain the generated PNG and ICO icon paths');
    return;
  }
  const requiredPngs = new Map([
    ['icons/32x32.png', 32],
    ['icons/128x128.png', 128],
    ['icons/128x128@2x.png', 256],
  ]);
  for (const [relativeIcon, size] of requiredPngs) {
    if (!icons.includes(relativeIcon)) fail(`bundle.icon does not include ${relativeIcon}`);
    validatePngIcon(relativeIcon, size);
  }
  if (!icons.includes('icons/icon.ico')) fail('bundle.icon does not include icons/icon.ico');
  validateIcoIcon('icons/icon.ico');

  for (const relativeIcon of icons) {
    if (!requiredPngs.has(relativeIcon) && relativeIcon !== 'icons/icon.ico') {
      fail(`unexpected bundle icon ${relativeIcon}; use only generated 32/128/256 PNG icons and icon.ico`);
    }
  }
}

function validateWebUiDistPath() {
  if (!config) return;
  const legacyShim = path.join(desktopRoot, 'web-ui');
  if (fs.existsSync(legacyShim)) {
    fail('apps/desktop/web-ui must be removed; frontendDist now uses the cross-platform ../../web-ui/dist path');
  }

  const webUiRoot = path.resolve(desktopRoot, '..', 'web-ui');
  if (!fs.existsSync(path.join(webUiRoot, 'package.json'))) {
    fail('apps/web-ui/package.json is missing; the desktop wrapper cannot start the Vite frontend');
  }
  const resolvedDist = path.resolve(srcTauri, config.build.frontendDist);
  const expectedDist = path.join(webUiRoot, 'dist');
  if (resolvedDist !== expectedDist) {
    fail(`frontendDist resolves to ${resolvedDist}, expected ${expectedDist}`);
  } else {
    note('frontendDist uses the cross-platform ../../web-ui/dist path directly from src-tauri');
  }
}

validateDesktopContract();
validateCapabilityContract();
validateIcons();
validateWebUiDistPath();
await schemaValidate();

for (const message of notes) console.log(`ok: ${message}`);
if (errors.length > 0) {
  for (const message of errors) console.error(`error: ${message}`);
  console.error(`OpenSUI desktop configuration check failed with ${errors.length} error(s).`);
  process.exit(1);
}
console.log('OpenSUI desktop configuration check passed.');

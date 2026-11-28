import fs from 'node:fs';
import path from 'node:path';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const desktopRoot = path.resolve(scriptDir, '..');
const srcTauri = path.join(desktopRoot, 'src-tauri');
const configPath = path.join(srcTauri, 'tauri.conf.json');
const capabilityPath = path.join(srcTauri, 'capabilities', 'default.json');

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
const capability = readJson(capabilityPath);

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
  expectEqual(config.version, '0.1.0', 'version');

  expectEqual(config.build?.beforeDevCommand, 'pnpm --dir ../web-ui dev', 'build.beforeDevCommand');
  expectEqual(config.build?.devUrl, 'http://localhost:5173', 'build.devUrl');
  expectEqual(config.build?.beforeBuildCommand, 'pnpm --dir ../web-ui build', 'build.beforeBuildCommand');
  expectEqual(config.build?.frontendDist, '../web-ui/dist', 'build.frontendDist');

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
    for (const required of ['http://127.0.0.1:4310', 'ws://127.0.0.1:4310', 'ipc:', 'http://ipc.localhost']) {
      if (!csp.includes(required)) fail(`app.security.csp does not allow required daemon/IPC source ${required}`);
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
    for (const permission of capability.permissions) {
      if (typeof permission !== 'string') continue;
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
    fail('bundle.icon must contain at least one icon path');
    return;
  }
  for (const relativeIcon of icons) {
    const iconPath = path.join(srcTauri, relativeIcon);
    if (!fs.existsSync(iconPath)) {
      fail(`bundle icon ${relativeIcon} does not exist`);
      continue;
    }
    if (relativeIcon.endsWith('.png')) {
      const bytes = fs.readFileSync(iconPath);
      const pngMagic = bytes.subarray(0, 8).equals(Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]));
      if (!pngMagic || bytes.length < 33) {
        fail(`bundle icon ${relativeIcon} is not a valid PNG`);
        continue;
      }
      const width = bytes.readUInt32BE(16);
      const height = bytes.readUInt32BE(20);
      if (width !== height || width < 128) {
        fail(`bundle icon ${relativeIcon} must be square and at least 128px (received ${width}x${height})`);
      }
    }
  }
}

function validateWebUiPathShim() {
  if (!config) return;
  const shim = path.join(desktopRoot, 'web-ui');
  const expectedTarget = path.resolve(desktopRoot, '..', 'web-ui');
  if (!fs.existsSync(shim)) {
    fail('missing apps/desktop/web-ui symlink required by the intentionally stable ../web-ui Tauri paths');
    return;
  }
  try {
    const stat = fs.lstatSync(shim);
    if (!stat.isSymbolicLink()) {
      fail('apps/desktop/web-ui must be a symlink to ../web-ui');
    } else {
      const target = path.resolve(desktopRoot, fs.readlinkSync(shim));
      if (target !== expectedTarget) {
        fail(`apps/desktop/web-ui points to ${target}, expected ${expectedTarget}`);
      }
    }
    if (!fs.existsSync(path.join(expectedTarget, 'package.json'))) {
      fail('apps/web-ui/package.json is missing; the desktop wrapper cannot start the Vite frontend');
    }
    const resolvedDist = path.resolve(srcTauri, config.build.frontendDist);
    const expectedDist = path.join(shim, 'dist');
    if (resolvedDist !== expectedDist) {
      fail(`frontendDist resolves to ${resolvedDist}, expected ${expectedDist}`);
    }
    note('frontendDist path shim resolves through apps/desktop/web-ui to apps/web-ui/dist after the web UI build');
  } catch (error) {
    fail(`unable to validate apps/desktop/web-ui symlink: ${error.message}`);
  }
}

validateDesktopContract();
validateCapabilityContract();
validateIcons();
validateWebUiPathShim();
await schemaValidate();

for (const message of notes) console.log(`ok: ${message}`);
if (errors.length > 0) {
  for (const message of errors) console.error(`error: ${message}`);
  console.error(`OpenSUI desktop configuration check failed with ${errors.length} error(s).`);
  process.exit(1);
}
console.log('OpenSUI desktop configuration check passed.');

#!/usr/bin/env node
import { spawnSync } from 'node:child_process';
import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const DEFAULT_SOURCE_ROOT = path.resolve(SCRIPT_DIR, '../packaging/mcp-stdio');
const DEFAULT_ROOT = '/usr/local/lib/opensui/mcp';
const REGISTRY = 'https://registry.npmjs.org';

function fail(message) {
  throw new Error(message);
}

function warn(message) {
  console.error(`warning: ${message}`);
}

function usage() {
  console.log(`Usage: sh scripts/provision-mcp-stdio.sh [options]

Provision OpenSUI's pinned stdio MCP npm runtimes exactly once. Package scripts are
never executed; npm ci verifies the committed transitive lockfile integrity.

Options:
  --app SLUG       Provision/check one app (repeatable); default: all four
  --root DIR       Installation root (default: ${DEFAULT_ROOT})
  --check          Validate installed artifacts and daemon-host prerequisites only
  --force          Move aside an invalid existing version directory before reinstalling
  --dry-run        Print the plan without changing the host
  --validate-sources
                   Validate committed package manifests and lockfiles, then exit
  --help           Show this help

Typical operator use from a repository checkout on the Linux OpenSUI daemon host:
  sudo sh scripts/provision-mcp-stdio.sh
  sudo sh scripts/provision-mcp-stdio.sh --check
`);
}

function parseArgs(argv) {
  const out = { apps: [], root: DEFAULT_ROOT, check: false, force: false, dryRun: false, validateSources: false };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === '--app') out.apps.push(argv[++index] ?? fail('--app requires a slug'));
    else if (arg.startsWith('--app=')) out.apps.push(arg.slice('--app='.length));
    else if (arg === '--root') out.root = argv[++index] ?? fail('--root requires a directory');
    else if (arg.startsWith('--root=')) out.root = arg.slice('--root='.length);
    else if (arg === '--check') out.check = true;
    else if (arg === '--force') out.force = true;
    else if (arg === '--dry-run') out.dryRun = true;
    else if (arg === '--validate-sources') out.validateSources = true;
    else if (arg === '--help' || arg === '-h') { usage(); process.exit(0); }
    else fail(`unknown argument: ${arg}`);
  }
  if (!path.isAbsolute(out.root)) fail('--root must be an absolute path');
  if (out.check && out.force) fail('--check cannot be combined with --force');
  if (out.check && out.dryRun) fail('--check cannot be combined with --dry-run');
  return out;
}

function parseVersion(value) {
  const match = /^v?(\d+)\.(\d+)\.(\d+)/.exec(value);
  if (!match) return null;
  return match.slice(1).map(Number);
}

function compareVersions(left, right) {
  for (let index = 0; index < 3; index += 1) {
    if (left[index] !== right[index]) return left[index] - right[index];
  }
  return 0;
}

function requireNode(minimum) {
  const actual = parseVersion(process.version);
  const required = parseVersion(minimum);
  if (!actual || !required || compareVersions(actual, required) < 0) {
    fail(`Node.js ${minimum} or newer is required for provisioning and runtime execution; current interpreter is ${process.version}`);
  }
}

function readJson(file, label) {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8'));
  } catch (error) {
    fail(`cannot read ${label} at ${file}: ${error.message}`);
  }
}

function validRelativePath(value) {
  return typeof value === 'string' && value.length > 0 && !path.posix.isAbsolute(value)
    && !value.split('/').some((part) => part === '' || part === '.' || part === '..');
}

function validateManifestShape(manifest) {
  if (manifest?.schemaVersion !== 1) fail('apps.json schemaVersion must be 1');
  if (!/^\d+\.\d+\.\d+$/.test(manifest.minimumNodeVersion ?? '')) fail('apps.json minimumNodeVersion must be semver x.y.z');
  if (!Array.isArray(manifest.applications) || manifest.applications.length === 0) fail('apps.json must list applications');
  const slugs = new Set();
  for (const app of manifest.applications) {
    if (!/^[a-z0-9][a-z0-9-]*$/.test(app.slug ?? '')) fail(`invalid application slug in manifest: ${app.slug}`);
    if (slugs.has(app.slug)) fail(`duplicate application slug in manifest: ${app.slug}`);
    slugs.add(app.slug);
    if (!/^(@[a-z0-9][a-z0-9._-]*\/)?[a-z0-9][a-z0-9._-]*$/.test(app.npmPackage ?? '')) fail(`${app.slug}: invalid npm package name`);
    if (!/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)*$/.test(app.version ?? '')) fail(`${app.slug}: version must be an exact semver pin`);
    if (!/^[a-z0-9][a-z0-9._-]*$/.test(app.binName ?? '')) fail(`${app.slug}: invalid npm bin name`);
    if (!validRelativePath(app.binPath)) fail(`${app.slug}: binPath must be a safe relative path`);
  }
}

function loadManifest(sourceRoot) {
  const manifest = readJson(path.join(sourceRoot, 'apps.json'), 'provisioning manifest');
  validateManifestShape(manifest);
  return manifest;
}

function packageLocation(npmPackage) {
  return path.posix.join('node_modules', ...npmPackage.split('/'));
}

function installDir(root, app) {
  return path.join(root, app.slug, app.version);
}

function executablePath(root, app) {
  return path.join(installDir(root, app), packageLocation(app.npmPackage), ...app.binPath.split('/'));
}

function sourceAppDir(sourceRoot, app) {
  return path.join(sourceRoot, app.slug);
}

function sha256File(file) {
  return crypto.createHash('sha256').update(fs.readFileSync(file)).digest('hex');
}

function validateSourceLock(sourceRoot, app) {
  const dir = sourceAppDir(sourceRoot, app);
  const packageJson = readJson(path.join(dir, 'package.json'), `${app.slug} package.json`);
  const lock = readJson(path.join(dir, 'package-lock.json'), `${app.slug} package-lock.json`);
  const problems = [];
  if (packageJson.dependencies?.[app.npmPackage] !== app.version) {
    problems.push(`package.json dependency for ${app.npmPackage} is not exactly ${app.version}`);
  }
  if (lock.lockfileVersion !== 3) problems.push('package-lock.json must use lockfileVersion 3');
  if (lock.packages?.['']?.dependencies?.[app.npmPackage] !== app.version) {
    problems.push(`lock root dependency for ${app.npmPackage} is not exactly ${app.version}`);
  }
  const targetLocation = packageLocation(app.npmPackage);
  const target = lock.packages?.[targetLocation];
  if (!target) {
    problems.push(`lock is missing ${targetLocation}`);
  } else {
    if (target.version !== app.version) problems.push(`lock target version is ${target.version}, expected ${app.version}`);
    if (target.bin?.[app.binName] !== app.binPath) {
      problems.push(`lock bin ${app.binName} is ${target.bin?.[app.binName]}, expected ${app.binPath}`);
    }
  }
  for (const [location, metadata] of Object.entries(lock.packages ?? {})) {
    if (!location) continue;
    if (!metadata.resolved || !metadata.integrity) {
      problems.push(`lock entry ${location} lacks registry resolved/integrity metadata`);
    }
  }
  return { problems, lockHash: sha256File(path.join(dir, 'package-lock.json')) };
}

function validateSources(sourceRoot, apps) {
  const failures = [];
  for (const app of apps) {
    const { problems } = validateSourceLock(sourceRoot, app);
    if (problems.length) failures.push(`${app.slug}: ${problems.join('; ')}`);
  }
  return failures;
}

function isExecutable(file) {
  try {
    fs.accessSync(file, fs.constants.X_OK);
    return fs.statSync(file).isFile();
  } catch {
    return false;
  }
}

function validateInstalled(root, app, expectedLockHash, dir = installDir(root, app)) {
  const problems = [];
  const executable = path.join(dir, packageLocation(app.npmPackage), app.binPath);
  if (!fs.existsSync(dir)) {
    return [`missing provisioned directory ${dir}`];
  }
  if (!isExecutable(executable)) problems.push(`missing executable npm bin ${executable}`);
  const packageJsonFile = path.join(dir, packageLocation(app.npmPackage), 'package.json');
  if (!fs.existsSync(packageJsonFile)) {
    problems.push(`missing installed package metadata ${packageJsonFile}`);
  } else {
    const installed = readJson(packageJsonFile, `${app.slug} installed package metadata`);
    if (installed.name !== app.npmPackage || installed.version !== app.version) {
      problems.push(`installed package is ${installed.name}@${installed.version}, expected ${app.npmPackage}@${app.version}`);
    }
    const bin = typeof installed.bin === 'string' ? installed.bin : installed.bin?.[app.binName];
    if (bin !== app.binPath) problems.push(`installed bin ${app.binName} is ${bin}, expected ${app.binPath}`);
  }
  const markerFile = path.join(dir, 'opensui-provisioning.json');
  if (!fs.existsSync(markerFile)) {
    problems.push(`missing provisioning marker ${markerFile}`);
  } else {
    const marker = readJson(markerFile, `${app.slug} provisioning marker`);
    if (marker.schemaVersion !== 1 || marker.slug !== app.slug || marker.npmPackage !== app.npmPackage
      || marker.version !== app.version || marker.binName !== app.binName || marker.binPath !== app.binPath) {
      problems.push('provisioning marker does not match the committed manifest');
    }
    if (expectedLockHash && marker.lockfileSha256 !== expectedLockHash) {
      problems.push('provisioning marker lockfile hash does not match the committed package-lock.json');
    }
  }
  return problems;
}

function which(command, pathValue = process.env.PATH ?? '') {
  for (const directory of pathValue.split(path.delimiter).filter(Boolean)) {
    const candidate = path.join(directory, command);
    if (isExecutable(candidate)) return candidate;
  }
  return null;
}

function scrubbedNpmEnvironment(work, npmPath) {
  const home = path.join(work, 'home');
  const cache = path.join(work, 'npm-cache');
  fs.mkdirSync(home, { recursive: true, mode: 0o700 });
  fs.mkdirSync(cache, { recursive: true, mode: 0o700 });
  const userConfig = path.join(work, 'npm-userconfig');
  const globalConfig = path.join(work, 'npm-globalconfig');
  fs.writeFileSync(userConfig, 'registry=https://registry.npmjs.org\nignore-scripts=true\naudit=false\nfund=false\nengine-strict=true\n', { mode: 0o600 });
  fs.writeFileSync(globalConfig, '', { mode: 0o600 });
  const pathParts = [...new Set([path.dirname(process.execPath), path.dirname(npmPath), '/usr/local/bin', '/usr/bin', '/bin'])];
  return {
    env: {
      PATH: pathParts.join(path.delimiter),
      HOME: home,
      USER: 'opensui-provision',
      LOGNAME: 'opensui-provision',
      TMPDIR: work,
      CI: '1',
      npm_config_cache: cache,
      npm_config_registry: REGISTRY,
      npm_config_userconfig: userConfig,
      npm_config_globalconfig: globalConfig,
      npm_config_ignore_scripts: 'true',
      npm_config_audit: 'false',
      npm_config_fund: 'false',
      npm_config_engine_strict: 'true',
    },
    userConfig,
    globalConfig,
    cache,
  };
}

function runNpmCi(stage, work) {
  let npmPath = which('npm');
  if (!npmPath) {
    const besideNode = path.join(path.dirname(process.execPath), 'npm');
    if (isExecutable(besideNode)) npmPath = besideNode;
  }
  if (!npmPath) fail('npm is required for controlled provisioning but was not found in PATH or beside the Node.js interpreter');
  const scoped = scrubbedNpmEnvironment(work, npmPath);
  const args = [
    'ci',
    '--ignore-scripts',
    '--no-audit',
    '--no-fund',
    '--engine-strict=true',
    '--omit=dev',
    `--registry=${REGISTRY}`,
    `--userconfig=${scoped.userConfig}`,
    `--globalconfig=${scoped.globalConfig}`,
    `--cache=${scoped.cache}`,
    '--loglevel=error',
  ];
  const result = spawnSync(npmPath, args, {
    cwd: stage,
    env: scoped.env,
    encoding: 'utf8',
    timeout: 180_000,
    maxBuffer: 512 * 1024,
  });
  if (result.error) fail(`npm ci failed to start or timed out: ${result.error.message}`);
  if (result.status !== 0) {
    const detail = `${result.stdout ?? ''}\n${result.stderr ?? ''}`.trim().slice(0, 3000);
    fail(`npm ci failed with exit ${result.status}; no package lifecycle scripts were executed. ${detail}`);
  }
}

function chmodRuntimeTree(root) {
  const visit = (entry) => {
    const stat = fs.lstatSync(entry);
    if (stat.isDirectory()) {
      fs.chmodSync(entry, 0o755);
      for (const child of fs.readdirSync(entry)) visit(path.join(entry, child));
    } else if (stat.isFile()) {
      fs.chmodSync(entry, (stat.mode & 0o111) !== 0 ? 0o755 : 0o644);
    }
  };
  visit(root);
}

function writeMarker(stage, root, app, lockHash) {
  const marker = {
    schemaVersion: 1,
    slug: app.slug,
    npmPackage: app.npmPackage,
    version: app.version,
    binName: app.binName,
    binPath: app.binPath,
    executablePath: executablePath(root, app),
    lockfileSha256: lockHash,
    packageScriptsExecuted: false,
    registry: REGISTRY,
  };
  fs.writeFileSync(path.join(stage, 'opensui-provisioning.json'), `${JSON.stringify(marker, null, 2)}\n`, { mode: 0o644 });
}

function installApp(sourceRoot, root, app, options) {
  const { lockHash } = validateSourceLock(sourceRoot, app);
  const finalDir = installDir(root, app);
  const executable = executablePath(root, app);
  if (options.dryRun) {
    console.log(`plan ${app.slug}: npm ci ${app.npmPackage}@${app.version} with committed lockfile into ${finalDir}`);
    console.log(`plan ${app.slug}: executable ${executable}`);
    return;
  }
  const parent = path.dirname(finalDir);
  fs.mkdirSync(parent, { recursive: true, mode: 0o755 });
  const directoryFd = fs.openSync(parent, fs.constants.O_RDONLY | fs.constants.O_DIRECTORY | fs.constants.O_NOFOLLOW);
  try {
    // flock locks the shared open file description. Closing directoryFd (including on
    // process exit) releases the lock, and concurrent invocations can reuse the winner.
    const lock = spawnSync('/usr/bin/flock', ['--exclusive', '3'], {
      stdio: ['ignore', 'ignore', 'pipe', directoryFd], timeout: 210_000,
    });
    if (lock.error || lock.status !== 0) fail(`Could not lock provisioning directory ${parent}`);
    const recovery = `${finalDir}.previous`;
    if (fs.existsSync(recovery)) {
      fs.renameSync(recovery, fs.lstatSync(finalDir, { throwIfNoEntry: false })
        ? `${finalDir}.replaced.${crypto.randomUUID()}` : finalDir);
    }
    const installed = fs.lstatSync(finalDir, { throwIfNoEntry: false });
    if (installed && !options.force) {
      const problems = validateInstalled(root, app, lockHash);
      if (problems.length) fail(`${app.slug}: ${problems.join('; ')}. Use --force to repair this installation.`);
      console.log(`ok ${app.slug}: already provisioned at ${finalDir}`);
      return;
    }
    publishApp(sourceRoot, root, app, lockHash, installed?.isDirectory() === true);
  } finally {
    fs.closeSync(directoryFd);
  }
}

function publishApp(sourceRoot, root, app, lockHash, legacyDirectory) {
  const finalDir = installDir(root, app);
  const parent = path.dirname(finalDir);
  const work = fs.mkdtempSync(path.join(parent, '.provision-work-'));
  const tree = path.join(parent, `.${app.version}.runtime.${crypto.randomUUID()}`);
  const stage = path.join(work, 'stage');
  const recovery = `${finalDir}.previous`;
  let movedTree = false;
  let published = false;
  try {
    fs.mkdirSync(stage);
    const sourceDir = sourceAppDir(sourceRoot, app);
    fs.copyFileSync(path.join(sourceDir, 'package.json'), path.join(stage, 'package.json'));
    fs.copyFileSync(path.join(sourceDir, 'package-lock.json'), path.join(stage, 'package-lock.json'));
    runNpmCi(stage, work);
    writeMarker(stage, root, app, lockHash);
    chmodRuntimeTree(stage);
    const packageDir = path.join(fs.realpathSync(stage), packageLocation(app.npmPackage));
    const bin = fs.realpathSync(path.join(packageDir, app.binPath));
    if (!bin.startsWith(packageDir + path.sep)) fail(`${app.slug}: npm executable is outside its package`);
    fs.chmodSync(bin, 0o755);
    const problems = validateInstalled(root, app, lockHash, stage);
    if (problems.length) fail(`${app.slug}: staged tree failed validation: ${problems.join('; ')}`);

    fs.renameSync(stage, tree);
    movedTree = true;
    const link = path.join(work, 'current');
    fs.symlinkSync(path.basename(tree), link);
    // Older installations used a directory at finalDir. Retain it during the
    // one-time conversion and recover it on retry if publication is interrupted.
    if (legacyDirectory) fs.renameSync(finalDir, recovery);
    try {
      fs.renameSync(link, finalDir);
      published = true;
    } catch (error) {
      if (legacyDirectory) fs.renameSync(recovery, finalDir);
      throw error;
    }
    if (legacyDirectory) fs.renameSync(recovery, `${finalDir}.replaced.${crypto.randomUUID()}`);
    console.log(`ok ${app.slug}: provisioned ${app.npmPackage}@${app.version} at ${finalDir}`);
    console.log(`ok ${app.slug}: executable ${executablePath(root, app)}`);
  } finally {
    if (movedTree && !published) fs.rmSync(tree, { recursive: true, force: true });
    fs.rmSync(work, { recursive: true, force: true });
  }
}

function trustedSystemBinary(program) {
  if (!isExecutable(program)) return false;
  for (let item of [program, fs.realpathSync(program)]) {
    for (;;) {
      const stat = fs.statSync(item);
      if (stat.uid !== 0 || (stat.mode & 0o022) !== 0) return false;
      if (item === path.dirname(item)) break;
      item = path.dirname(item);
    }
  }
  return true;
}

function hostPrerequisites(minimumNodeVersion) {
  const problems = [];
  if (os.platform() !== 'linux') {
    problems.push(`daemon platform is ${os.platform()}; OpenSUI stdio MCP execution currently requires Linux`);
    return problems;
  }
  const probeOptions = { encoding: 'utf8', timeout: 3_000, maxBuffer: 1024, cwd: '/', env: { PATH: '/usr/local/bin:/usr/bin:/bin' } };
  const node = which('node', probeOptions.env.PATH);
  const nodeProbe = node && spawnSync(node, ['--version'], probeOptions);
  const version = nodeProbe?.status === 0 ? parseVersion(nodeProbe.stdout.trim()) : null;
  if (!version || compareVersions(version, parseVersion(minimumNodeVersion)) < 0) {
    problems.push(`Node.js ${minimumNodeVersion} or newer is required on the daemon's system PATH`);
  }
  if (!trustedSystemBinary('/usr/bin/prlimit')) problems.push('Install the system prlimit at /usr/bin/prlimit');
  if (!trustedSystemBinary('/usr/bin/bwrap')) {
    problems.push('Install the system Bubblewrap executable at /usr/bin/bwrap');
  } else {
    const probe = spawnSync('/usr/bin/bwrap', [
      '--unshare-all', '--die-with-parent', '--new-session', '--ro-bind', '/', '/', '--', '/bin/true',
    ], probeOptions);
    if (probe.error || probe.status !== 0) {
      const detail = `${probe.stderr ?? probe.error?.message ?? ''}`.trim().split('\n')[0];
      problems.push(`Linux user namespaces are not usable by Bubblewrap${detail ? `: ${detail}` : ''}`);
    }
  }
  return problems;
}

function main() {
  const options = parseArgs(process.argv.slice(2));
  const sourceRoot = path.resolve(process.env.OPENSUI_MCP_PROVISION_SOURCE_ROOT ?? DEFAULT_SOURCE_ROOT);
  const manifest = loadManifest(sourceRoot);
  requireNode(manifest.minimumNodeVersion);
  const requested = options.apps.length ? options.apps : manifest.applications.map((app) => app.slug);
  const apps = requested.map((slug) => {
    const app = manifest.applications.find((item) => item.slug === slug);
    if (!app) fail(`unknown application slug '${slug}'; expected one of ${manifest.applications.map((item) => item.slug).join(', ')}`);
    return app;
  });
  const sourceFailures = validateSources(sourceRoot, apps);
  if (sourceFailures.length) fail(`source lock validation failed: ${sourceFailures.join(' | ')}`);
  if (options.validateSources) {
    for (const app of apps) console.log(`ok ${app.slug}: manifest, exact npm bin metadata, and transitive lock integrity entries are valid`);
    return;
  }
  if (os.platform() !== 'linux') fail('provisioned stdio MCP applications require a Linux OpenSUI daemon host');

  if (options.check) {
    let failed = false;
    for (const app of apps) {
      const { lockHash } = validateSourceLock(sourceRoot, app);
      const problems = validateInstalled(options.root, app, lockHash);
      if (problems.length) {
        failed = true;
        console.error(`missing ${app.slug}: ${problems.join('; ')}`);
      } else {
        console.log(`ok ${app.slug}: provisioned executable ${executablePath(options.root, app)}`);
      }
    }
    const hostProblems = hostPrerequisites(manifest.minimumNodeVersion);
    for (const problem of hostProblems) console.error(`missing host requirement: ${problem}`);
    if (hostProblems.length) failed = true;
    if (failed) process.exit(1);
    console.log('ok host: Linux, Node.js, Bubblewrap, prlimit, and user namespaces satisfy the provisioned stdio runtime prerequisites');
    return;
  }

  if (!trustedSystemBinary('/usr/bin/bwrap')) warn('Install the system Bubblewrap executable at /usr/bin/bwrap to run stdio MCP applications.');
  for (const app of apps) installApp(sourceRoot, options.root, app, options);
  if (!options.dryRun) console.log('done: provisioned runtimes are versioned artifacts; OpenSUI never runs npx or resolves npm packages at MCP probe/call time');
}

try {
  main();
} catch (error) {
  console.error(`error: ${error?.message ?? String(error)}`);
  process.exitCode = 1;
}

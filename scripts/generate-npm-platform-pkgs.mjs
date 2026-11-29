#!/usr/bin/env node
import fsp from "node:fs/promises";
import os from "node:os";
import path from "node:path";

import {
  PLATFORM_MATRIX,
  archiveFileName,
  bareReleaseVersion,
  extractArchive,
  normalizeReleaseVersion,
} from "../packages/cli/lib/platform.mjs";

function usage() {
  console.error(`Usage:
  node scripts/generate-npm-platform-pkgs.mjs --version 0.1.0 --out-dir DIST \\
    (--artifacts-dir RELEASE_ASSETS | --bin-dir BINARY_ROOT) [--force]

Input layouts:
  --artifacts-dir DIR  Contains canonical release archives such as
                       opensui-v0.1.0-x86_64-unknown-linux-gnu.tar.gz
                       and opensui-v0.1.0-x86_64-pc-windows-msvc.zip
  --bin-dir DIR        Contains one subdirectory per Rust target triple:
                       DIR/x86_64-unknown-linux-gnu/opensui
                       DIR/x86_64-pc-windows-msvc/opensui.exe

Output layout:
  DIST/@opensui/cli-linux-x64/...
  DIST/@opensui/cli-linux-arm64/...
  DIST/@opensui/cli-darwin-arm64/...
  DIST/@opensui/cli-darwin-x64/...
  DIST/@opensui/cli-win32-x64/...
`);
}

function parseArgs(argv) {
  const options = { force: false };
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    const takeValue = () => {
      if (index + 1 >= argv.length) throw new Error(`${arg} requires a value`);
      index += 1;
      return argv[index];
    };
    switch (arg) {
      case "--version":
        options.version = takeValue();
        break;
      case "--out-dir":
        options.outDir = takeValue();
        break;
      case "--artifacts-dir":
        options.artifactsDir = takeValue();
        break;
      case "--bin-dir":
        options.binDir = takeValue();
        break;
      case "--force":
        options.force = true;
        break;
      case "--help":
      case "-h":
        options.help = true;
        break;
      default:
        if (arg.startsWith("--version=")) options.version = arg.slice("--version=".length);
        else if (arg.startsWith("--out-dir=")) options.outDir = arg.slice("--out-dir=".length);
        else if (arg.startsWith("--artifacts-dir=")) options.artifactsDir = arg.slice("--artifacts-dir=".length);
        else if (arg.startsWith("--bin-dir=")) options.binDir = arg.slice("--bin-dir=".length);
        else throw new Error(`unknown option '${arg}'`);
    }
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

async function findBinaryInBinDir(binDir, info) {
  const candidates = [
    path.join(binDir, info.targetTriple, info.binaryName),
    path.join(binDir, info.key, info.binaryName),
  ];
  for (const candidate of candidates) {
    if (await pathExists(candidate)) return candidate;
  }
  return null;
}

async function extractBinaryFromArtifact(artifactsDir, info, version, extractionRoot) {
  const archiveName = archiveFileName(version, info);
  const archivePath = path.join(artifactsDir, archiveName);
  if (!(await pathExists(archivePath))) {
    throw new Error(`missing release artifact for ${info.targetTriple}: ${archivePath}`);
  }
  const destination = path.join(extractionRoot, info.targetTriple);
  await extractArchive(archivePath, destination, info.archiveExtension);
  const binary = path.join(destination, info.binaryName);
  if (!(await pathExists(binary))) {
    throw new Error(`${archiveName} does not contain top-level ${info.binaryName}`);
  }
  return binary;
}

function packageManifest(info, version) {
  return {
    name: info.packageName,
    version,
    description: `OpenSUI native binary for ${info.targetTriple}`,
    license: "MIT",
    type: "module",
    os: [info.os],
    cpu: [info.cpu],
    files: ["bin/"],
    repository: {
      type: "git",
      url: "https://github.com/nexus-tech-th/opensui.git",
      directory: "packages/cli",
    },
    publishConfig: {
      access: "public",
    },
  };
}

async function writePlatformPackage(info, binarySource, version, outDir, force) {
  const packageDir = path.join(outDir, "@opensui", info.packageName.split("/")[1]);
  if (await pathExists(packageDir)) {
    if (!force) throw new Error(`output package directory already exists: ${packageDir} (use --force)`);
    await fsp.rm(packageDir, { recursive: true, force: true });
  }

  const binDir = path.join(packageDir, "bin");
  await fsp.mkdir(binDir, { recursive: true });
  const binaryDestination = path.join(binDir, info.binaryName);
  await fsp.copyFile(binarySource, binaryDestination);
  await fsp.chmod(binaryDestination, 0o755);

  await fsp.writeFile(`${packageDir}/package.json`, `${JSON.stringify(packageManifest(info, version), null, 2)}\n`);
  await fsp.writeFile(
    `${packageDir}/README.md`,
    `# ${info.packageName}\n\nNative OpenSUI binary for \`${info.targetTriple}\`. This package is an optional dependency of \`@opensui/cli\` and is not normally used directly.\n`,
  );
  return packageDir;
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  if (options.help) {
    usage();
    return;
  }
  if (!options.version || !options.outDir) {
    usage();
    throw new Error("--version and --out-dir are required");
  }
  if ((options.artifactsDir ? 1 : 0) + (options.binDir ? 1 : 0) !== 1) {
    usage();
    throw new Error("pass exactly one of --artifacts-dir or --bin-dir");
  }

  const version = bareReleaseVersion(normalizeReleaseVersion(options.version));
  const outDir = path.resolve(options.outDir);
  const artifactsDir = options.artifactsDir ? path.resolve(options.artifactsDir) : null;
  const binDir = options.binDir ? path.resolve(options.binDir) : null;
  const tempRoot = await fsp.mkdtemp(path.join(os.tmpdir(), "opensui-npm-platforms-"));
  const written = [];

  try {
    for (const info of Object.values(PLATFORM_MATRIX)) {
      let binarySource = null;
      if (binDir) binarySource = await findBinaryInBinDir(binDir, info);
      if (!binDir) binarySource = await extractBinaryFromArtifact(artifactsDir, info, `v${version}`, tempRoot);
      if (!binarySource) {
        throw new Error(`could not find ${info.binaryName} for ${info.targetTriple} under ${binDir}`);
      }
      written.push(await writePlatformPackage(info, binarySource, version, outDir, options.force));
    }
  } finally {
    await fsp.rm(tempRoot, { recursive: true, force: true }).catch(() => {});
  }

  for (const packageDir of written) console.log(packageDir);
}

main().catch((error) => {
  console.error(`generate-npm-platform-pkgs: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
});

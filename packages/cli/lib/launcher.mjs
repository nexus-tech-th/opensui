import fs from "node:fs";
import fsp from "node:fs/promises";
import http from "node:http";
import https from "node:https";
import os from "node:os";
import path from "node:path";
import { spawn } from "node:child_process";
import { createRequire } from "node:module";
import { pipeline } from "node:stream/promises";

import {
  CHECKSUM_MANIFEST,
  PACKAGE_VERSION,
  OpenSUIInstallerError,
  archiveFileName,
  assertSecureUrl,
  cacheBinaryFileNames,
  extractArchive,
  getPlatformInfo,
  normalizeReleaseVersion,
  parseSha256Sums,
  releaseAssetUrl,
  resolveReleaseBaseUrl,
  verifySha256,
} from "./platform.mjs";

const require = createRequire(import.meta.url);

function defaultRequireResolve(specifier) {
  return require.resolve(specifier);
}

export async function isExecutableFile(filePath, platform = process.platform) {
  try {
    const stat = await fsp.stat(filePath);
    if (!stat.isFile()) return false;
    if (platform === "win32") return true;
    return (stat.mode & 0o111) !== 0;
  } catch {
    return false;
  }
}

export async function resolveEnvBinary(env = process.env, platform = process.platform) {
  const override = env.OPENSUI_BIN;
  if (typeof override !== "string" || override.trim() === "") return null;
  const candidate = path.resolve(override);
  return (await isExecutableFile(candidate, platform)) ? candidate : null;
}

export async function resolveOptionalPackageBinary(
  platformInfo = getPlatformInfo(),
  resolveSpecifier = defaultRequireResolve,
  platform = process.platform,
) {
  try {
    const packageJsonPath = resolveSpecifier(`${platformInfo.packageName}/package.json`);
    const packageRoot = path.dirname(packageJsonPath);
    const candidate = path.join(packageRoot, "bin", platformInfo.binaryName);
    return (await isExecutableFile(candidate, platform)) ? candidate : null;
  } catch {
    return null;
  }
}

function homeDirectory(env = process.env, platform = process.platform) {
  if (platform === "win32") {
    return env.USERPROFILE || env.HOME || os.homedir();
  }
  return env.HOME || os.homedir();
}

export function binaryCacheDirectory(env = process.env, platform = process.platform) {
  return path.join(homeDirectory(env, platform), ".opensui", "bin");
}

export async function resolveCachedBinary(
  platformInfo = getPlatformInfo(),
  version = PACKAGE_VERSION,
  env = process.env,
  platform = process.platform,
) {
  const cacheDir = binaryCacheDirectory(env, platform);
  for (const fileName of cacheBinaryFileNames(version, platformInfo.targetTriple, platformInfo.binaryName)) {
    const candidate = path.join(cacheDir, fileName);
    if (await isExecutableFile(candidate, platform)) return candidate;
  }
  return null;
}

function httpRequest(url) {
  return new Promise((resolve, reject) => {
    const transport = url.protocol === "https:" ? https : http;
    const request = transport.get(
      url,
      {
        minVersion: "TLSv1.2",
        headers: {
          "user-agent": `@opensui/cli/${PACKAGE_VERSION}`,
          accept: "application/octet-stream, text/plain, */*",
        },
      },
      resolve,
    );
    request.setTimeout(30_000, () => {
      request.destroy(new Error(`timed out downloading ${url.href}`));
    });
    request.once("error", reject);
  });
}

function drainResponse(response) {
  // Redirect/error responses do not affect the trusted archive bytes. Consume
  // them asynchronously so sockets can be reused or closed, without risking a
  // wrapper hang when the response has already ended.
  response.once("error", () => {});
  response.resume();
}

export async function downloadToFile(urlValue, destination, options = {}) {
  const { allowLoopbackHttp = false, maxRedirects = 8 } = options;
  let current = assertSecureUrl(urlValue, { allowLoopbackHttp });

  for (let redirectCount = 0; redirectCount <= maxRedirects; redirectCount += 1) {
    const response = await httpRequest(current);
    const statusCode = response.statusCode ?? 0;

    if (statusCode >= 300 && statusCode < 400) {
      const location = response.headers.location;
      drainResponse(response);
      if (!location) {
        throw new OpenSUIInstallerError(
          `release server returned HTTP ${statusCode} without a Location header`,
          "ERR_OPENSUI_DOWNLOAD",
        );
      }
      current = assertSecureUrl(new URL(location, current), { allowLoopbackHttp });
      continue;
    }

    if (statusCode < 200 || statusCode >= 300) {
      drainResponse(response);
      const error = new OpenSUIInstallerError(
        `release server returned HTTP ${statusCode} for ${current.href}`,
        "ERR_OPENSUI_DOWNLOAD_HTTP",
      );
      error.statusCode = statusCode;
      throw error;
    }

    try {
      await pipeline(response, fs.createWriteStream(destination, { mode: 0o600 }));
      return;
    } catch (error) {
      await fsp.rm(destination, { force: true }).catch(() => {});
      throw error;
    }
  }

  throw new OpenSUIInstallerError("release server redirected too many times", "ERR_OPENSUI_DOWNLOAD");
}

async function copyIntoCacheAtomically(source, destination, platform) {
  const temporary = path.join(
    path.dirname(destination),
    `.${path.basename(destination)}.tmp-${process.pid}-${Date.now()}`,
  );
  try {
    await fsp.copyFile(source, temporary);
    if (platform !== "win32") await fsp.chmod(temporary, 0o755);
    await fsp.rename(temporary, destination);
  } catch (error) {
    await fsp.rm(temporary, { force: true }).catch(() => {});
    if (await isExecutableFile(destination, platform)) return;
    throw error;
  }
}

function releaseGuidance(error) {
  const detail = error instanceof Error ? error.message : String(error);
  return [
    "unable to download and verify the OpenSUI release binary.",
    "The release may not be published yet, or the network/release host may be unreachable.",
    "Fallback options:",
    "  1. Universal installer (Linux/macOS): curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh | sh",
    "     (or from a checkout: sh scripts/install.sh --from-source)",
    "  2. Windows installer (experimental): irm https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.ps1 | iex",
    "  3. From a repository checkout: just build-release (or cargo build --release --locked --bin opensui --features embed-web-ui)",
    `Original error: ${detail}`,
  ].join("\n");
}

function configuredReleaseVersion(optionsVersion, env) {
  if (optionsVersion !== undefined) return optionsVersion;
  const envVersion = env?.OPENSUI_VERSION;
  if (typeof envVersion === "string" && envVersion.trim() !== "") return envVersion.trim();
  return PACKAGE_VERSION;
}

async function downloadReleaseFile(url, destination, allowLoopbackHttp) {
  try {
    await downloadToFile(url, destination, { allowLoopbackHttp });
  } catch (error) {
    if (error instanceof OpenSUIInstallerError && error.code === "ERR_OPENSUI_UNSAFE_URL") {
      throw error;
    }
    throw new OpenSUIInstallerError(releaseGuidance(error), "ERR_OPENSUI_RELEASE_UNAVAILABLE");
  }
}

export async function downloadAndCacheBinary(options = {}) {
  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const arch = options.arch ?? process.arch;
  const platformInfo = options.platformInfo ?? getPlatformInfo(platform, arch);
  const version = normalizeReleaseVersion(configuredReleaseVersion(options.version, env));
  const releaseBase = resolveReleaseBaseUrl(env);
  const archiveName = archiveFileName(version, platformInfo);
  const cacheDir = binaryCacheDirectory(env, platform);

  await fsp.mkdir(cacheDir, { recursive: true, mode: 0o700 });
  const tempDir = await fsp.mkdtemp(path.join(cacheDir, ".download-"));

  try {
    const checksumPath = path.join(tempDir, CHECKSUM_MANIFEST);
    const archivePath = path.join(tempDir, archiveName);
    const checksumUrl = releaseAssetUrl(releaseBase.baseUrl, version, CHECKSUM_MANIFEST);
    const archiveUrl = releaseAssetUrl(releaseBase.baseUrl, version, archiveName);

    await downloadReleaseFile(checksumUrl, checksumPath, releaseBase.allowLoopbackHttp);

    const checksumText = await fsp.readFile(checksumPath, "utf8");
    const expectedHex = parseSha256Sums(checksumText, archiveName);
    if (expectedHex === null) {
      throw new OpenSUIInstallerError(
        `checksum manifest does not contain an exact entry for ${archiveName}; refusing to install`,
        "ERR_OPENSUI_BAD_CHECKSUM_MANIFEST",
      );
    }
    if (/^0{64}$/.test(expectedHex)) {
      throw new OpenSUIInstallerError(
        `checksum manifest contains a zero-filled placeholder digest for ${archiveName}; refusing to install`,
        "ERR_OPENSUI_BAD_CHECKSUM_MANIFEST",
      );
    }

    await downloadReleaseFile(archiveUrl, archivePath, releaseBase.allowLoopbackHttp);
    await verifySha256(archivePath, expectedHex);

    const extractDir = path.join(tempDir, "extract");
    await extractArchive(archivePath, extractDir, platformInfo.archiveExtension);
    const extractedBinary = path.join(extractDir, platformInfo.binaryName);
    if (!(await isExecutableFile(extractedBinary, platform))) {
      const stat = await fsp.stat(extractedBinary).catch(() => null);
      if (!stat?.isFile()) {
        throw new OpenSUIInstallerError(
          `archive does not contain the required top-level ${platformInfo.binaryName}`,
          "ERR_OPENSUI_BAD_ARCHIVE",
        );
      }
      if (platform !== "win32") {
        await fsp.chmod(extractedBinary, 0o755);
      }
    }

    const canonicalName = cacheBinaryFileNames(version, platformInfo.targetTriple, platformInfo.binaryName)[0];
    const destination = path.join(cacheDir, canonicalName);
    await copyIntoCacheAtomically(extractedBinary, destination, platform);
    return destination;
  } finally {
    await fsp.rm(tempDir, { recursive: true, force: true }).catch(() => {});
  }
}

export async function resolveBinary(options = {}) {
  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const arch = options.arch ?? process.arch;
  const platformInfo = options.platformInfo ?? getPlatformInfo(platform, arch);
  const version = normalizeReleaseVersion(configuredReleaseVersion(options.version, env));

  const envBinary = await resolveEnvBinary(env, platform);
  if (envBinary) return envBinary;

  const packageBinary = await resolveOptionalPackageBinary(platformInfo, options.requireResolve, platform);
  if (packageBinary) return packageBinary;

  const cachedBinary = await resolveCachedBinary(platformInfo, version, env, platform);
  if (cachedBinary) return cachedBinary;

  return downloadAndCacheBinary({ ...options, env, platform, arch, platformInfo, version });
}

const SIGNAL_EXIT_CODES = Object.freeze({
  SIGINT: 130,
  SIGTERM: 143,
  SIGHUP: 129,
});

function childEnvironment(env) {
  if (env === process.env) return process.env;
  return { ...process.env, ...env };
}

export function launchBinary(binaryPath, args = [], options = {}) {
  const env = childEnvironment(options.env ?? process.env);
  return new Promise((resolve, reject) => {
    const child = spawn(binaryPath, args, {
      stdio: "inherit",
      env,
      windowsHide: false,
    });

    const forwardSignal = (signal) => {
      if (child.exitCode === null && !child.killed) {
        try {
          child.kill(signal);
        } catch {
          // The child may have exited between the check and signal delivery.
        }
      }
    };
    const onSigint = () => forwardSignal("SIGINT");
    const onSigterm = () => forwardSignal("SIGTERM");
    process.on("SIGINT", onSigint);
    process.on("SIGTERM", onSigterm);

    const cleanup = () => {
      process.removeListener("SIGINT", onSigint);
      process.removeListener("SIGTERM", onSigterm);
    };

    child.once("error", (error) => {
      cleanup();
      reject(error);
    });
    child.once("exit", (code, signal) => {
      cleanup();
      if (typeof code === "number") {
        resolve(code);
      } else {
        resolve(SIGNAL_EXIT_CODES[signal] ?? 1);
      }
    });
  });
}

export async function main(argv = process.argv.slice(2), env = process.env) {
  const binaryPath = await resolveBinary({ env });
  return launchBinary(binaryPath, argv, { env });
}

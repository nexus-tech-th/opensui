import fs from "node:fs";
import fsp from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { createHash, timingSafeEqual } from "node:crypto";
import { Transform } from "node:stream";
import { pipeline } from "node:stream/promises";
import zlib from "node:zlib";

const PACKAGE_JSON = JSON.parse(fs.readFileSync(new URL("../package.json", import.meta.url), "utf8"));

export const PACKAGE_VERSION = PACKAGE_JSON.version;
export const GITHUB_REPO = "nexus-tech-th/opensui";
export const DEFAULT_RELEASE_BASE_URL = `https://github.com/${GITHUB_REPO}/releases`;
export const CHECKSUM_MANIFEST = "SHA256SUMS.txt";
export const MAX_ARCHIVE_ENTRIES = 16;
export const MAX_ARCHIVE_UNCOMPRESSED_BYTES = 256 * 1024 * 1024;

export class OpenSUIInstallerError extends Error {
  constructor(message, code = "ERR_OPENSUI_INSTALLER") {
    super(message);
    this.name = "OpenSUIInstallerError";
    this.code = code;
  }
}

export class UnsupportedPlatformError extends OpenSUIInstallerError {
  constructor(platform, arch) {
    super(
      `unsupported platform ${platform}/${arch}; supported platforms are linux/x64, linux/arm64, darwin/arm64, darwin/x64, win32/x64 — install manually with scripts/install.sh (or scripts/install.ps1 on Windows) or build with --from-source`,
      "ERR_OPENSUI_UNSUPPORTED_PLATFORM",
    );
  }
}

export class ChecksumMismatchError extends OpenSUIInstallerError {
  constructor(fileName, actualHex, expectedHex) {
    super(
      `SHA-256 checksum mismatch for ${fileName}; refusing to use a tampered or corrupt archive`,
      "ERR_OPENSUI_CHECKSUM_MISMATCH",
    );
    this.actualHex = actualHex;
    this.expectedHex = expectedHex;
  }
}

export const PLATFORM_MATRIX = Object.freeze({
  "linux:x64": Object.freeze({
    key: "linux:x64",
    nodePlatform: "linux",
    nodeArch: "x64",
    os: "linux",
    cpu: "x64",
    targetTriple: "x86_64-unknown-linux-gnu",
    packageName: "@opensui/cli-linux-x64",
    binaryName: "opensui",
    archiveExtension: "tar.gz",
  }),
  "linux:arm64": Object.freeze({
    key: "linux:arm64",
    nodePlatform: "linux",
    nodeArch: "arm64",
    os: "linux",
    cpu: "arm64",
    targetTriple: "aarch64-unknown-linux-gnu",
    packageName: "@opensui/cli-linux-arm64",
    binaryName: "opensui",
    archiveExtension: "tar.gz",
  }),
  "darwin:arm64": Object.freeze({
    key: "darwin:arm64",
    nodePlatform: "darwin",
    nodeArch: "arm64",
    os: "darwin",
    cpu: "arm64",
    targetTriple: "aarch64-apple-darwin",
    packageName: "@opensui/cli-darwin-arm64",
    binaryName: "opensui",
    archiveExtension: "tar.gz",
  }),
  "darwin:x64": Object.freeze({
    key: "darwin:x64",
    nodePlatform: "darwin",
    nodeArch: "x64",
    os: "darwin",
    cpu: "x64",
    targetTriple: "x86_64-apple-darwin",
    packageName: "@opensui/cli-darwin-x64",
    binaryName: "opensui",
    archiveExtension: "tar.gz",
  }),
  "win32:x64": Object.freeze({
    key: "win32:x64",
    nodePlatform: "win32",
    nodeArch: "x64",
    os: "win32",
    cpu: "x64",
    targetTriple: "x86_64-pc-windows-msvc",
    packageName: "@opensui/cli-win32-x64",
    binaryName: "opensui.exe",
    archiveExtension: "zip",
  }),
});

export function getPlatformInfo(platform = process.platform, arch = process.arch) {
  const info = PLATFORM_MATRIX[`${platform}:${arch}`];
  if (!info) throw new UnsupportedPlatformError(platform, arch);
  return info;
}

export function normalizeReleaseVersion(version) {
  if (typeof version !== "string" || version.trim() === "") {
    throw new OpenSUIInstallerError("release version must be a non-empty vX.Y.Z value", "ERR_OPENSUI_BAD_VERSION");
  }
  const normalized = version.startsWith("v") ? version : `v${version}`;
  if (!/^v[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)*$/.test(normalized)) {
    throw new OpenSUIInstallerError(`invalid release version '${version}'`, "ERR_OPENSUI_BAD_VERSION");
  }
  return normalized;
}

export function bareReleaseVersion(version) {
  return normalizeReleaseVersion(version).slice(1);
}

export function archiveFileName(version, targetTripleOrInfo) {
  const targetTriple =
    typeof targetTripleOrInfo === "string" ? targetTripleOrInfo : targetTripleOrInfo?.targetTriple;
  if (typeof targetTriple !== "string" || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(targetTriple)) {
    throw new OpenSUIInstallerError("invalid or missing Rust target triple", "ERR_OPENSUI_BAD_TARGET");
  }
  const extension = targetTriple.includes("windows") ? "zip" : "tar.gz";
  return `opensui-${normalizeReleaseVersion(version)}-${targetTriple}.${extension}`;
}

const DESKTOP_ASSET_SUFFIXES = Object.freeze({
  "aarch64-apple-darwin": Object.freeze([".dmg"]),
  "x86_64-apple-darwin": Object.freeze([".dmg"]),
  "x86_64-pc-windows-msvc": Object.freeze(["-setup.exe"]),
  "x86_64-unknown-linux-gnu": Object.freeze([".deb", ".AppImage"]),
});

export function desktopArchiveFileNames(version, targetTripleOrInfo) {
  const targetTriple =
    typeof targetTripleOrInfo === "string" ? targetTripleOrInfo : targetTripleOrInfo?.targetTriple;
  const normalizedVersion = normalizeReleaseVersion(version);
  const suffixes = DESKTOP_ASSET_SUFFIXES[targetTriple] ?? [];
  return suffixes.map((suffix) => `opensui-desktop-${normalizedVersion}-${targetTriple}${suffix}`);
}

export function desktopArchiveFileName(version, targetTripleOrInfo) {
  const names = desktopArchiveFileNames(version, targetTripleOrInfo);
  return names.length > 0 ? names[names.length - 1] : null;
}

export function canonicalReleaseAssets(version, options = {}) {
  const { includeDesktop = false } = options;
  const normalizedVersion = normalizeReleaseVersion(version);
  const assets = Object.values(PLATFORM_MATRIX).map((info) => archiveFileName(normalizedVersion, info));
  if (includeDesktop) {
    for (const targetTriple of Object.keys(DESKTOP_ASSET_SUFFIXES)) {
      assets.push(...desktopArchiveFileNames(normalizedVersion, targetTriple));
    }
  }
  return assets;
}

function nonEmptyString(value) {
  return typeof value === "string" && value.length > 0;
}

function truthyOverride(value) {
  return typeof value === "string" && /^(1|true|yes|on)$/i.test(value);
}

function falsyOverride(value) {
  return typeof value === "string" && /^(0|false|no|off)$/i.test(value);
}

function fileProbe(files) {
  if (files === undefined || files === null) {
    return {
      exists(filePath) {
        try {
          return fs.existsSync(filePath);
        } catch {
          return false;
        }
      },
      read(filePath) {
        try {
          return fs.readFileSync(filePath, "utf8");
        } catch {
          return "";
        }
      },
    };
  }

  const readAliased = (filePath, aliases) => {
    for (const key of [filePath, ...aliases]) {
      if (Object.prototype.hasOwnProperty.call(files, key)) return files[key];
    }
    return undefined;
  };

  return {
    exists(filePath, aliases = []) {
      const value = readAliased(filePath, aliases);
      if (typeof value === "boolean") return value;
      return value !== undefined && value !== null && value !== false;
    },
    read(filePath, aliases = []) {
      const value = readAliased(filePath, aliases);
      return typeof value === "string" ? value : "";
    },
  };
}

export function detectRuntimeEnvironment(
  env = process.env,
  files = undefined,
  platform = process.platform,
  arch = process.arch,
) {
  const probe = fileProbe(files);
  const platformInfo = getPlatformInfo(platform, arch);
  const cgroup = probe.read("/proc/1/cgroup", ["proc1Cgroup", "procCgroup", "cgroup"]);
  const procVersion = probe.read("/proc/version", ["procVersion", "proc_version"]);

  let isContainer =
    probe.exists("/.dockerenv", ["dockerenv", "dockerEnv"]) ||
    probe.exists("/run/.containerenv", ["containerenv", "containerEnv"]) ||
    nonEmptyString(env.container) ||
    /docker|kubepods|containerd|podman|libpod|buildkit/i.test(cgroup);
  if (truthyOverride(env.OPENSUI_TEST_CONTAINER)) isContainer = true;
  if (falsyOverride(env.OPENSUI_TEST_CONTAINER)) isContainer = false;

  let isWsl =
    nonEmptyString(env.WSL_DISTRO_NAME) || nonEmptyString(env.WSL_INTEROP) || /microsoft/i.test(procVersion);
  if (truthyOverride(env.OPENSUI_TEST_WSL)) isWsl = true;
  if (falsyOverride(env.OPENSUI_TEST_WSL)) isWsl = false;

  const isSsh = nonEmptyString(env.SSH_CONNECTION) || nonEmptyString(env.SSH_CLIENT) || nonEmptyString(env.SSH_TTY);
  const isCi = truthyOverride(env.CI) || truthyOverride(env.GITHUB_ACTIONS);
  const hasDisplay = !isCi && (nonEmptyString(env.DISPLAY) || nonEmptyString(env.WAYLAND_DISPLAY) || platform === "win32");

  const explicitSystemd = files && Object.prototype.hasOwnProperty.call(files, "hasSystemd") ? files.hasSystemd : undefined;
  const hasSystemd =
    typeof explicitSystemd === "boolean"
      ? explicitSystemd
      : platform === "linux" && probe.exists("/run/systemd/system", ["systemdSystem", "systemd"]);
  const hasLaunchd = platform === "darwin";

  let profile;
  if (isContainer) profile = "container";
  else if (isWsl) profile = "wsl";
  else if (isCi) profile = "headless-server";
  else if (isSsh) profile = "headless-server";
  else if (platform === "darwin" || platform === "win32" || hasDisplay) profile = "desktop";
  else profile = "headless-server";

  return Object.freeze({
    os: platform,
    arch,
    targetTriple: platformInfo.targetTriple,
    isContainer,
    isWsl,
    isSsh,
    isCi,
    hasDisplay,
    hasSystemd,
    hasLaunchd,
    profile,
    mode: profile === "desktop" ? "desktop" : "server",
    headless: profile !== "desktop",
    serviceManager: hasSystemd ? "systemd" : hasLaunchd ? "launchd" : "none",
  });
}

export function parseSha256Sums(text, filename) {
  if (typeof text !== "string") {
    throw new OpenSUIInstallerError("checksum manifest must be text", "ERR_OPENSUI_BAD_CHECKSUM_MANIFEST");
  }
  if (typeof filename !== "string" || filename.length === 0) {
    throw new OpenSUIInstallerError("checksum lookup filename must be non-empty", "ERR_OPENSUI_BAD_FILENAME");
  }

  let found = null;
  const lines = text.split(/\r?\n/);
  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index];
    if (line === "" && index === lines.length - 1) continue;
    const match = /^([0-9a-f]{64})  (\S+)$/.exec(line);
    if (!match) {
      throw new OpenSUIInstallerError(
        `SHA256SUMS.txt line ${index + 1} is malformed; expected exactly '<64 lowercase hex>  <filename>'`,
        "ERR_OPENSUI_BAD_CHECKSUM_MANIFEST",
      );
    }
    if (match[2] === filename) {
      if (found !== null) {
        throw new OpenSUIInstallerError(
          `SHA256SUMS.txt contains duplicate entries for ${filename}`,
          "ERR_OPENSUI_BAD_CHECKSUM_MANIFEST",
        );
      }
      found = match[1];
    }
  }
  return found;
}

export async function verifySha256(filePath, expectedHex) {
  if (!/^[0-9a-f]{64}$/.test(expectedHex)) {
    throw new OpenSUIInstallerError(
      "expected SHA-256 digest must be exactly 64 lowercase hexadecimal characters",
      "ERR_OPENSUI_BAD_CHECKSUM",
    );
  }

  const hash = createHash("sha256");
  for await (const chunk of fs.createReadStream(filePath)) {
    hash.update(chunk);
  }
  const actualBuffer = hash.digest();
  const expectedBuffer = Buffer.from(expectedHex, "hex");
  if (actualBuffer.length !== expectedBuffer.length || !timingSafeEqual(actualBuffer, expectedBuffer)) {
    throw new ChecksumMismatchError(path.basename(filePath), actualBuffer.toString("hex"), expectedHex);
  }
  return true;
}

export function validateArchiveEntryName(entryName, options = {}) {
  const { windows = false } = options;
  if (typeof entryName !== "string" || entryName.length === 0 || entryName.includes("\0")) {
    throw new OpenSUIInstallerError("archive contains an empty or NUL-containing entry name", "ERR_OPENSUI_UNSAFE_ARCHIVE");
  }
  const normalized = entryName.replaceAll("\\", "/");
  if (
    normalized.startsWith("/") ||
    normalized.startsWith("//") ||
    /^[A-Za-z]:/.test(normalized) ||
    normalized === ".." ||
    normalized.split("/").includes("..")
  ) {
    throw new OpenSUIInstallerError(
      `archive contains unsafe path '${entryName}'`,
      "ERR_OPENSUI_UNSAFE_ARCHIVE",
    );
  }
  if (windows) {
    if (/[<>:"|?*]/.test(normalized)) {
      throw new OpenSUIInstallerError(
        `archive entry '${entryName}' is not a safe Windows path`,
        "ERR_OPENSUI_UNSAFE_ARCHIVE",
      );
    }
    for (const segment of normalized.split("/")) {
      if (/[. ]$/u.test(segment) || /^(con|prn|aux|nul|com[1-9]|lpt[1-9])(\..*)?$/iu.test(segment)) {
        throw new OpenSUIInstallerError(
          `archive entry '${entryName}' uses a reserved or ambiguous Windows path segment`,
          "ERR_OPENSUI_UNSAFE_ARCHIVE",
        );
      }
    }
  }
  return normalized;
}

export function validateTarEntryName(entryName) {
  return validateArchiveEntryName(entryName, { windows: false });
}

export function validateZipEntryName(entryName) {
  return validateArchiveEntryName(entryName, { windows: true });
}

export function isSafeArchiveEntryName(entryName, options = {}) {
  try {
    validateArchiveEntryName(entryName, options);
    return true;
  } catch {
    return false;
  }
}

function normalizeExtractionLimits(limits = undefined) {
  const maxEntries = limits?.maxEntries ?? MAX_ARCHIVE_ENTRIES;
  const maxUncompressedBytes = limits?.maxUncompressedBytes ?? MAX_ARCHIVE_UNCOMPRESSED_BYTES;
  if (!Number.isSafeInteger(maxEntries) || maxEntries < 1) {
    throw new OpenSUIInstallerError("archive entry cap must be a positive safe integer", "ERR_OPENSUI_BAD_ARCHIVE_LIMIT");
  }
  if (!Number.isSafeInteger(maxUncompressedBytes) || maxUncompressedBytes < 1) {
    throw new OpenSUIInstallerError(
      "archive uncompressed-byte cap must be a positive safe integer",
      "ERR_OPENSUI_BAD_ARCHIVE_LIMIT",
    );
  }
  return Object.freeze({ maxEntries, maxUncompressedBytes });
}

function formatByteCap(bytes) {
  if (bytes % (1024 * 1024) === 0) return `${bytes / (1024 * 1024)} MiB`;
  if (bytes % 1024 === 0) return `${bytes / 1024} KiB`;
  return `${bytes} bytes`;
}

function archiveEntryCapError(archiveKind, maxEntries) {
  return new OpenSUIInstallerError(
    `${archiveKind} archive contains more than the ${maxEntries}-entry safety cap`,
    "ERR_OPENSUI_TOO_MANY_ARCHIVE_ENTRIES",
  );
}

function archiveByteCapError(label, maxUncompressedBytes) {
  return new OpenSUIInstallerError(
    `${label} exceeds the ${formatByteCap(maxUncompressedBytes)} uncompressed safety cap`,
    "ERR_OPENSUI_ARCHIVE_TOO_LARGE",
  );
}

function createUncompressedByteCapTransform(state, maxUncompressedBytes, label) {
  return new Transform({
    transform(chunk, _encoding, callback) {
      const nextTotal = state.totalBytes + chunk.length;
      if (nextTotal > maxUncompressedBytes) {
        callback(archiveByteCapError(label, maxUncompressedBytes));
        return;
      }
      state.totalBytes = nextTotal;
      callback(null, chunk);
    },
  });
}

function safeDestinationPath(destinationDir, entryName) {
  const root = path.resolve(destinationDir);
  const target = path.resolve(root, entryName);
  if (target !== root && !target.startsWith(`${root}${path.sep}`)) {
    throw new OpenSUIInstallerError(
      `archive entry '${entryName}' would escape the extraction directory`,
      "ERR_OPENSUI_UNSAFE_ARCHIVE",
    );
  }
  return target;
}

function parseTarOctal(header, start, length, fieldName) {
  const raw = header
    .subarray(start, start + length)
    .toString("ascii")
    .replace(/\0.*$/u, "")
    .trim();
  if (raw === "") return 0;
  if (!/^[0-7]+$/.test(raw)) {
    throw new OpenSUIInstallerError(`tar archive has invalid octal ${fieldName}`, "ERR_OPENSUI_BAD_ARCHIVE");
  }
  return Number.parseInt(raw, 8);
}

async function readExactAt(handle, buffer, position) {
  let offset = 0;
  while (offset < buffer.length) {
    const { bytesRead } = await handle.read(buffer, offset, buffer.length - offset, position + offset);
    if (bytesRead === 0) {
      throw new OpenSUIInstallerError("truncated tar archive", "ERR_OPENSUI_BAD_ARCHIVE");
    }
    offset += bytesRead;
  }
}

async function readTarEntryData(handle, position, size, limit = 1024 * 1024) {
  if (size > limit) {
    throw new OpenSUIInstallerError("tar metadata entry is unexpectedly large", "ERR_OPENSUI_BAD_ARCHIVE");
  }
  const data = Buffer.alloc(size);
  if (size > 0) await readExactAt(handle, data, position);
  return data;
}

function parsePaxPath(data) {
  let offset = 0;
  while (offset < data.length) {
    const space = data.indexOf(0x20, offset);
    if (space < 0) return null;
    const lengthText = data.subarray(offset, space).toString("ascii");
    const recordLength = Number.parseInt(lengthText, 10);
    if (!Number.isSafeInteger(recordLength) || recordLength <= 0 || offset + recordLength > data.length) return null;
    const record = data.subarray(space + 1, offset + recordLength - 1).toString("utf8");
    const equals = record.indexOf("=");
    if (equals > 0 && record.slice(0, equals) === "path") return record.slice(equals + 1);
    offset += recordLength;
  }
  return null;
}

async function extractUncompressedTarArchive(archivePath, destinationDir, extractionLimits) {
  await fsp.mkdir(destinationDir, { recursive: true });
  const root = path.resolve(destinationDir);
  const handle = await fsp.open(archivePath, "r");
  const extracted = [];
  const seen = new Set();

  try {
    const { size: archiveSize } = await handle.stat();
    let offset = 0;
    let pendingName = null;
    let entryCount = 0;
    let totalUncompressedBytes = 0;

    while (offset + 512 <= archiveSize) {
      const header = Buffer.alloc(512);
      await readExactAt(handle, header, offset);
      offset += 512;
      if (header.every((byte) => byte === 0)) break;

      entryCount += 1;
      if (entryCount > extractionLimits.maxEntries) {
        throw archiveEntryCapError("tar", extractionLimits.maxEntries);
      }

      const mode = parseTarOctal(header, 100, 8, "mode");
      const size = parseTarOctal(header, 124, 12, "size");
      const typeByte = header[156];
      const type = typeByte === 0 ? "0" : String.fromCharCode(typeByte);
      const rawName = header.subarray(0, 100).toString("utf8").replace(/\0.*$/u, "");
      const prefix = header.subarray(345, 500).toString("utf8").replace(/\0.*$/u, "");
      const headerName = prefix ? `${prefix}/${rawName}` : rawName;
      const paddedDataLength = Math.ceil(size / 512) * 512;

      if (type === "L" || type === "x" || type === "g") {
        const data = await readTarEntryData(handle, offset, size);
        if (type === "L") pendingName = data.toString("utf8").replace(/\0.*$/u, "");
        if (type === "x") {
          const paxPath = parsePaxPath(data);
          if (paxPath) pendingName = paxPath;
        }
        offset += paddedDataLength;
        continue;
      }

      const entryName = validateTarEntryName(pendingName ?? headerName);
      pendingName = null;
      const normalizedEntryName = entryName.replace(/\/$/u, "") || entryName;
      if (seen.has(normalizedEntryName)) {
        throw new OpenSUIInstallerError(
          `tar archive contains duplicate entry '${entryName}'`,
          "ERR_OPENSUI_UNSAFE_ARCHIVE",
        );
      }
      seen.add(normalizedEntryName);

      if (type !== "0" && type !== "7" && type !== "5") {
        throw new OpenSUIInstallerError(
          `tar archive contains non-regular member '${entryName}' (type ${type})`,
          "ERR_OPENSUI_UNSAFE_ARCHIVE",
        );
      }

      if (type !== "5") {
        totalUncompressedBytes += size;
        if (totalUncompressedBytes > extractionLimits.maxUncompressedBytes) {
          throw archiveByteCapError("tar archive file data", extractionLimits.maxUncompressedBytes);
        }
      }

      const destination = safeDestinationPath(root, entryName);
      if (type === "5") {
        await fsp.mkdir(destination, { recursive: true });
        offset += paddedDataLength;
        continue;
      }

      seen.add(entryName);
      await fsp.mkdir(path.dirname(destination), { recursive: true });
      const output = await fsp.open(destination, "w", 0o600);
      try {
        let remaining = size;
        let dataPosition = offset;
        const chunk = Buffer.allocUnsafe(Math.min(64 * 1024, Math.max(size, 1)));
        while (remaining > 0) {
          const amount = Math.min(remaining, chunk.length);
          const { bytesRead } = await handle.read(chunk, 0, amount, dataPosition);
          if (bytesRead !== amount) {
            throw new OpenSUIInstallerError("truncated tar archive file data", "ERR_OPENSUI_BAD_ARCHIVE");
          }
          await output.write(chunk, 0, amount);
          remaining -= amount;
          dataPosition += amount;
        }
      } finally {
        await output.close();
      }
      await fsp.chmod(destination, mode & 0o777 || 0o600);
      extracted.push(entryName);
      offset += paddedDataLength;
    }
  } finally {
    await handle.close();
  }

  return extracted;
}

function findEndOfCentralDirectory(tail) {
  for (let offset = tail.length - 22; offset >= 0; offset -= 1) {
    if (tail.readUInt32LE(offset) !== 0x06054b50) continue;
    const commentLength = tail.readUInt16LE(offset + 20);
    if (offset + 22 + commentLength === tail.length) return offset;
  }
  return -1;
}

export async function extractTarArchive(archivePath, destinationDir, limits = undefined) {
  const extractionLimits = normalizeExtractionLimits(limits);
  // Release assets are gzip-compressed tarballs. Decompress into a short-lived
  // temporary tar first; the tar parser then uses bounded random-access reads
  // and never trusts compressed input as archive metadata.
  const handle = await fsp.open(archivePath, "r");
  const magic = Buffer.alloc(2);
  let bytesRead = 0;
  try {
    ({ bytesRead } = await handle.read(magic, 0, 2, 0));
  } finally {
    await handle.close();
  }

  if (bytesRead === 2 && magic[0] === 0x1f && magic[1] === 0x8b) {
    const tempDir = await fsp.mkdtemp(path.join(os.tmpdir(), "opensui-tarball-"));
    try {
      const tarPath = path.join(tempDir, "archive.tar");
      const byteState = { totalBytes: 0 };
      await pipeline(
        fs.createReadStream(archivePath),
        zlib.createGunzip(),
        createUncompressedByteCapTransform(
          byteState,
          extractionLimits.maxUncompressedBytes,
          "tar.gz archive uncompressed stream",
        ),
        fs.createWriteStream(tarPath, { mode: 0o600 }),
      );
      return await extractUncompressedTarArchive(tarPath, destinationDir, extractionLimits);
    } catch (error) {
      if (error instanceof OpenSUIInstallerError) throw error;
      throw new OpenSUIInstallerError(
        `could not decompress gzip tar archive: ${error instanceof Error ? error.message : String(error)}`,
        "ERR_OPENSUI_BAD_ARCHIVE",
      );
    } finally {
      await fsp.rm(tempDir, { recursive: true, force: true }).catch(() => {});
    }
  }

  return extractUncompressedTarArchive(archivePath, destinationDir, extractionLimits);
}

export async function readZipEntries(archivePath, limits = undefined) {
  const extractionLimits = normalizeExtractionLimits(limits);
  const handle = await fsp.open(archivePath, "r");
  try {
    const { size } = await handle.stat();
    if (size < 22) throw new OpenSUIInstallerError("zip archive is too small", "ERR_OPENSUI_BAD_ARCHIVE");
    const tailLength = Math.min(size, 66_000);
    const tail = Buffer.alloc(tailLength);
    await readExactAt(handle, tail, size - tailLength);
    const eocdOffset = findEndOfCentralDirectory(tail);
    if (eocdOffset < 0) {
      throw new OpenSUIInstallerError("zip end-of-central-directory record not found", "ERR_OPENSUI_BAD_ARCHIVE");
    }

    const entryCount = tail.readUInt16LE(eocdOffset + 10);
    const centralSize = tail.readUInt32LE(eocdOffset + 12);
    const centralOffset = tail.readUInt32LE(eocdOffset + 16);
    if (entryCount === 0xffff || centralSize === 0xffffffff || centralOffset === 0xffffffff) {
      throw new OpenSUIInstallerError("zip64 archives are not supported by the zero-dependency extractor", "ERR_OPENSUI_BAD_ARCHIVE");
    }
    if (entryCount > extractionLimits.maxEntries) {
      throw archiveEntryCapError("zip", extractionLimits.maxEntries);
    }
    if (centralOffset + centralSize > size) {
      throw new OpenSUIInstallerError("zip central directory is truncated", "ERR_OPENSUI_BAD_ARCHIVE");
    }

    const central = Buffer.alloc(centralSize);
    if (centralSize > 0) await readExactAt(handle, central, centralOffset);
    const entries = [];
    let offset = 0;
    for (let index = 0; index < entryCount; index += 1) {
      if (offset + 46 > central.length || central.readUInt32LE(offset) !== 0x02014b50) {
        throw new OpenSUIInstallerError("zip central directory is malformed", "ERR_OPENSUI_BAD_ARCHIVE");
      }
      const flags = central.readUInt16LE(offset + 8);
      const compressionMethod = central.readUInt16LE(offset + 10);
      const compressedSize = central.readUInt32LE(offset + 20);
      const uncompressedSize = central.readUInt32LE(offset + 24);
      const fileNameLength = central.readUInt16LE(offset + 28);
      const extraLength = central.readUInt16LE(offset + 30);
      const commentLength = central.readUInt16LE(offset + 32);
      const externalAttributes = central.readUInt32LE(offset + 38);
      const localHeaderOffset = central.readUInt32LE(offset + 42);
      const nameStart = offset + 46;
      const nameEnd = nameStart + fileNameLength;
      if (nameEnd > central.length) {
        throw new OpenSUIInstallerError("zip entry name is truncated", "ERR_OPENSUI_BAD_ARCHIVE");
      }
      entries.push({
        name: central.subarray(nameStart, nameEnd).toString("utf8"),
        flags,
        compressionMethod,
        compressedSize,
        uncompressedSize,
        externalAttributes,
        localHeaderOffset,
      });
      offset = nameEnd + extraLength + commentLength;
    }
    return entries;
  } finally {
    await handle.close();
  }
}

function validateZipEntries(entries, extractionLimits) {
  const seen = new Set();
  let declaredUncompressedBytes = 0;
  if (entries.length > extractionLimits.maxEntries) {
    throw archiveEntryCapError("zip", extractionLimits.maxEntries);
  }
  for (const entry of entries) {
    const normalizedName = validateZipEntryName(entry.name);
    if (seen.has(normalizedName)) {
      throw new OpenSUIInstallerError(`zip archive contains duplicate entry '${entry.name}'`, "ERR_OPENSUI_UNSAFE_ARCHIVE");
    }
    seen.add(normalizedName);
    if ((entry.flags & (0x1 | 0x40 | 0x2000)) !== 0) {
      throw new OpenSUIInstallerError(`zip entry '${entry.name}' is encrypted`, "ERR_OPENSUI_UNSAFE_ARCHIVE");
    }
    if (
      entry.compressedSize === 0xffffffff ||
      entry.uncompressedSize === 0xffffffff ||
      entry.localHeaderOffset === 0xffffffff
    ) {
      throw new OpenSUIInstallerError(
        `zip entry '${entry.name}' requires unsupported zip64 metadata`,
        "ERR_OPENSUI_BAD_ARCHIVE",
      );
    }
    if (entry.compressionMethod !== 0 && entry.compressionMethod !== 8) {
      throw new OpenSUIInstallerError(
        `zip entry '${entry.name}' uses unsupported compression method ${entry.compressionMethod}`,
        "ERR_OPENSUI_BAD_ARCHIVE",
      );
    }

    const unixMode = entry.externalAttributes >>> 16;
    const type = unixMode & 0xf000;
    const isDirectory = normalizedName.endsWith("/");
    if (type === 0xa000) {
      throw new OpenSUIInstallerError(`zip entry '${entry.name}' is a symbolic link`, "ERR_OPENSUI_UNSAFE_ARCHIVE");
    }
    if (unixMode !== 0) {
      if (isDirectory && type !== 0x4000 && type !== 0) {
        throw new OpenSUIInstallerError(`zip entry '${entry.name}' has a non-directory type`, "ERR_OPENSUI_UNSAFE_ARCHIVE");
      }
      if (!isDirectory && type !== 0x8000 && type !== 0) {
        throw new OpenSUIInstallerError(`zip entry '${entry.name}' is not a regular file`, "ERR_OPENSUI_UNSAFE_ARCHIVE");
      }
    }

    if (!isDirectory) {
      declaredUncompressedBytes += entry.uncompressedSize;
      if (declaredUncompressedBytes > extractionLimits.maxUncompressedBytes) {
        throw archiveByteCapError("zip archive declared file data", extractionLimits.maxUncompressedBytes);
      }
    }
  }
}

export async function extractZipArchive(archivePath, destinationDir, limits = undefined) {
  const extractionLimits = normalizeExtractionLimits(limits);
  await fsp.mkdir(destinationDir, { recursive: true });
  const root = path.resolve(destinationDir);
  const archiveStat = await fsp.stat(archivePath);
  const entries = await readZipEntries(archivePath, extractionLimits);
  validateZipEntries(entries, extractionLimits);
  const extracted = [];
  let totalUncompressedBytes = 0;

  for (const entry of entries) {
    const normalizedName = validateZipEntryName(entry.name);
    const destination = safeDestinationPath(root, normalizedName);
    if (normalizedName.endsWith("/")) {
      await fsp.mkdir(destination, { recursive: true });
      continue;
    }

    const localHeader = Buffer.alloc(30);
    // Read each local header with a short-lived handle so asynchronous extraction does
    // not depend on platform-specific fd sharing semantics.
    const handle = await fsp.open(archivePath, "r");
    let dataStart;
    try {
      await readExactAt(handle, localHeader, entry.localHeaderOffset);
      if (localHeader.readUInt32LE(0) !== 0x04034b50) {
        throw new OpenSUIInstallerError(`zip local header for '${entry.name}' is malformed`, "ERR_OPENSUI_BAD_ARCHIVE");
      }
      const localNameLength = localHeader.readUInt16LE(26);
      const localExtraLength = localHeader.readUInt16LE(28);
      dataStart = entry.localHeaderOffset + 30 + localNameLength + localExtraLength;
    } finally {
      await handle.close();
    }
    if (!Number.isSafeInteger(dataStart) || dataStart + entry.compressedSize > archiveStat.size) {
      throw new OpenSUIInstallerError(`zip entry '${entry.name}' file data is truncated`, "ERR_OPENSUI_BAD_ARCHIVE");
    }

    await fsp.mkdir(path.dirname(destination), { recursive: true });
    const totalBeforeEntry = totalUncompressedBytes;
    if (entry.compressedSize === 0) {
      if (entry.uncompressedSize !== 0) {
        throw new OpenSUIInstallerError(
          `zip entry '${entry.name}' has no compressed data but declares a non-empty uncompressed size`,
          "ERR_OPENSUI_BAD_ARCHIVE",
        );
      }
      await fsp.writeFile(destination, Buffer.alloc(0));
    } else {
      const source = fs.createReadStream(archivePath, {
        start: dataStart,
        end: dataStart + entry.compressedSize - 1,
      });
      const byteState = { totalBytes: totalUncompressedBytes };
      const byteCap = createUncompressedByteCapTransform(
        byteState,
        extractionLimits.maxUncompressedBytes,
        "zip archive uncompressed file data",
      );
      const output = fs.createWriteStream(destination, { mode: 0o600 });
      if (entry.compressionMethod === 8) {
        await pipeline(source, zlib.createInflateRaw(), byteCap, output);
      } else {
        await pipeline(source, byteCap, output);
      }
      totalUncompressedBytes = byteState.totalBytes;
    }

    const entryUncompressedBytes = totalUncompressedBytes - totalBeforeEntry;
    if (entryUncompressedBytes !== entry.uncompressedSize) {
      throw new OpenSUIInstallerError(
        `zip entry '${entry.name}' uncompressed size does not match its central-directory metadata`,
        "ERR_OPENSUI_BAD_ARCHIVE",
      );
    }

    const unixMode = entry.externalAttributes >>> 16;
    if ((unixMode & 0x8000) !== 0) {
      await fsp.chmod(destination, unixMode & 0o777 || 0o600);
    }
    extracted.push(normalizedName);
  }

  return extracted;
}

export async function extractArchive(archivePath, destinationDir, archiveKind = undefined, extractionLimits = undefined) {
  const kind = archiveKind ?? (archivePath.endsWith(".zip") ? "zip" : "tar.gz");
  if (kind === "zip") return extractZipArchive(archivePath, destinationDir, extractionLimits);
  if (kind === "tar.gz" || kind === "tgz") return extractTarArchive(archivePath, destinationDir, extractionLimits);
  throw new OpenSUIInstallerError(`unsupported archive kind '${kind}'`, "ERR_OPENSUI_BAD_ARCHIVE");
}

export function isLoopbackHttpUrl(value) {
  let url;
  try {
    url = value instanceof URL ? value : new URL(value);
  } catch {
    return false;
  }
  return url.protocol === "http:" && (url.hostname === "127.0.0.1" || url.hostname === "localhost");
}

export function assertSecureUrl(value, options = {}) {
  const { allowLoopbackHttp = false } = options;
  let url;
  try {
    url = value instanceof URL ? new URL(value.href) : new URL(value);
  } catch {
    throw new OpenSUIInstallerError(`invalid URL '${value}'`, "ERR_OPENSUI_BAD_URL");
  }
  if (url.username || url.password) {
    throw new OpenSUIInstallerError("release URLs must not contain embedded credentials", "ERR_OPENSUI_UNSAFE_URL");
  }
  if (url.protocol === "https:") return url;
  if (url.protocol === "http:" && allowLoopbackHttp && isLoopbackHttpUrl(url)) return url;
  throw new OpenSUIInstallerError(
    `refusing non-HTTPS release URL '${url.href}'`,
    "ERR_OPENSUI_UNSAFE_URL",
  );
}

export function resolveReleaseBaseUrl(env = process.env) {
  const explicit = Object.prototype.hasOwnProperty.call(env, "OPENSUI_INSTALL_BASE_URL");
  const raw = explicit ? env.OPENSUI_INSTALL_BASE_URL : DEFAULT_RELEASE_BASE_URL;
  if (typeof raw !== "string" || raw.trim() === "") {
    throw new OpenSUIInstallerError("OPENSUI_INSTALL_BASE_URL is set but empty", "ERR_OPENSUI_BAD_URL");
  }
  const baseUrl = raw.trim().replace(/\/+$/u, "");
  const url = assertSecureUrl(baseUrl, {
    allowLoopbackHttp: explicit && isLoopbackHttpUrl(baseUrl),
  });
  return Object.freeze({
    baseUrl: url.href.replace(/\/+$/u, ""),
    explicit,
    allowLoopbackHttp: explicit && isLoopbackHttpUrl(url),
  });
}

export function assertArchiveFileName(fileName) {
  if (typeof fileName !== "string" || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(fileName)) {
    throw new OpenSUIInstallerError(`unsafe release asset filename '${fileName}'`, "ERR_OPENSUI_BAD_FILENAME");
  }
  return fileName;
}

export function releaseAssetUrl(baseUrl, version, fileName) {
  const safeFileName = assertArchiveFileName(fileName);
  const normalizedBase = String(baseUrl).replace(/\/+$/u, "");
  if (version === undefined || version === null || version === "") {
    return `${normalizedBase}/latest/download/${safeFileName}`;
  }
  return `${normalizedBase}/download/${normalizeReleaseVersion(version)}/${safeFileName}`;
}

export function cacheBinaryFileNames(version, targetTriple, binaryName) {
  const bare = bareReleaseVersion(version);
  const executableSuffix = binaryName.endsWith(".exe") ? ".exe" : "";
  return [
    `opensui-${bare}-${targetTriple}${executableSuffix}`,
    `opensui-v${bare}-${targetTriple}${executableSuffix}`,
    `opensui-${bare}${executableSuffix}`,
    `opensui-v${bare}${executableSuffix}`,
  ];
}

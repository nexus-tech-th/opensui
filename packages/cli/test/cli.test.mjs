import test from "node:test";
import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import fsp from "node:fs/promises";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { gzipSync } from "node:zlib";

import {
  CHECKSUM_MANIFEST,
  MAX_ARCHIVE_ENTRIES,
  MAX_ARCHIVE_UNCOMPRESSED_BYTES,
  PACKAGE_VERSION,
  PLATFORM_MATRIX,
  archiveFileName,
  cacheBinaryFileNames,
  detectRuntimeEnvironment,
  extractArchive,
  getPlatformInfo,
  isSafeArchiveEntryName,
  parseSha256Sums,
  validateArchiveEntryName,
  verifySha256,
} from "../lib/platform.mjs";
import {
  binaryCacheDirectory,
  isExecutableFile,
  launchBinary,
  resolveBinary,
  resolveCachedBinary,
  resolveEnvBinary,
  resolveOptionalPackageBinary,
} from "../lib/launcher.mjs";

const execFileAsync = promisify(execFile);

async function tempDir(t, prefix) {
  const directory = await fsp.mkdtemp(path.join(os.tmpdir(), prefix));
  t.after(async () => {
    await fsp.rm(directory, { recursive: true, force: true });
  });
  return directory;
}

function sha256Hex(buffer) {
  return createHash("sha256").update(buffer).digest("hex");
}

function crc32(buffer) {
  let crc = 0xffffffff;
  for (const byte of buffer) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit += 1) {
      crc = (crc >>> 1) ^ (0xedb88320 & -(crc & 1));
    }
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function writeTarOctal(header, value, offset, length) {
  const text = value.toString(8).padStart(length - 1, "0");
  header.write(text, offset, length - 1, "ascii");
  header[offset + length - 1] = 0;
}

function createTarArchive(entries) {
  const parts = [];
  for (const entry of entries) {
    const data = Buffer.isBuffer(entry.data) ? entry.data : Buffer.from(entry.data ?? "");
    const header = Buffer.alloc(512);
    header.write(entry.name, 0, Math.min(Buffer.byteLength(entry.name), 100), "utf8");
    writeTarOctal(header, entry.mode ?? 0o755, 100, 8);
    writeTarOctal(header, 0, 108, 8);
    writeTarOctal(header, 0, 116, 8);
    writeTarOctal(header, data.length, 124, 12);
    writeTarOctal(header, 0, 136, 12);
    header.fill(0x20, 148, 156);
    header.write(entry.type ?? "0", 156, 1, "ascii");
    if (entry.linkName) header.write(entry.linkName, 157, Math.min(Buffer.byteLength(entry.linkName), 100), "utf8");
    header.write("ustar\0", 257, 6, "ascii");
    header.write("00", 263, 2, "ascii");
    let checksum = 0;
    for (const byte of header) checksum += byte;
    header.write(checksum.toString(8).padStart(6, "0"), 148, 6, "ascii");
    header[154] = 0;
    header[155] = 0x20;
    parts.push(header);
    if ((entry.type ?? "0") !== "5") {
      parts.push(data);
      const padding = (512 - (data.length % 512)) % 512;
      if (padding) parts.push(Buffer.alloc(padding));
    }
  }
  parts.push(Buffer.alloc(1024));
  return Buffer.concat(parts);
}

function createStoredZip(entries) {
  const localParts = [];
  const centralParts = [];
  let offset = 0;

  for (const entry of entries) {
    const name = Buffer.from(entry.name, "utf8");
    const data = Buffer.isBuffer(entry.data) ? entry.data : Buffer.from(entry.data);
    const crc = crc32(data);

    const local = Buffer.alloc(30);
    local.writeUInt32LE(0x04034b50, 0);
    local.writeUInt16LE(20, 4);
    local.writeUInt16LE(0, 6);
    local.writeUInt16LE(0, 8);
    local.writeUInt16LE(0, 10);
    local.writeUInt16LE(0, 12);
    local.writeUInt32LE(crc, 14);
    local.writeUInt32LE(data.length, 18);
    local.writeUInt32LE(data.length, 22);
    local.writeUInt16LE(name.length, 26);
    local.writeUInt16LE(0, 28);
    localParts.push(local, name, data);

    const central = Buffer.alloc(46);
    central.writeUInt32LE(0x02014b50, 0);
    central.writeUInt16LE(20, 4);
    central.writeUInt16LE(20, 6);
    central.writeUInt16LE(0, 8);
    central.writeUInt16LE(0, 10);
    central.writeUInt16LE(0, 12);
    central.writeUInt16LE(0, 14);
    central.writeUInt32LE(crc, 16);
    central.writeUInt32LE(data.length, 20);
    central.writeUInt32LE(data.length, 24);
    central.writeUInt16LE(name.length, 28);
    central.writeUInt16LE(0, 30);
    central.writeUInt16LE(0, 32);
    central.writeUInt16LE(0, 34);
    central.writeUInt16LE(0, 36);
    central.writeUInt32LE((0o100755 << 16) >>> 0, 38);
    central.writeUInt32LE(offset, 42);
    centralParts.push(central, name);

    offset += local.length + name.length + data.length;
  }

  const centralDirectory = Buffer.concat(centralParts);
  const end = Buffer.alloc(22);
  end.writeUInt32LE(0x06054b50, 0);
  end.writeUInt16LE(0, 4);
  end.writeUInt16LE(0, 6);
  end.writeUInt16LE(entries.length, 8);
  end.writeUInt16LE(entries.length, 10);
  end.writeUInt32LE(centralDirectory.length, 12);
  end.writeUInt32LE(offset, 16);
  end.writeUInt16LE(0, 20);
  return Buffer.concat([...localParts, centralDirectory, end]);
}

test("platform matrix maps every supported Node platform to the canonical release contract", () => {
  assert.equal(Object.keys(PLATFORM_MATRIX).length, 5);
  assert.deepEqual(
    Object.keys(PLATFORM_MATRIX).sort(),
    ["darwin:arm64", "darwin:x64", "linux:arm64", "linux:x64", "win32:x64"].sort(),
  );

  assert.equal(getPlatformInfo("linux", "x64").targetTriple, "x86_64-unknown-linux-gnu");
  assert.equal(getPlatformInfo("linux", "arm64").targetTriple, "aarch64-unknown-linux-gnu");
  assert.equal(getPlatformInfo("darwin", "arm64").targetTriple, "aarch64-apple-darwin");
  assert.equal(getPlatformInfo("darwin", "x64").targetTriple, "x86_64-apple-darwin");
  assert.equal(getPlatformInfo("win32", "x64").targetTriple, "x86_64-pc-windows-msvc");

  assert.equal(
    archiveFileName("0.1.0", "x86_64-unknown-linux-gnu"),
    "opensui-v0.1.0-x86_64-unknown-linux-gnu.tar.gz",
  );
  assert.equal(
    archiveFileName("v0.1.0", "x86_64-pc-windows-msvc"),
    "opensui-v0.1.0-x86_64-pc-windows-msvc.zip",
  );
  assert.equal(getPlatformInfo("linux", "x64").packageName, "@opensui/cli-linux-x64");
  assert.throws(() => getPlatformInfo("freebsd", "x64"), /unsupported platform/);
});

test("PACKAGE_VERSION is dynamically synchronized with packages/cli/package.json", () => {
  const packageJson = JSON.parse(fs.readFileSync(new URL("../package.json", import.meta.url), "utf8"));
  assert.equal(PACKAGE_VERSION, packageJson.version);
  assert.match(PACKAGE_VERSION, /^[0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.-]+)*$/);
  assert.equal(MAX_ARCHIVE_ENTRIES, 16);
  assert.equal(MAX_ARCHIVE_UNCOMPRESSED_BYTES, 256 * 1024 * 1024);
});

test("runtime environment detection distinguishes headless SSH, container, WSL, and desktop", () => {
  const ssh = detectRuntimeEnvironment(
    { SSH_CONNECTION: "10.0.0.2 22 10.0.0.1 443", DISPLAY: "", WAYLAND_DISPLAY: "", OPENSUI_TEST_CONTAINER: "0", OPENSUI_TEST_WSL: "0" },
    {},
    "linux",
    "x64",
  );
  assert.equal(ssh.profile, "headless-server");
  assert.equal(ssh.isSsh, true);
  assert.equal(ssh.headless, true);

  const container = detectRuntimeEnvironment(
    { SSH_CONNECTION: "", DISPLAY: ":0", OPENSUI_TEST_WSL: "0" },
    { "/.dockerenv": true },
    "linux",
    "x64",
  );
  assert.equal(container.profile, "container");
  assert.equal(container.isContainer, true);

  const wsl = detectRuntimeEnvironment(
    { SSH_CONNECTION: "", DISPLAY: "", OPENSUI_TEST_CONTAINER: "0" },
    { procVersion: "Linux version 5.15.90.1-microsoft-standard-WSL2" },
    "linux",
    "x64",
  );
  assert.equal(wsl.profile, "wsl");
  assert.equal(wsl.isWsl, true);

  const desktop = detectRuntimeEnvironment(
    { SSH_CONNECTION: "", DISPLAY: ":0", WAYLAND_DISPLAY: "", OPENSUI_TEST_CONTAINER: "0", OPENSUI_TEST_WSL: "0" },
    {},
    "linux",
    "x64",
  );
  assert.equal(desktop.profile, "desktop");
  assert.equal(desktop.headless, false);

  const ci = detectRuntimeEnvironment(
    { CI: "true", SSH_CONNECTION: "", DISPLAY: ":0", WAYLAND_DISPLAY: "", OPENSUI_TEST_CONTAINER: "0", OPENSUI_TEST_WSL: "0" },
    {},
    "linux",
    "x64",
  );
  assert.equal(ci.profile, "headless-server");
  assert.equal(ci.isCi, true);
  assert.equal(ci.hasDisplay, false);
  assert.equal(ci.mode, "server");

  const githubActions = detectRuntimeEnvironment(
    { GITHUB_ACTIONS: "true", SSH_CONNECTION: "", DISPLAY: ":0", WAYLAND_DISPLAY: "", OPENSUI_TEST_CONTAINER: "0", OPENSUI_TEST_WSL: "0" },
    {},
    "linux",
    "x64",
  );
  assert.equal(githubActions.profile, "headless-server");
  assert.equal(githubActions.isCi, true);
});

test("strict SHA256SUMS parser accepts exact entries and rejects malformed input", () => {
  const digest = "a".repeat(64);
  assert.equal(parseSha256Sums(`${digest}  opensui-v0.1.0-x86_64-unknown-linux-gnu.tar.gz\n`, "opensui-v0.1.0-x86_64-unknown-linux-gnu.tar.gz"), digest);
  assert.equal(parseSha256Sums(`${digest}  other.tar.gz\n`, "missing.tar.gz"), null);
  assert.throws(() => parseSha256Sums(`${digest} opensui.tar.gz\n`, "opensui.tar.gz"), /malformed/);
  assert.throws(() => parseSha256Sums(`${digest.toUpperCase()}  opensui.tar.gz\n`, "opensui.tar.gz"), /malformed/);
  assert.throws(
    () => parseSha256Sums(`${digest}  opensui.tar.gz\n${"b".repeat(64)}  opensui.tar.gz\n`, "opensui.tar.gz"),
    /duplicate/,
  );
});

test("verifySha256 uses constant-time comparison and fails closed on mismatch", async (t) => {
  const dir = await tempDir(t, "opensui-sha-test-");
  const file = path.join(dir, "artifact.bin");
  await fsp.writeFile(file, "verified bytes\n");
  const digest = sha256Hex(Buffer.from("verified bytes\n"));
  assert.equal(await verifySha256(file, digest), true);
  await assert.rejects(verifySha256(file, "0".repeat(64)), (error) => {
    assert.equal(error.code, "ERR_OPENSUI_CHECKSUM_MISMATCH");
    assert.match(error.message, /checksum mismatch/i);
    return true;
  });
  await assert.rejects(verifySha256(file, "A".repeat(64)), /64 lowercase/);
});

test("archive entry validation accepts safe relative paths and rejects traversal or absolute paths", () => {
  assert.equal(validateArchiveEntryName("opensui"), "opensui");
  assert.equal(validateArchiveEntryName("nested/opensui"), "nested/opensui");
  assert.equal(isSafeArchiveEntryName("nested/opensui"), true);
  for (const bad of ["../evil", "nested/../../evil", "/tmp/evil", "C:\\evil", "..", "nested//../evil", "bad\0name"]) {
    assert.equal(isSafeArchiveEntryName(bad, { windows: true }), false, bad);
  }
});

test("tar.gz extraction rejects path traversal and symbolic links fail-closed", async (t) => {
  const dir = await tempDir(t, "opensui-tar-test-");
  const traversalArchive = path.join(dir, "traversal.tar.gz");
  const symlinkArchive = path.join(dir, "symlink.tar.gz");
  await fsp.writeFile(traversalArchive, gzipSync(createTarArchive([{ name: "../evil", data: "evil" }])));
  await fsp.writeFile(
    symlinkArchive,
    gzipSync(createTarArchive([{ name: "opensui", type: "2", linkName: "/etc/passwd", data: "" }])),
  );

  await assert.rejects(extractArchive(traversalArchive, path.join(dir, "traversal-out"), "tar.gz"), /unsafe path/);
  assert.equal(fs.existsSync(path.join(dir, "evil")), false);
  await assert.rejects(extractArchive(symlinkArchive, path.join(dir, "symlink-out"), "tar.gz"), /non-regular/);
});

test("zip extraction validates entries before extraction and rejects traversal fail-closed", async (t) => {
  const dir = await tempDir(t, "opensui-zip-test-");
  const goodZip = path.join(dir, "good.zip");
  const badZip = path.join(dir, "bad.zip");
  await fsp.writeFile(goodZip, createStoredZip([{ name: "opensui.exe", data: "MZ fake binary" }]));
  await fsp.writeFile(badZip, createStoredZip([{ name: "../evil.exe", data: "evil" }]));

  const goodOut = path.join(dir, "good-out");
  const extracted = await extractArchive(goodZip, goodOut, "zip");
  assert.deepEqual(extracted, ["opensui.exe"]);
  assert.equal(await fsp.readFile(path.join(goodOut, "opensui.exe"), "utf8"), "MZ fake binary");

  await assert.rejects(extractArchive(badZip, path.join(dir, "bad-out"), "zip"), /unsafe path/);
  assert.equal(fs.existsSync(path.join(dir, "evil.exe")), false);
});

test("tar extraction enforces entry-count and uncompressed-byte caps", async (t) => {
  const dir = await tempDir(t, "opensui-tar-limit-test-");
  const manyEntriesArchive = path.join(dir, "many.tar");
  const oversizedArchive = path.join(dir, "oversized.tar");
  const oversizedGzipArchive = path.join(dir, "oversized.tar.gz");
  await fsp.writeFile(
    manyEntriesArchive,
    createTarArchive([
      { name: "opensui", data: "one" },
      { name: "two", data: "two" },
      { name: "three", data: "three" },
    ]),
  );
  const oversizedTar = createTarArchive([{ name: "opensui", data: Buffer.alloc(9, 0x41) }]);
  await fsp.writeFile(oversizedArchive, oversizedTar);
  await fsp.writeFile(oversizedGzipArchive, gzipSync(oversizedTar));

  await assert.rejects(
    extractArchive(manyEntriesArchive, path.join(dir, "many-out"), "tar.gz", {
      maxEntries: 2,
      maxUncompressedBytes: 4096,
    }),
    (error) => {
      assert.equal(error.code, "ERR_OPENSUI_TOO_MANY_ARCHIVE_ENTRIES");
      assert.match(error.message, /entry safety cap/);
      return true;
    },
  );
  await assert.rejects(
    extractArchive(oversizedArchive, path.join(dir, "oversized-out"), "tar.gz", {
      maxEntries: 16,
      maxUncompressedBytes: 8,
    }),
    (error) => {
      assert.equal(error.code, "ERR_OPENSUI_ARCHIVE_TOO_LARGE");
      assert.match(error.message, /uncompressed safety cap/);
      return true;
    },
  );
  await assert.rejects(
    extractArchive(oversizedGzipArchive, path.join(dir, "oversized-gzip-out"), "tar.gz", {
      maxEntries: 16,
      maxUncompressedBytes: 8,
    }),
    (error) => {
      assert.equal(error.code, "ERR_OPENSUI_ARCHIVE_TOO_LARGE");
      assert.match(error.message, /uncompressed safety cap/);
      return true;
    },
  );
});

test("zip extraction enforces entry-count and streaming uncompressed-byte caps", async (t) => {
  const dir = await tempDir(t, "opensui-zip-limit-test-");
  const manyEntriesArchive = path.join(dir, "many.zip");
  const forgedSizeArchive = path.join(dir, "forged-size.zip");
  await fsp.writeFile(
    manyEntriesArchive,
    createStoredZip([
      { name: "opensui.exe", data: "one" },
      { name: "two.exe", data: "two" },
      { name: "three.exe", data: "three" },
    ]),
  );

  const forgedData = Buffer.alloc(32, 0x41);
  const forgedZip = Buffer.from(
    createStoredZip([{ name: "opensui.exe", data: forgedData }]),
  );
  const nameLength = Buffer.byteLength("opensui.exe");
  const centralOffset = 30 + nameLength + forgedData.length;
  forgedZip.writeUInt32LE(1, 22);
  forgedZip.writeUInt32LE(1, centralOffset + 24);
  await fsp.writeFile(forgedSizeArchive, forgedZip);

  await assert.rejects(
    extractArchive(manyEntriesArchive, path.join(dir, "many-out"), "zip", {
      maxEntries: 2,
      maxUncompressedBytes: 1024,
    }),
    (error) => {
      assert.equal(error.code, "ERR_OPENSUI_TOO_MANY_ARCHIVE_ENTRIES");
      assert.match(error.message, /entry safety cap/);
      return true;
    },
  );
  await assert.rejects(
    extractArchive(forgedSizeArchive, path.join(dir, "forged-out"), "zip", {
      maxEntries: 16,
      maxUncompressedBytes: 8,
    }),
    (error) => {
      assert.equal(error.code, "ERR_OPENSUI_ARCHIVE_TOO_LARGE");
      assert.match(error.message, /uncompressed safety cap/);
      return true;
    },
  );
});

async function writeFakeNativeBinary(stagingDir, binaryName) {
  const binaryPath = path.join(stagingDir, binaryName);
  const script = [
    "#!/bin/sh",
    'if [ "${1:-}" = "exit-code" ]; then exit "${2:-0}"; fi',
    'if [ "${1:-}" = "init" ]; then exit 0; fi',
    "exit 0",
    "",
  ].join("\n");
  await fsp.writeFile(binaryPath, binaryName.endsWith(".exe") ? "MZ fake binary" : script, { mode: 0o755 });
  await fsp.chmod(binaryPath, 0o755);
  return binaryPath;
}

async function createMockRelease(t, options = {}) {
  const info = getPlatformInfo();
  const version = "v0.1.0";
  const archiveName = archiveFileName(version, info);
  const root = await tempDir(t, "opensui-mock-release-");
  const releaseDir = path.join(root, "download", version);
  await fsp.mkdir(releaseDir, { recursive: true });
  const staging = path.join(root, "staging");
  await fsp.mkdir(staging, { recursive: true });
  await writeFakeNativeBinary(staging, info.binaryName);

  const archivePath = path.join(releaseDir, archiveName);
  if (info.archiveExtension === "zip") {
    const binary = await fsp.readFile(path.join(staging, info.binaryName));
    await fsp.writeFile(archivePath, createStoredZip([{ name: info.binaryName, data: binary }]));
  } else {
    await execFileAsync("tar", ["-czf", archivePath, "-C", staging, info.binaryName]);
  }

  const originalArchive = await fsp.readFile(archivePath);
  const checksum = `${sha256Hex(originalArchive)}  ${archiveName}\n`;
  await fsp.writeFile(path.join(releaseDir, CHECKSUM_MANIFEST), checksum);

  if (options.tamper) {
    const tampered = Buffer.from(originalArchive);
    tampered[Math.min(20, tampered.length - 1)] ^= 0x01;
    await fsp.writeFile(archivePath, tampered);
  }

  return { root, releaseDir, archiveName, info, version };
}

async function startReleaseServer(t, releaseRoot, archiveName) {
  const server = http.createServer((request, response) => {
    const url = new URL(request.url ?? "/", "http://127.0.0.1");
    const allowed = new Map([
      [`/download/v0.1.0/${CHECKSUM_MANIFEST}`, path.join(releaseRoot, "download", "v0.1.0", CHECKSUM_MANIFEST)],
      [`/download/v0.1.0/${archiveName}`, path.join(releaseRoot, "download", "v0.1.0", archiveName)],
    ]);
    const filePath = allowed.get(url.pathname);
    if (!filePath) {
      response.writeHead(404);
      response.end("not found");
      return;
    }
    response.writeHead(200, { "content-type": "application/octet-stream" });
    fs.createReadStream(filePath).pipe(response);
  });
  await new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", resolve);
  });
  t.after(async () => {
    if (server.listening) await new Promise((resolve) => server.close(resolve));
  });
  return { server, baseUrl: `http://127.0.0.1:${server.address().port}` };
}

function noOptionalPackageResolve() {
  throw new Error("optional package intentionally unavailable in this test");
}

test("launcher downloads over explicit loopback HTTP, verifies SHA-256, caches, and forwards exit codes", async (t) => {
  const release = await createMockRelease(t);
  const { server, baseUrl } = await startReleaseServer(t, release.root, release.archiveName);
  const home = await tempDir(t, "opensui-cli-home-");
  const env = {
    HOME: home,
    USERPROFILE: home,
    PATH: process.env.PATH ?? "",
    OPENSUI_INSTALL_BASE_URL: baseUrl,
    OPENSUI_VERSION: release.version,
  };

  const binary = await resolveBinary({ env, requireResolve: noOptionalPackageResolve });
  const expectedName = cacheBinaryFileNames(release.version, release.info.targetTriple, release.info.binaryName)[0];
  assert.equal(path.basename(binary), expectedName);
  assert.equal(binary, path.join(binaryCacheDirectory(env), expectedName));
  assert.equal(await isExecutableFile(binary), true);

  // Once cached, resolution must not need the release server at all.
  await new Promise((resolve) => server.close(resolve));
  const cached = await resolveBinary({ env, requireResolve: noOptionalPackageResolve });
  assert.equal(cached, binary);
  assert.equal(await resolveCachedBinary(release.info, release.version, env), binary);

  const exitCode = process.platform === "win32" ? 0 : await launchBinary(binary, ["exit-code", "7"], { env });
  if (process.platform !== "win32") {
    assert.equal(exitCode, 7);

    const shimExitCode = await new Promise((resolve, reject) => {
      const shimPath = fileURLToPath(new URL("../bin/opensui.js", import.meta.url));
      const child = spawn(process.execPath, [shimPath, "exit-code", "9"], {
        env: { ...process.env, ...env, OPENSUI_BIN: binary },
        stdio: "ignore",
      });
      child.once("error", reject);
      child.once("exit", (code) => resolve(code));
    });
    assert.equal(shimExitCode, 9);
  }
});

test("launcher fail-closed rejects a tampered archive and does not cache its binary", async (t) => {
  const release = await createMockRelease(t, { tamper: true });
  const { baseUrl } = await startReleaseServer(t, release.root, release.archiveName);
  const home = await tempDir(t, "opensui-cli-tamper-home-");
  const env = {
    HOME: home,
    USERPROFILE: home,
    PATH: process.env.PATH ?? "",
    OPENSUI_INSTALL_BASE_URL: baseUrl,
    OPENSUI_VERSION: release.version,
  };

  await assert.rejects(
    resolveBinary({ env, requireResolve: noOptionalPackageResolve }),
    (error) => {
      assert.equal(error.code, "ERR_OPENSUI_CHECKSUM_MISMATCH");
      assert.match(error.message, /checksum mismatch/i);
      return true;
    },
  );

  const cacheDir = binaryCacheDirectory(env);
  const cacheEntries = fs.existsSync(cacheDir) ? await fsp.readdir(cacheDir) : [];
  assert.deepEqual(cacheEntries.filter((name) => name.startsWith("opensui-")), []);
});

test("offline or unpublished release errors explain install.sh --from-source fallback", async (t) => {
  const home = await tempDir(t, "opensui-cli-offline-home-");
  const probe = http.createServer();
  await new Promise((resolve, reject) => {
    probe.once("error", reject);
    probe.listen(0, "127.0.0.1", resolve);
  });
  const unusedPort = probe.address().port;
  await new Promise((resolve) => probe.close(resolve));
  const env = {
    HOME: home,
    USERPROFILE: home,
    OPENSUI_INSTALL_BASE_URL: `http://127.0.0.1:${unusedPort}`,
    OPENSUI_VERSION: "v0.1.0",
  };

  await assert.rejects(resolveBinary({ env, requireResolve: noOptionalPackageResolve }), (error) => {
    assert.equal(error.code, "ERR_OPENSUI_RELEASE_UNAVAILABLE");
    assert.match(error.message, /install\.sh --from-source/);
    assert.match(error.message, /may not be published yet|unreachable/);
    return true;
  });
});

test("binary resolution honors OPENSUI_BIN and injected optional package before cache/download", async (t) => {
  const dir = await tempDir(t, "opensui-resolution-test-");
  const override = path.join(dir, "custom-opensui");
  await writeFakeNativeBinary(dir, "custom-opensui");
  assert.equal(await resolveEnvBinary({ OPENSUI_BIN: override }), override);

  const packageRoot = path.join(dir, "package");
  await fsp.mkdir(path.join(packageRoot, "bin"), { recursive: true });
  await fsp.writeFile(path.join(packageRoot, "package.json"), JSON.stringify({ name: "@opensui/cli-linux-x64" }));
  const packaged = path.join(packageRoot, "bin", getPlatformInfo().binaryName);
  await fsp.copyFile(override, packaged);
  await fsp.chmod(packaged, 0o755);

  const resolvedPackage = await resolveOptionalPackageBinary(getPlatformInfo(), () => path.join(packageRoot, "package.json"));
  assert.equal(resolvedPackage, packaged);

  const env = {
    HOME: path.join(dir, "home"),
    USERPROFILE: path.join(dir, "home"),
    OPENSUI_BIN: override,
    OPENSUI_VERSION: PACKAGE_VERSION,
  };
  assert.equal(await resolveBinary({ env, requireResolve: noOptionalPackageResolve }), override);
});

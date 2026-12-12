// Pack only the five canonical platform directories and the launcher from the release tag.
// Publish the same bytes in that order, including on retries after a partial publish.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { PLATFORM_MATRIX, bareReleaseVersion } from "../../packages/cli/lib/platform.mjs";

const version = bareReleaseVersion(process.env.RELEASE_TAG);
const platforms = Object.values(PLATFORM_MATRIX);
const packed = path.resolve("dist/packed");
const packages = platforms.map(({ packageName, binaryName }) => ({
  name: packageName,
  directory: path.resolve("dist/npm", packageName),
  executable: `bin/${binaryName}`,
}));
packages.push({
  name: "@opensui/cli",
  directory: path.resolve("dist/source/packages/cli"),
  executable: "bin/opensui.js",
});

function tarball(name) {
  return path.join(packed, `${name.slice(1).replace("/", "-")}-${version}.tgz`);
}

function pack() {
  for (const { name, directory, executable } of packages) {
    const manifest = JSON.parse(fs.readFileSync(path.join(directory, "package.json"), "utf8"));
    assert.equal(manifest.name, name);
    assert.equal(manifest.version, version, `wrong release version for ${name}`);
    assert.deepEqual(manifest.publishConfig, { access: "public" });
    if (name === "@opensui/cli") {
      assert.equal(manifest.bin.opensui, `./${executable}`);
      const pins = Object.fromEntries(platforms.map(({ packageName }) => [packageName, version]));
      assert.deepEqual(manifest.optionalDependencies, pins, "launcher must pin all five native packages");
    }
  }

  fs.mkdirSync(packed);
  const result = execFileSync("npm", [
    "pack", "--ignore-scripts", "--offline", "--json", "--pack-destination", packed,
    ...packages.map(({ directory }) => directory),
  ]);
  // npm 10/11 return an array and npm 12 returns a name-keyed object.
  const reports = Object.values(JSON.parse(result));
  assert.equal(reports.length, packages.length);
  const integrity = {};
  for (const { name, executable } of packages) {
    const report = reports.find((entry) => entry.name === name);
    assert.equal(report?.version, version);
    assert.equal(report.filename, path.basename(tarball(name)));
    const binary = report.files.find((file) => file.path === executable);
    assert.ok(binary?.size > 0 && (binary.mode & 0o111), `missing executable in ${name}`);
    if (name === "@opensui/cli") {
      for (const module of ["lib/launcher.mjs", "lib/platform.mjs"]) {
        assert.ok(report.files.some((file) => file.path === module), `missing ${module} in ${name}`);
      }
    }
    integrity[name] = report.integrity;
    console.log(`Packed ${name}@${version} ${report.integrity}`);
  }
  fs.appendFileSync(process.env.GITHUB_OUTPUT, `integrity=${JSON.stringify(integrity)}\n`);
}

async function publish() {
  assert.ok(process.env.NODE_AUTH_TOKEN, "NPM_TOKEN is required");
  const integrity = JSON.parse(process.env.PACKAGE_INTEGRITY);
  const registry = "https://registry.npmjs.org/";
  const pending = [];
  for (const { name } of packages) {
    const digest = createHash("sha512").update(fs.readFileSync(tarball(name))).digest("base64");
    assert.equal(`sha512-${digest}`, integrity[name], `tarball changed for ${name}`);
    const response = await fetch(registry + name.replace("/", "%2f"), {
      redirect: "error", signal: AbortSignal.timeout(30000),
    });
    if (response.status !== 404) {
      assert.ok(response.ok, `registry lookup failed for ${name} (HTTP ${response.status})`);
      const metadata = await response.json();
      assert.equal(metadata.name, name);
      const existing = metadata.versions[version];
      if (existing) {
        assert.equal(existing.dist.integrity, integrity[name], `conflicting publication of ${name}`);
        console.log(`Already published ${name}@${version} with matching integrity`);
        continue;
      }
      if (!version.includes("-")) {
        const newer = Object.keys(metadata.versions).some((v) =>
          /^\d+\.\d+\.\d+$/.test(v) && v.localeCompare(version, "en", { numeric: true }) > 0);
        assert.ok(!newer, `refusing to downgrade ${name}`);
      }
    }
    pending.push(name);
  }

  for (const name of pending) {
    execFileSync("npm", [
      "publish", "--ignore-scripts", "--provenance", "--access", "public", "--registry", registry,
      ...(version.includes("-") ? ["--tag", "next"] : []), tarball(name),
    ], { stdio: "inherit" });
  }
}

if (process.argv[2] === "pack") pack();
else if (process.argv[2] === "publish") await publish();
else throw new Error("expected pack or publish");

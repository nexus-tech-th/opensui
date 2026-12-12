// Pack only the five canonical platform directories and the launcher from the release tag.
// Publish the same bytes in that order, including on retries after a partial publish.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { GITHUB_REPO, PLATFORM_MATRIX, bareReleaseVersion } from "../../packages/cli/lib/platform.mjs";

const registry = "https://registry.npmjs.org/";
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
    assert.equal(manifest.repository?.url, `https://github.com/${GITHUB_REPO}.git`, `wrong repository for ${name}`);
    assert.ok(!manifest.private, `private package: ${name}`);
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

async function pendingPackages() {
  const integrity = JSON.parse(process.env.PACKAGE_INTEGRITY);
  const pending = [];
  for (const { name } of packages) {
    const digest = createHash("sha512").update(fs.readFileSync(tarball(name))).digest("base64");
    assert.equal(`sha512-${digest}`, integrity[name], `tarball changed for ${name}`);
    const response = await fetch(registry + name.replace("/", "%2f"), {
      redirect: "error", signal: AbortSignal.timeout(30000),
    });
    assert.notEqual(response.status, 404, `bootstrap the public package ${name} before enabling OIDC`);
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
    pending.push(name);
  }
  return pending;
}

function requireVersion(tool, actual, minimum) {
  assert.ok(/^\d+\.\d+\.\d+$/.test(actual) && actual.localeCompare(minimum, "en", { numeric: true }) >= 0,
    `npm Trusted Publishing requires ${tool} >= ${minimum}`);
}

async function publish() {
  const env = process.env;
  assert.ok(env.ENABLE_NPM_PUBLISH === "true" && env.NPM_PUBLISH_REQUESTED === "true",
    "npm publication must be enabled and explicitly requested");
  assert.ok(!env.npm_config_dry_run && !env.NPM_CONFIG_DRY_RUN, "use pack for a dry run");
  assert.ok(env.GITHUB_ACTIONS === "true" && env.RUNNER_ENVIRONMENT === "github-hosted" &&
    env.GITHUB_REPOSITORY === GITHUB_REPO && env.ACTIONS_ID_TOKEN_REQUEST_URL && env.ACTIONS_ID_TOKEN_REQUEST_TOKEN,
    "npm publication requires GitHub-hosted Actions with id-token: write");
  assert.ok((env.GITHUB_EVENT_NAME === "push" && env.GITHUB_REF === `refs/tags/v${version}`) ||
    (env.GITHUB_EVENT_NAME === "workflow_dispatch" && env.GITHUB_REF === "refs/heads/main" && !version.includes("-")),
    "unexpected npm publication ref or event");
  requireVersion("Node.js", process.versions.node, "22.14.0");

  // npm falls back to configured credentials if the OIDC exchange fails. Isolate
  // project, user and global config and pass only the OIDC and provenance context.
  const cwd = fs.mkdtempSync(path.join(os.tmpdir(), "opensui-npm-"));
  try {
    const npmEnv = { HOME: cwd };
    for (const key of [
      "PATH", "CI", "ACTIONS_ID_TOKEN_REQUEST_URL", "ACTIONS_ID_TOKEN_REQUEST_TOKEN", "RUNNER_ENVIRONMENT",
      "GITHUB_ACTIONS", "GITHUB_EVENT_NAME", "GITHUB_REF", "GITHUB_REPOSITORY", "GITHUB_REPOSITORY_ID",
      "GITHUB_REPOSITORY_OWNER_ID", "GITHUB_RUN_ATTEMPT", "GITHUB_RUN_ID", "GITHUB_SERVER_URL", "GITHUB_SHA",
      "GITHUB_WORKFLOW_REF",
    ]) npmEnv[key] = env[key];
    // An explicit prefix also prevents npm walking up to a parent project's .npmrc.
    const npm = (command, args, stdio) => execFileSync("npm", [command, "--prefix", cwd, ...args],
      { cwd, env: npmEnv, stdio });
    requireVersion("npm", npm("--version", []).toString().trim(), "11.5.1");

    for (const name of await pendingPackages()) {
      npm("publish", [
        "--ignore-scripts", "--provenance", "--access", "public", "--registry", registry,
        ...(version.includes("-") ? ["--tag", "next"] : []), tarball(name),
      ], "inherit");
    }
  } finally {
    fs.rmSync(cwd, { recursive: true, force: true });
  }
}

assert.equal(process.argv.length, 3, "expected only pack or publish");
if (process.argv[2] === "pack") pack();
else if (process.argv[2] === "publish") await publish();
else throw new Error("expected pack or publish");

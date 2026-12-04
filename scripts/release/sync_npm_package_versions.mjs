#!/usr/bin/env node
// Synchronize @opensui/cli and generated platform package versions for the npm job.
// This is the existing release logic moved out of the workflow so ShellCheck can run unignored.
import fs from 'node:fs';
import path from 'node:path';

const version = process.env.RELEASE_VERSION;
if (!version) {
  console.error('sync-npm-package-versions: RELEASE_VERSION is required');
  process.exit(1);
}

const rootPackagePath = path.join('packages', 'cli', 'package.json');
const rootPackage = JSON.parse(fs.readFileSync(rootPackagePath, 'utf8'));
rootPackage.version = version;
for (const name of Object.keys(rootPackage.optionalDependencies ?? {})) {
  rootPackage.optionalDependencies[name] = version;
}
fs.writeFileSync(rootPackagePath, `${JSON.stringify(rootPackage, null, 2)}\n`);

const expectedPackages = new Set([
  '@opensui/cli-linux-x64',
  '@opensui/cli-linux-arm64',
  '@opensui/cli-darwin-arm64',
  '@opensui/cli-darwin-x64',
  '@opensui/cli-win32-x64',
]);
const packageDirs = [];
function walk(directory, depth) {
  if (depth > 5) return;
  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    if (entry.name === 'node_modules' || entry.name === '.git') continue;
    const fullPath = path.join(directory, entry.name);
    if (entry.isDirectory()) {
      walk(fullPath, depth + 1);
    } else if (entry.name === 'package.json') {
      const pkg = JSON.parse(fs.readFileSync(fullPath, 'utf8'));
      if (expectedPackages.has(pkg.name)) {
        pkg.version = version;
        fs.writeFileSync(fullPath, `${JSON.stringify(pkg, null, 2)}\n`);
        packageDirs.push(path.dirname(fullPath));
      }
    }
  }
}
walk('.', 0);
packageDirs.sort();
if (packageDirs.length !== expectedPackages.size) {
  throw new Error(`expected ${expectedPackages.size} generated platform packages, found ${packageDirs.length}: ${packageDirs.join(', ')}`);
}
fs.writeFileSync('platform-package-dirs.txt', `${packageDirs.join('\n')}\n`);
console.log(`prepared platform packages:\n${packageDirs.join('\n')}`);

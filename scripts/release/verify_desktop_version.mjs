#!/usr/bin/env node
// Verify that the Tauri bundle version exactly matches the release version.
import fs from 'node:fs';

const file = process.argv[2] ?? 'apps/desktop/src-tauri/tauri.conf.json';
const version = process.env.RELEASE_VERSION;
if (!version) {
  console.error('verify-desktop-version: RELEASE_VERSION is required');
  process.exit(1);
}
const config = JSON.parse(fs.readFileSync(file, 'utf8'));
if (config.version !== version) {
  console.error(`desktop bundle version ${config.version} does not match release version ${version}`);
  process.exit(1);
}
console.log(`desktop bundle version matches release version ${version}`);

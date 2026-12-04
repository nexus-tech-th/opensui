#!/usr/bin/env node
// Verify the npm launcher's embedded package version against the release version.
const expected = process.env.RELEASE_VERSION;
if (!expected) {
  console.error('verify-npm-launcher-version: RELEASE_VERSION is required');
  process.exit(1);
}

try {
  const module = await import(new URL('../../packages/cli/lib/platform.mjs', import.meta.url));
  if (module.PACKAGE_VERSION !== expected) {
    console.error(`PACKAGE_VERSION ${module.PACKAGE_VERSION} does not match release version ${expected}`);
    process.exit(1);
  }
  console.log(`PACKAGE_VERSION matches release version ${expected}`);
} catch (error) {
  console.error(error);
  process.exit(1);
}

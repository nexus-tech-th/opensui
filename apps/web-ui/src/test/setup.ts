import { cleanup } from '@testing-library/react';
import { afterEach, beforeEach } from 'vitest';
import { resetApiAuthForTests } from '../lib/api';
import { resetOfflineOutboxForTests } from '../lib/offline-outbox';
import { resetRuntimeConfigForTests } from '../lib/runtime-config';
import { resetSignInLinkForTests } from '../lib/sign-in-link';

beforeEach(() => {
  // jsdom has no canvas implementation; answering "no WebGL2" keeps tests on the CSS droplets.
  HTMLCanvasElement.prototype.getContext = (() => null) as typeof HTMLCanvasElement.prototype.getContext;
});

afterEach(async () => {
  cleanup();
  resetRuntimeConfigForTests();
  resetApiAuthForTests();
  resetSignInLinkForTests();
  await resetOfflineOutboxForTests();
  window.localStorage.clear();
  window.sessionStorage.clear();
  window.location.hash = '';
  delete window.__OPENSUI_CONFIG__;
});

import { cleanup } from '@testing-library/react';
import { afterEach, beforeEach } from 'vitest';
import { resetRuntimeConfigForTests } from '../lib/runtime-config';

beforeEach(() => {
  // jsdom has no canvas implementation; answering "no WebGL2" keeps tests on the CSS droplets.
  HTMLCanvasElement.prototype.getContext = (() => null) as typeof HTMLCanvasElement.prototype.getContext;
});

afterEach(() => {
  cleanup();
  resetRuntimeConfigForTests();
  window.localStorage.clear();
  delete window.__OPENSUI_CONFIG__;
});

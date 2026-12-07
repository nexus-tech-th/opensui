import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it, vi } from 'vitest';

const EARLY_SIGN_IN_CODE = 'early_capture_code_0123456789';

describe('early sign-in capture module', () => {
  it('is the first import evaluated by the application entry point', () => {
    const mainPath = resolve(process.cwd(), 'src/main.tsx');
    const source = readFileSync(mainPath, 'utf8');
    expect(source.trimStart().startsWith("import './lib/capture-sign-in-link-early';")).toBe(true);
  });

  it('removes #signin before the hash router can read it', async () => {
    window.location.hash = `#signin=${EARLY_SIGN_IN_CODE}`;
    vi.resetModules();
    await import('./capture-sign-in-link-early');
    expect(window.location.hash).toBe('');
    expect(window.location.href).not.toContain(EARLY_SIGN_IN_CODE);

    const { parseHashRoute } = await import('./router');
    expect(parseHashRoute()).toEqual({ view: 'home' });
  });
});

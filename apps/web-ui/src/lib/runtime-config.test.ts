import { describe, expect, it } from 'vitest';
import { isTailscaleHost, isTokenSafeTarget } from './runtime-config';

describe('Tailscale-safe bootstrap token targets', () => {
  it.each([
    'http://100.64.0.1:4310',
    'http://100.127.255.254:4310',
    'http://[fd7a:115c:a1e0::1]:4310',
    'http://[fd7a:115c:a1e0:abcd:1234::1]:4310',
    'http://quasarws.tailc0687c.ts.net:4310',
  ])('allows the encrypted tailnet target %s', (target) => {
    expect(isTokenSafeTarget(target)).toBe(true);
  });

  it.each([
    'http://100.63.255.255:4310',
    'http://100.128.0.1:4310',
    'http://100.64.evil.com:4310',
    'http://100.64.x.y:4310',
    'http://100.64.-1.-1:4310',
    'http://100.64.0.256:4310',
    'http://100.64.0.1.evil.com:4310',
    'http://[fd7a:115c:a1e1::1]:4310',
    'http://[::ffff:100.64.0.1]:4310',
    'http://ts.net.evil.example:4310',
    'http://192.168.1.20:4310',
  ])('does not leak a bootstrap token to near miss %s', (target) => {
    expect(isTokenSafeTarget(target)).toBe(false);
  });


  it('follows URL IPv4 normalization without widening the resulting address', () => {
    expect(new URL('http://0x64.0x40.0.1:4310').hostname).toBe('100.64.0.1');
    expect(isTokenSafeTarget('http://0x64.0x40.0.1:4310')).toBe(true);
    expect(new URL('http://0100.0100.0.1:4310').hostname).toBe('64.64.0.1');
    expect(isTokenSafeTarget('http://0100.0100.0.1:4310')).toBe(false);
    expect(isTokenSafeTarget('http://100.64:4310')).toBe(false);
  });

  it('accepts uppercase and compressed tailnet IPv6 forms only inside the exact prefix', () => {
    expect(isTailscaleHost('FD7A:115C:A1E0::1')).toBe(true);
    expect(isTailscaleHost('fd7a:115c:a1e0::ffff:1')).toBe(true);
    expect(isTokenSafeTarget('http://[FD7A:115C:A1E0:0:0:0:0:1]:4310')).toBe(true);
  });

  it('recognizes the exact tailnet host shapes without widening nearby ranges', () => {
    expect(isTailscaleHost('100.64.0.1')).toBe(true);
    expect(isTailscaleHost('100.127.255.255')).toBe(true);
    expect(isTailscaleHost('100.63.255.255')).toBe(false);
    expect(isTailscaleHost('100.128.0.1')).toBe(false);
    expect(isTailscaleHost('100.64.x.y')).toBe(false);
    expect(isTailscaleHost('100.64.-1.-1')).toBe(false);
    expect(isTailscaleHost('100.64.0.256')).toBe(false);
    expect(isTailscaleHost('100.64.0.1.evil.com')).toBe(false);
    expect(isTailscaleHost('fd7a:115c:a1e0::1')).toBe(true);
    expect(isTailscaleHost('fd7a:115c:a1e1::1')).toBe(false);
    expect(isTailscaleHost('machine.tailc0687c.ts.net')).toBe(true);
    expect(isTailscaleHost('ts.net')).toBe(false);
  });
});

import { describe, expect, it } from 'vitest';
import { AGENT_STATUSES, DROPLET_MATERIALS, DROPLET_SHAPES, RESTING_EXPRESSIONS } from '../types/protocol';
import { createDemoEnrolledConnectDevice, createDemoForgePrGuide, createDemoPairingSession, createDemoWorkspace } from './demo-data';
import { crockfordBase32Code, cx, formatCompactNumber, formatUsd, hexToRgba, isActiveStatus, percent, statusLabel } from './utils';

describe('utils', () => {
  it('composes class names and formats percentages safely', () => {
    expect(cx('a', false, null, 'b')).toBe('a b');
    expect(percent(25, 100)).toBe(25);
    expect(percent(200, 100)).toBe(100);
    expect(percent(10, 0)).toBe(0);
  });

  it('converts colors and labels for warm agent UI', () => {
    expect(hexToRgba('#38bdf8', 0.5)).toBe('rgba(56, 189, 248, 0.5)');
    expect(hexToRgba('not-a-color', 0.25)).toBe('rgba(92, 200, 255, 0.25)');
    expect(statusLabel('WAITING_FOR_CHILDREN')).toBe('Waiting for children');
    expect(isActiveStatus('VERIFYING')).toBe(true);
    expect(isActiveStatus('PAUSED')).toBe(false);
  });

  it('generates readable Crockford short codes and compact display values', () => {
    const code = crockfordBase32Code(8);
    expect(code).toMatch(/^[0-9A-HJKMNP-TV-Z]{8}$/);
    expect(code).not.toMatch(/[ILOU]/);
    expect(formatCompactNumber(42_400)).toBe('42.4k');
    expect(formatUsd(1.84)).toBe('$1.84');
  });
});

describe('canonical droplet and status vocabularies', () => {
  it('keeps all 5 shapes, 4 materials, 8 expressions, and 15 statuses', () => {
    expect(DROPLET_SHAPES).toHaveLength(5);
    expect(DROPLET_MATERIALS).toHaveLength(4);
    expect(RESTING_EXPRESSIONS).toHaveLength(8);
    expect(AGENT_STATUSES).toHaveLength(15);
    expect(new Set(DROPLET_SHAPES).size).toBe(5);
    expect(new Set(DROPLET_MATERIALS).size).toBe(4);
    expect(new Set(RESTING_EXPRESSIONS).size).toBe(8);
    expect(new Set(AGENT_STATUSES).size).toBe(15);
  });
});

describe('rich offline demo workspace integrity', () => {
  it('seeds non-empty agent, thread, message, delegation, and attention datasets', () => {
    const demo = createDemoWorkspace();
    expect(demo.providers.length).toBeGreaterThan(0);
    expect(demo.agents.length).toBeGreaterThan(0);
    expect(demo.threads.length).toBeGreaterThan(0);
    expect(Object.keys(demo.messagesByThread).length).toBeGreaterThan(0);
    expect(Object.keys(demo.delegationsByThread).length).toBeGreaterThan(0);
    expect(demo.attention.length).toBeGreaterThan(0);
  });

  it('carries no real-looking personal data in an MIT-licensed repo', () => {
    const seeded = JSON.stringify(createDemoWorkspace());
    // Only reserved example addresses, and no "<someone>'s iPhone" device names.
    expect(seeded).not.toMatch(/[\w.+-]+@(?!example\.com)[\w-]+\.[a-z]{2,}/i);
    expect(seeded).not.toMatch(/\p{L}+['\u2019]s (iPhone|iPad|MacBook)/u);
  });

  it('seeds all Wave 2 demo datasets and valid droplet vocabularies', () => {
    const demo = createDemoWorkspace();
    expect(demo.missions.length).toBeGreaterThan(0);
    expect(demo.playbooks.length).toBeGreaterThan(0);
    expect(demo.quotaLimits.providers.length).toBeGreaterThan(0);
    expect(demo.quotaCosts.by_provider.length).toBeGreaterThan(0);
    expect(demo.knowledgeDirectives.length).toBeGreaterThan(0);
    expect(demo.forgePrs.length).toBeGreaterThan(0);
    expect(demo.sandboxCapabilities.tiers.length).toBeGreaterThan(0);
    expect(demo.connectDevices.length).toBeGreaterThan(0);

    for (const agent of demo.agents) {
      expect(DROPLET_SHAPES).toContain(agent.droplet_config.shape);
      expect(DROPLET_MATERIALS).toContain(agent.droplet_config.material);
      expect(RESTING_EXPRESSIONS).toContain(agent.droplet_config.resting_expression);
      expect(AGENT_STATUSES).toContain(agent.status);
    }
  });

  it('creates coherent pairing sessions and mobile PR guides', () => {
    const pairing = createDemoPairingSession('Test Phone');
    expect(pairing.short_code).toMatch(/^[0-9A-HJKMNP-TV-Z]{4}(-[0-9A-HJKMNP-TV-Z]{4}){2}$/);
    expect(pairing.qr_uri).toContain('opensui://pair?');
    expect(pairing.qr_uri).not.toContain('psk=');
    // No SAS exists until a handshake completes, and the demo must not pretend otherwise.
    expect(pairing.sas_fingerprint).toBe('');
    expect(pairing.sas_verified).toBe(false);
    expect(new Date(pairing.expires_at).getTime()).toBeGreaterThan(Date.now());

    const enrolled = createDemoEnrolledConnectDevice(`device_${pairing.session_id}`, 'Test Phone');
    expect(enrolled.device_id).toBe(`device_${pairing.session_id}`);
    expect(enrolled.name).toBe('Test Phone');
    expect(enrolled.paired_via).toBe('local-tofu');
    expect(enrolled.enrolled_at).toEqual(expect.any(String));
    expect(enrolled.pairing_session_id).toBe('demo-pairing-session');
    expect(enrolled.sas_fingerprint).toBeUndefined();
    expect(enrolled.fingerprint).toContain('demo-device-fingerprint-');

    const guide = createDemoForgePrGuide('pr_login_parity');
    expect(guide.pr_id).toBe('pr_login_parity');
    expect(guide.walkthrough_steps.length).toBeGreaterThan(0);
    expect(guide.walkthrough_steps.map((step) => step.order)).toEqual([1, 2, 3]);
  });
});

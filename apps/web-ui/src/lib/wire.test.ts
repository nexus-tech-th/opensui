import { describe, expect, it } from 'vitest';
import { mission, provider } from '../test/fake-daemon';
import { MISSION_KINDS, MISSION_STATUSES } from '../types/protocol';
import { buildPlaybookIr, buildPlaybookMarkdown } from './playbook-template';
import { formatPct, formatUsd } from './utils';
import {
  groupPairingCode,
  isAbsoluteWorkspacePath,
  isTerminalMissionStatus,
  MISSION_KIND_LABELS,
  missionKindLabel,
  normalizeMissionStatus,
  normalizeMissionSummary,
  normalizePairingCode,
  normalizeProviders,
  normalizeSandboxTier,
  sandboxTierColor,
} from './wire';

describe('mission contract', () => {
  it('uses exactly the canonical UPPERCASE kinds, each with a friendly label', () => {
    expect([...MISSION_KINDS]).toEqual(['GREENFIELD_BUILD', 'PARITY_SYNC', 'BACKLOG_SWEEP', 'PR_WATCH', 'DEPENDENCY_UPGRADE', 'RECURSIVE_SELF_IMPROVEMENT', 'CUSTOM']);
    for (const kind of MISSION_KINDS) {
      expect(MISSION_KIND_LABELS[kind].label.length).toBeGreaterThan(3);
      expect(missionKindLabel(kind)).toBe(MISSION_KIND_LABELS[kind].label);
    }
    for (const status of ['ACTIVE', 'PAUSED', 'COMPLETE', 'FAILED', 'BLOCKED_NEEDS_HUMAN', 'VERIFYING', 'REVIEWING', 'WATCHING', 'REPLANNING', 'CANCELLED']) {
      expect(MISSION_STATUSES as readonly string[]).toContain(status);
    }
  });

  it('takes a full MissionSummaryDto reply as it is', () => {
    const previous = mission();
    const reply = mission({ status: 'PAUSED', progress_pct: 41, updated_at: '2026-11-28T11:00:00.000Z' });
    expect(normalizeMissionSummary(reply, previous)).toEqual(reply);
  });

  it('never blanks a card or produces NaN from a partial pause/resume reply', () => {
    const previous = mission();
    const paused = normalizeMissionSummary({ id: 'mis_live', status: 'paused' }, previous);
    expect(paused).toMatchObject({ title: previous.title, mode: 'PARITY_SYNC', status: 'PAUSED', progress_pct: 40, completed_items: 2 });
    const resumed = normalizeMissionSummary({ id: 'mis_live', status: 'running' }, paused);
    expect(resumed.status).toBe('ACTIVE');
    const junk = normalizeMissionSummary({ progress_pct: Number.NaN, active_items: 'many' }, previous);
    for (const value of [junk.progress_pct, junk.active_items, junk.completed_items, junk.blocked_items]) {
      expect(Number.isFinite(value)).toBe(true);
    }
    expect(Number.isFinite(normalizeMissionSummary(undefined).progress_pct)).toBe(true);
  });

  it('normalises lowercase and legacy values without inventing a status', () => {
    expect(normalizeMissionStatus('blocked_needs_human')).toBe('BLOCKED_NEEDS_HUMAN');
    expect(normalizeMissionStatus('something-new')).toBe('UNKNOWN');
    expect(normalizeMissionSummary({ id: 'm', mode: 'cross_platform_parity_sync', status: 'active' }).mode).toBe('PARITY_SYNC');
    expect(normalizeMissionSummary({ id: 'm', mode: 'incident_triage' }).mode).toBe('INCIDENT_TRIAGE');
    expect(missionKindLabel('INCIDENT_TRIAGE')).toBe('Incident Triage');
    expect(['COMPLETE', 'FAILED', 'CANCELLED'].every((status) => isTerminalMissionStatus(status as never))).toBe(true);
    expect(isTerminalMissionStatus('PAUSED')).toBe(false);
  });
});

describe('providers, sandbox tiers, and pairing codes', () => {
  it('reads the ProviderCapability fields the daemon sends', () => {
    const [claude] = normalizeProviders([provider()]);
    expect(claude).toMatchObject({
      provider_id: 'claude-code',
      display_name: 'Claude Code',
      binary_available: true,
      models: ['claude-opus-5-5', 'claude-sonnet-5-5'],
      supports_mcp: true,
      supports_resume: true,
    });
    expect(normalizeProviders([{ id: 'old-shape' }, null, 4])).toEqual([]);
    expect(normalizeProviders([{ provider_id: 'x' }])[0]).toMatchObject({ binary_available: false, models: [] });
  });

  it('matches lowercase tier ids', () => {
    expect(['tier0', 'tier1', 'tier2'].map(normalizeSandboxTier)).toEqual(['tier0', 'tier1', 'tier2']);
    expect(normalizeSandboxTier('Tier2RootlessContainer')).toBe('tier2');
    expect(new Set(['tier0', 'tier1', 'tier2'].map((tier) => sandboxTierColor(tier))).size).toBe(3);
    expect(sandboxTierColor('tier1', false)).toBe('#94a3b8');
  });

  it('groups 12-character Crockford pairing codes as XXXX-XXXX-XXXX', () => {
    expect(groupPairingCode('0123456789AB')).toBe('0123-4567-89AB');
    expect(groupPairingCode('0123-4567-89ab')).toBe('0123-4567-89AB');
    expect(normalizePairingCode(' oil-0 ')).toBe('0110');
    expect(normalizePairingCode('0123456789ABCDEF')).toHaveLength(12);
  });

  it('accepts only real absolute workspace paths', () => {
    expect(['/home/dev/app', 'C:\\code\\app', '\\\\server\\share'].every(isAbsoluteWorkspacePath)).toBe(true);
    expect(['', '/', 'relative/path', '~/code', 'C:'].some(isAbsoluteWorkspacePath)).toBe(false);
  });
});

describe('number formatting', () => {
  it('never shows a raw float', () => {
    expect(formatPct(12.5)).toBe('12.5%');
    expect(formatPct(64)).toBe('64%');
    expect(formatPct(33.333333)).toBe('33.3%');
    expect(formatPct(0.1 + 0.2)).toBe('0.3%');
    expect(formatPct(Number.NaN)).toBe('—');
    expect(formatPct(undefined)).toBe('—');
    expect(formatUsd(1.4200000001)).toBe('$1.42');
    expect(formatUsd(null)).toBe('—');
  });
});

describe('default playbook template', () => {
  // The exact markdown was also checked against `PlaybookIr::from_markdown` in opensui-missions.
  const markdown = buildPlaybookMarkdown('pr-review-splash', 'PR Review Splash');

  it('carries a parseable opensui-pir block', () => {
    const block = /```json opensui-pir\n([\s\S]*?)\n```/.exec(markdown)?.[1];
    expect(block).toBeDefined();
    expect(JSON.parse(block!)).toEqual(buildPlaybookIr('pr-review-splash'));
  });

  it('satisfies the structural rules the daemon validates', () => {
    const ir = buildPlaybookIr('slug');
    type Node = { input_ports?: Array<{ name: string; port_type: string }>; output_ports?: Array<{ name: string; port_type: string }>; sandbox_tier?: number };
    const nodes = ir.nodes as unknown as Record<string, Node>;
    for (const edge of ir.edges) {
      const from = nodes[edge.from_node].output_ports?.find((port) => port.name === edge.from_port);
      const to = nodes[edge.to_node].input_ports?.find((port) => port.name === edge.to_port);
      expect(from?.port_type).toBeDefined();
      expect(from?.port_type).toBe(to?.port_type);
    }
    for (const node of Object.values(nodes)) {
      if (node.sandbox_tier !== undefined) expect(node.sandbox_tier).toBeGreaterThanOrEqual(ir.policies.minimum_sandbox_tier);
    }
  });

  it('puts two prose lines before the JSON so the daemon description stays readable', () => {
    const prose = markdown
      .split('\n')
      .map((line) => line.trim())
      .filter((line) => line && !line.startsWith('#') && !line.startsWith('```') && !line.startsWith('-'))
      .slice(0, 2);
    expect(prose.join(' ')).not.toContain('{');
  });
});

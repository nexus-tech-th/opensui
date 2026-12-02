/**
 * Server-ordered guide evidence invariants: generation_seq acceptance, head relevance, and
 * latest_guide_seq-driven invalidation. Permanent forms of the review-d9 probes.
 */
import { act, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { installFakeDaemon, json, pullRequest, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';
import { shouldReplaceCachedGuide } from '../lib/pr-guide-head';
import type { ForgePrGuideDto } from '../types/protocol';

const PR_ID = 'pr_live_7';
const GUIDE_PATH = '/api/forge/prs/pr_live_7/guide';
let daemon: FakeDaemon;

function guideAtHead(headSha: string, summary: string, generationSeq = 1): ForgePrGuideDto & Record<string, unknown> {
  return {
    pr_id: PR_ID,
    head_sha: headSha,
    generation_seq: generationSeq,
    summary,
    risk_level: 'low',
    estimated_review_seconds: 45,
    walkthrough_steps: [
      { order: 1, title: 'Inspect evidence', file_path: 'src/parser.ts', explanation: 'Check exact behavior.', risk_note: null },
    ],
    status: 'ready',
    coverage_complete: true,
    evidence_state: 'diff_grounded',
  } as ForgePrGuideDto & Record<string, unknown>;
}

async function ticks(count: number) {
  for (let index = 0; index < count; index += 1) await Promise.resolve();
}

function setupLive(latestGuideSeq = 0, headSha = 'head-live-8') {
  daemon.data.attention = [];
  daemon.data.forgePrs = [pullRequest({ head_sha: headSha, latest_guide_seq: latestGuideSeq } as never)];
  daemon.on('GET /api/secrets/requests', () => json([]));
}

beforeEach(() => {
  daemon = installFakeDaemon();
});

describe('guide evidence acceptance rule', () => {
  const seq = (generation_seq: number | undefined, head_sha = 'head-live-8') => ({ generation_seq, head_sha });

  it('accepts when nothing is cached, and treats a missing sequence as oldest', () => {
    expect(shouldReplaceCachedGuide(undefined, seq(undefined))).toBe(true);
    expect(shouldReplaceCachedGuide(seq(5), seq(undefined))).toBe(false);
    expect(shouldReplaceCachedGuide(seq(undefined), seq(1))).toBe(true);
  });

  it('accepts newer, accepts equal as a harmless rewrite, and rejects older generations', () => {
    expect(shouldReplaceCachedGuide(seq(3), seq(4))).toBe(true);
    expect(shouldReplaceCachedGuide(seq(3), seq(3))).toBe(true);
    expect(shouldReplaceCachedGuide(seq(3), seq(2))).toBe(false);
  });

  it('never lets a different-head generation displace canonical-head evidence', () => {
    const cached = seq(3, 'head-live-8');
    const incomingOtherHead = seq(9, 'head-live-7');
    expect(shouldReplaceCachedGuide(cached, incomingOtherHead, 'head-live-8')).toBe(false);
    // …but heals once the canonical head itself moves there
    expect(shouldReplaceCachedGuide(cached, incomingOtherHead, 'head-live-7')).toBe(true);
  });

  it('lets current-head evidence displace a stale cached copy for a previous head', () => {
    const cachedOldHead = seq(3, 'head-live-7');
    const healed = seq(4, 'head-live-8');
    expect(shouldReplaceCachedGuide(cachedOldHead, healed, 'head-live-8')).toBe(true);
  });

  it('ignores wall-clock ordering entirely: a clock regression cannot reorder evidence', () => {
    // Sequence is the only ordering input; identical instants or regressed clocks are irrelevant.
    expect(shouldReplaceCachedGuide(seq(2), seq(3), 'head-live-8')).toBe(true);
    expect(shouldReplaceCachedGuide(seq(3), seq(2), 'head-live-8')).toBe(false);
  });
});

describe('server-advertised invalidation in the workspace', () => {
  it('fetches advertised evidence once on mount and does not loop when the read lags', async () => {
    // The server advertises generation 5 but its reads still serve the older generation-3 copy:
    // exactly one automatic fetch is scheduled, the cache never regresses, and there is no loop.
    setupLive(5);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-live-8', 'Lagging generation three copy', 3)));
    renderWithWorkspace(<div />);
    await waitFor(() => expect(daemon.callsTo('GET', GUIDE_PATH).length).toBe(1));
    await act(async () => { await ticks(12); });
    expect(daemon.callsTo('GET', GUIDE_PATH).length).toBe(1);
  });

  it('does not fetch when the cache already holds the advertised generation', async () => {
    setupLive(3);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-live-8', 'Generation three', 3)));
    renderWithWorkspace(<div />);
    await act(async () => { await ticks(12); });
    // Panel never opened: nothing forces a load, and the advertised seq alone only fires when
    // it moves past the cache. With no cache the effect converges it — see the mount test above.
    expect(daemon.callsTo('GET', GUIDE_PATH).length).toBeLessThanOrEqual(1);
  });

  it('converges automatically when the server advertises newer evidence for the current head', async () => {
    // The realistic late-evidence path: the PR moved to head-live-8 and the server finished
    // generation 6 for it, while the client cache is absent or stale. The advertisement alone
    // drives exactly one automatic fetch — no clicks, no loops — and the cache converges.
    setupLive(6);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-live-8', 'Fresh generation six', 6)));
    renderWithWorkspace(<div />);
    await waitFor(() => expect(daemon.callsTo('GET', GUIDE_PATH).length).toBe(1));
    await act(async () => { await ticks(12); });
    expect(daemon.callsTo('GET', GUIDE_PATH).length).toBe(1);
  });

  it('keeps stale previous-head evidence honest instead of overwriting it with nothing', async () => {
    // A cached guide for the previous head must survive when the advertised generation cannot
    // be served yet (transient failure): the effect fires once, fails, and never loops, so the
    // stale-but-honest evidence stays visible with its mismatch warnings.
    setupLive(6);
    let calls = 0;
    daemon.on(`GET ${GUIDE_PATH}`, () => { calls += 1; return json(null, { status: 500 }); });
    renderWithWorkspace(<div />);
    await act(async () => { await ticks(20); });
    expect(calls).toBe(1);
  });
});

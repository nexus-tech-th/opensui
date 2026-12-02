/**
 * Server-ordered guide evidence invariants: the monotonic generated_at acceptance rule and
 * episode-keyed automatic reconciliation. These are the permanent forms of the review-d8 probes.
 */
import { act, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { installFakeDaemon, json, pullRequest, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';
import { guideGeneratedAtMs, shouldReplaceCachedGuide, verifiableHeadsMatch } from '../lib/pr-guide-head';
import type { ForgePrGuideDto } from '../types/protocol';

const PR_ID = 'pr_live_7';
const GUIDE_PATH = '/api/forge/prs/pr_live_7/guide';
let daemon: FakeDaemon;

function guideAtHead(headSha: string, summary: string, generatedAt?: string): ForgePrGuideDto & Record<string, unknown> {
  return {
    pr_id: PR_ID,
    head_sha: headSha,
    generated_at: generatedAt ?? null,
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

function setupLive() {
  daemon.data.attention = [];
  daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8' })];
  daemon.on('GET /api/secrets/requests', () => json([]));
}

beforeEach(() => {
  daemon = installFakeDaemon();
});

describe('guide evidence acceptance rule', () => {
  const at = (generated_at: string | null | undefined) => ({ generated_at });

  it('accepts when nothing is cached, and orders missing generated_at as oldest', () => {
    expect(shouldReplaceCachedGuide(undefined, at(null))).toBe(true);
    expect(guideGeneratedAtMs(at(null))).toBe(0);
    expect(guideGeneratedAtMs(at(undefined))).toBe(0);
    expect(guideGeneratedAtMs(at('not a date'))).toBe(0);
  });

  it('accepts newer, accepts equal as a harmless rewrite, and rejects older evidence', () => {
    const cached = at('2026-11-28T10:02:00Z');
    expect(shouldReplaceCachedGuide(cached, at('2026-11-28T10:03:00Z'))).toBe(true);
    expect(shouldReplaceCachedGuide(cached, at('2026-11-28T10:02:00Z'))).toBe(true);
    expect(shouldReplaceCachedGuide(cached, at('2026-11-28T10:01:00Z'))).toBe(false);
  });

  it('treats missing generated_at as older than any timestamped evidence', () => {
    expect(shouldReplaceCachedGuide(at('2026-11-28T10:02:00Z'), at(null))).toBe(false);
    expect(shouldReplaceCachedGuide(at(null), at('2026-11-28T10:02:00Z'))).toBe(true);
    expect(shouldReplaceCachedGuide(at(null), at(null))).toBe(true);
  });

  it('orders purely by generated_at regardless of head', () => {
    const cachedDifferentHead = at('2026-11-28T10:02:00Z');
    expect(shouldReplaceCachedGuide(cachedDifferentHead, at('2026-11-28T10:01:00Z'))).toBe(false);
    expect(shouldReplaceCachedGuide(cachedDifferentHead, at('2026-11-28T10:03:00Z'))).toBe(true);
  });
});

describe('server-ordered guide evidence in the workspace', () => {
  it('never regresses regenerated evidence across the write-to-caller interleaving sweep', async () => {
    const outcomes: Array<{ delay: number; finalHead: string | null | undefined; finalSummary: string | undefined }> = [];

    for (let delay = 0; delay <= 18; delay += 1) {
      setupLive();
      const deferred: Array<(response: Response) => void> = [];
      daemon.on(`GET ${GUIDE_PATH}`, () => new Promise<Response>((resolve) => deferred.push(resolve)));
      const harness = renderWithWorkspace();
      await harness.ready('live');

      let loadPromise: Promise<ForgePrGuideDto | null>;
      await act(async () => {
        loadPromise = harness.value().loadPrGuide(PR_ID, true);
      });
      await waitFor(() => expect(deferred).toHaveLength(1));

      await act(async () => {
        deferred[0](json(guideAtHead('head-live-7', `stale response delay ${delay}`, '2026-11-28T10:00:00Z')));
        await ticks(delay);
        harness.value().setPrGuide(guideAtHead('head-live-8', `explicit regenerated delay ${delay}`, '2026-11-28T10:02:00Z'));
        await ticks(30);
      });

      // Any induced or trailing read serving pre-regeneration evidence must bounce off the
      // acceptance rule, whatever microtask interleaving the caller resumed in.
      while (deferred.length > 0) {
        const pending = deferred.splice(0, deferred.length);
        await act(async () => {
          for (const resolve of pending) {
            resolve(json(guideAtHead('head-live-7', `eventually consistent stale copy delay ${delay}`, '2026-11-28T10:01:00Z')));
          }
          await ticks(30);
        });
        if (deferred.length === 0) break;
      }
      await act(async () => {
        await loadPromise!;
        await ticks(10);
      });

      outcomes.push({
        delay,
        finalHead: harness.value().state.prGuidesById[PR_ID]?.head_sha,
        finalSummary: harness.value().state.prGuidesById[PR_ID]?.summary,
      });
      harness.view.unmount();
    }

    expect(outcomes.filter((outcome) => outcome.finalHead !== 'head-live-8')).toEqual([]);
    expect(outcomes.filter((outcome) => outcome.finalSummary?.includes('explicit regenerated') !== true)).toEqual([]);
  });

  it('keeps regenerated content canonical even when a stale copy shares the same head', async () => {
    setupLive();
    const deferred: Array<(response: Response) => void> = [];
    daemon.on(`GET ${GUIDE_PATH}`, () => new Promise<Response>((resolve) => deferred.push(resolve)));
    const harness = renderWithWorkspace();
    await harness.ready('live');

    await act(async () => {
      void harness.value().loadPrGuide(PR_ID, true);
    });
    await waitFor(() => expect(deferred).toHaveLength(1));

    await act(async () => {
      deferred[0](json(guideAtHead('head-live-7', 'stale first response', '2026-11-28T10:00:00Z')));
      await ticks(6);
      harness.value().setPrGuide(guideAtHead('head-live-8', 'regenerated complete evidence the owner saw', '2026-11-28T10:02:00Z'));
      await ticks(30);
    });
    // The mismatch episode before the explicit write induced one automatic load; its response is
    // a degraded pre-regeneration copy for the SAME head — the dangerous silent-replacement case.
    await waitFor(() => expect(deferred.length).toBeGreaterThanOrEqual(1));
    while (deferred.length > 0) {
      const pending = deferred.splice(0, deferred.length);
      await act(async () => {
        for (const resolve of pending) {
          resolve(json(guideAtHead('head-live-8', 'pre-regeneration degraded copy for the same head', '2026-11-28T10:01:00Z')));
        }
        await ticks(30);
      });
      if (deferred.length === 0) break;
    }

    const finalGuide = harness.value().state.prGuidesById[PR_ID];
    expect(finalGuide?.summary).toBe('regenerated complete evidence the owner saw');
    expect(verifiableHeadsMatch(finalGuide?.head_sha, harness.value().state.forgePrs[0]?.head_sha)).toBe(true);
    harness.view.unmount();
  });

  it('queues one trailing refresh for a new explicit mismatch episode even while an older automatic one is active', async () => {
    setupLive();
    const deferred: Array<(response: Response) => void> = [];
    daemon.on(`GET ${GUIDE_PATH}`, () => new Promise<Response>((resolve) => deferred.push(resolve)));
    const harness = renderWithWorkspace();
    await harness.ready('live');

    await act(async () => {
      void harness.value().loadPrGuide(PR_ID, true);
    });
    await waitFor(() => expect(deferred).toHaveLength(1));
    // The initial read mismatches the canonical head, so the episode fires one automatic refresh.
    await act(async () => {
      deferred[0](json(guideAtHead('head-live-7', 'stale initial evidence', '2026-11-28T10:00:00Z')));
      await ticks(30);
    });
    await waitFor(() => expect(deferred).toHaveLength(2));

    // The explicit write is still mismatched but server-newer: a fresh episode that must not be
    // swallowed by the active automatic refresh — exactly one trailing refresh follows it.
    await act(async () => {
      harness.value().setPrGuide(guideAtHead('head-live-7', 'explicit evidence made stale by a head move', '2026-11-28T10:01:00Z'));
      deferred[1](json(guideAtHead('head-live-7', 'superseded automatic response', '2026-11-28T10:00:30Z')));
      await ticks(30);
    });
    await waitFor(() => expect(deferred).toHaveLength(3));

    await act(async () => {
      deferred[2](json(guideAtHead('head-live-8', 'converged evidence for head eight', '2026-11-28T10:03:00Z')));
      await ticks(30);
    });
    expect(harness.value().state.prGuidesById[PR_ID]?.summary).toBe('converged evidence for head eight');
    expect(harness.value().countPrGuideLoadEntries()).toBe(0);
    harness.view.unmount();
  });

  it('never refires an episode that persisted unchanged, so a lagging snapshot does not loop', async () => {
    setupLive();
    let calls = 0;
    daemon.on(`GET ${GUIDE_PATH}`, () => {
      calls += 1;
      return json(guideAtHead('head-live-7', 'lagging stale evidence', '2026-11-28T10:00:00Z'));
    });
    const harness = renderWithWorkspace();
    await harness.ready('live');

    await act(async () => {
      void harness.value().loadPrGuide(PR_ID, true);
      await ticks(40);
    });
    const settled = calls;
    expect(settled).toBeGreaterThanOrEqual(2);
    await act(async () => {
      await ticks(40);
    });
    expect(calls).toBe(settled);
    expect(harness.value().state.prGuidesById[PR_ID]?.head_sha).toBe('head-live-7');
    harness.view.unmount();
  });
});

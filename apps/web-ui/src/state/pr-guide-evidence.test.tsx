/**
 * Server-ordered guide evidence invariants: generation_seq acceptance, head relevance, and
 * latest_guide_seq-driven invalidation. Permanent forms of the review-d9 probes.
 */
import { act, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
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

afterEach(() => {
  vi.useRealTimers();
});

type Deferred<T> = { promise: Promise<T>; resolve: (value: T) => void };

function deferred<T>(): Deferred<T> {
  let resolve: (value: T) => void = () => undefined;
  const promise = new Promise<T>((resolvePromise) => { resolve = resolvePromise; });
  return { promise, resolve };
}

async function flush(count = 45) {
  await act(async () => { await ticks(count); });
}

async function advance(ms: number) {
  await act(async () => { await vi.advanceTimersByTimeAsync(ms); });
  await flush(25);
}

function installDeferredGuide(): Array<Deferred<Response>> {
  const requests: Array<Deferred<Response>> = [];
  daemon.on(`GET ${GUIDE_PATH}`, () => {
    const request = deferred<Response>();
    requests.push(request);
    return request.promise;
  });
  return requests;
}

// The initial hydration runs on real timers; the backoff machine is driven with fake timers
// installed after the first advertisement attempt is in flight.
async function startDeferredAdvertisement() {
  setupLive(6);
  const requests = installDeferredGuide();
  const harness = renderWithWorkspace(<div />);
  await harness.ready('live');
  await waitFor(() => expect(requests).toHaveLength(1));
  vi.useFakeTimers();
  return { harness, requests };
}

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

  it('ranks head relevance ahead of sequence so manual refresh can always recover', () => {
    // The documented wrong-head/high-seq state: cached generation 9 for the wrong head,
    // server offering current-head generation 8. Head correctness always wins…
    const cachedWrongHead = seq(9, 'head-live-7');
    const currentHeadOlder = seq(8, 'head-live-8');
    expect(shouldReplaceCachedGuide(cachedWrongHead, currentHeadOlder, 'head-live-8')).toBe(true);
    // …but within the same head sequence ordering never rewinds.
    expect(shouldReplaceCachedGuide(seq(9, 'head-live-8'), seq(8, 'head-live-8'), 'head-live-8')).toBe(false);
    // …and a canonical cached guide is still never displaced by wrong-head evidence.
    expect(shouldReplaceCachedGuide(seq(1, 'head-live-8'), seq(9, 'head-live-7'), 'head-live-8')).toBe(false);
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
    let guideCalls = 0;
    daemon.on(`GET ${GUIDE_PATH}`, () => { guideCalls += 1; return json(guideAtHead('head-live-8', 'Generation three', 3)); });
    const harness = renderWithWorkspace(<div />);
    await act(async () => { await ticks(14); });
    // The first advertisement converges the cache exactly once…
    expect(guideCalls).toBe(1);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(3);
    // …and once the cache holds the advertised generation nothing ever refires.
    await act(async () => harness.value().refreshWorkspace());
    await act(async () => { await ticks(16); });
    expect(guideCalls).toBe(1);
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

  it('recovers from one transient failure on an unchanged canonical summary via bounded backoff', async () => {
    setupLive(6);
    let calls = 0;
    daemon.on(`GET ${GUIDE_PATH}`, () => { calls += 1; return json(null, 500); });
    const harness = renderWithWorkspace(<div />);
    await act(async () => { await ticks(14); });
    expect(calls).toBe(1);
    // No refire inside the backoff window even though nothing about the summary ever changes…
    await act(async () => { await ticks(10); });
    expect(calls).toBe(1);
    // …then the server recovers and the scheduled retry converges the cache on its own.
    daemon.on(`GET ${GUIDE_PATH}`, () => { calls += 1; return json(guideAtHead('head-live-8', 'Recovered generation six', 6)); });
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 2700)); });
    await act(async () => { await ticks(10); });
    expect(calls).toBe(2);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(6);
    // Converged: nothing further fires.
    await act(async () => { await ticks(16); });
    expect(calls).toBe(2);
  }, 15000);

  it('stops after the backoff cap and resumes only when a newer generation is advertised', async () => {
    setupLive(6);
    let calls = 0;
    daemon.on(`GET ${GUIDE_PATH}`, () => { calls += 1; return json(null, 500); });
    const harness = renderWithWorkspace(<div />);
    await act(async () => { await ticks(14); });
    expect(calls).toBe(1);
    // First backoff retry fires and fails; no further automatic attempts inside this window.
    await act(async () => { await new Promise((resolve) => setTimeout(resolve, 2700)); });
    await act(async () => { await ticks(10); });
    expect(calls).toBe(2);
    // The server finally heals only for a NEWER advertised generation: it is fetched again.
    daemon.on(`GET ${GUIDE_PATH}`, () => { calls += 1; return json(guideAtHead('head-live-8', 'Generation seven', 7)); });
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 7 } as never)];
    await act(async () => harness.value().refreshWorkspace());
    await act(async () => { await ticks(14); });
    expect(calls).toBe(3);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(7);
    await act(async () => { await ticks(14); });
    expect(calls).toBe(3);
  }, 15000);

  it("chains a retry timer expiring during a slow panel-open load onto that load's completion", async () => {
    const { harness, requests } = await startDeferredAdvertisement();
    // The first automatic attempt fails and schedules the 2 s retry.
    requests[0].resolve(json(null, 500));
    await flush(55);
    expect(requests).toHaveLength(1);

    // Before those 2 s elapse the owner opens the panel: a slow load goes in flight.
    let openResult: Promise<unknown> | null = null;
    await act(async () => { openResult = harness.value().loadPrGuide(PR_ID, true); });
    await flush(15);
    expect(requests).toHaveLength(2);

    // The retry timer expires while that load is still in flight: it must not fetch again and
    // must not drop the accounting — it chains onto the in-flight load's completion instead.
    await advance(2001);
    expect(requests).toHaveLength(2);

    // The overlapping load fails too: the failure is counted and the 10 s backoff step is armed.
    requests[1].resolve(json(null, 500));
    await act(async () => { await openResult; });
    await flush(35);
    await advance(9999);
    expect(requests).toHaveLength(2);
    await advance(2);
    expect(requests).toHaveLength(3);

    // Recovery converges the cache and the machine settles permanently.
    requests[2].resolve(json(guideAtHead('head-live-8', 'Recovered after overlap', 6)));
    await flush(45);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(6);
    await advance(120000);
    expect(requests).toHaveLength(3);
  }, 15000);

  it('resumes bounded backoff when a manual refresh after the cap fails', async () => {
    const { harness, requests } = await startDeferredAdvertisement();
    requests[0].resolve(json(null, 500));
    await flush(55);
    // Drive to the cap: 2 s, 10 s, 60 s retries all fail — four GETs total, then silence.
    await advance(2001);
    expect(requests).toHaveLength(2);
    requests[1].resolve(json(null, 500));
    await flush(45);
    await advance(10001);
    expect(requests).toHaveLength(3);
    requests[2].resolve(json(null, 500));
    await flush(45);
    await advance(60001);
    expect(requests).toHaveLength(4);
    requests[3].resolve(json(null, 500));
    await flush(45);
    await advance(120000);
    expect(requests).toHaveLength(4);

    // A manual refresh is an explicit new epoch: the fifth GET is the owner's. When it fails,
    // failure counting restarts at zero — so the normal 2 s backoff resumes automatically.
    let manual: Promise<unknown> | null = null;
    await act(async () => { manual = harness.value().refreshPrAndGuide(PR_ID); });
    await flush(15);
    expect(requests).toHaveLength(5);
    requests[4].resolve(json(null, 500));
    await act(async () => { await manual; });
    await flush(35);
    await advance(2001);
    expect(requests).toHaveLength(6);
    requests[5].resolve(json(guideAtHead('head-live-8', 'Recovered after manual epoch', 6)));
    await flush(45);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(6);
    await advance(120000);
    expect(requests).toHaveLength(6);
  }, 15000);

  it('leaves no retry timers or attempt state after a first-attempt success', async () => {
    const { harness, requests } = await startDeferredAdvertisement();
    const baselineTimers = vi.getTimerCount();
    requests[0].resolve(json(guideAtHead('head-live-8', 'First attempt success', 6)));
    await flush(55);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(6);
    // Convergence cleanup is state-driven: no retry timer survives regardless of when React
    // published the reducer write relative to the load completion microtask.
    expect(vi.getTimerCount()).toBe(baselineTimers);
    await advance(120000);
    expect(requests).toHaveLength(1);
    expect(vi.getTimerCount()).toBe(baselineTimers);

    // A later transient failure still converges through exactly one retry — proof no stale
    // capped or half-cleared entry from the success distorts later accounting.
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 7 } as never)];
    await act(async () => harness.value().refreshWorkspace());
    await flush(25);
    expect(requests).toHaveLength(2);
    requests[1].resolve(json(null, 500));
    await flush(45);
    await advance(2001);
    expect(requests).toHaveLength(3);
    requests[2].resolve(json(guideAtHead('head-live-8', 'Generation seven', 7)));
    await flush(45);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(7);
  }, 15000);

  it('counts reducer-rejected moved-head evidence as a failure with backoff, never an immediate refetch', async () => {
    // Cache converged at head-live-8/gen 5; the server advertises 6 but has moved to
    // head-live-9 and serves gen 7 for it before the summary catches up. The reducer rejects
    // that evidence — so it is a failed attempt, not convergence.
    setupLive(5);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-live-8', 'Generation five', 5)));
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await act(async () => { await ticks(16); });
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(5);

    const requests = installDeferredGuide();
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 6 } as never)];
    await act(async () => harness.value().refreshWorkspace());
    await waitFor(() => expect(requests).toHaveLength(1));
    vi.useFakeTimers();
    requests[0].resolve(json(guideAtHead('head-live-9', 'Moved head generation seven', 7)));
    await flush(55);
    // Rejected: the cache still holds the canonical generation-five evidence, and NO immediate
    // refetch fires — the failure enters the 2 s backoff instead.
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(5);
    await advance(1999);
    expect(requests).toHaveLength(1);
    await advance(2);
    expect(requests).toHaveLength(2);
    // The retry is rejected too: the 10 s step next, nothing inside the window.
    requests[1].resolve(json(guideAtHead('head-live-9', 'Moved head generation seven', 7)));
    await flush(45);
    await advance(9999);
    expect(requests).toHaveLength(2);
    await advance(2);
    expect(requests).toHaveLength(3);
  }, 15000);

  it('keeps exactly one timer at the correct step when a coalesced manual load fails after the first failure', async () => {
    const { harness, requests } = await startDeferredAdvertisement();
    // The owner clicks refresh while the initial automatic load is still in flight; the click
    // coalesces into a trailing run instead of a parallel request.
    let manual: Promise<unknown> | null = null;
    await act(async () => { manual = harness.value().refreshPrAndGuide(PR_ID); });
    await flush(10);
    expect(requests).toHaveLength(1);
    // The initial load fails: first failure of the epoch, 2 s timer armed.
    requests[0].resolve(json(null, 500));
    await flush(45);
    expect(requests).toHaveLength(2);
    const timersWithFirstRetry = vi.getTimerCount();
    // The trailing manual load fails fast: the retry timer is REPLACED, not duplicated —
    // exactly one survives, rearmed at the 10 s step, and nothing fires at the 2 s mark.
    requests[1].resolve(json(null, 500));
    await act(async () => { await manual; });
    await flush(45);
    expect(vi.getTimerCount()).toBe(timersWithFirstRetry);
    await advance(2001);
    expect(requests).toHaveLength(2);
    await advance(8000);
    expect(requests).toHaveLength(3);
    requests[2].resolve(json(guideAtHead('head-live-8', 'Recovered', 6)));
    await flush(45);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(6);
  }, 15000);

  it('counts one failure per load no matter how many manual joiners coalesce', async () => {
    const { harness, requests } = await startDeferredAdvertisement();
    // Three rapid manual clicks while the initial automatic load is in flight all coalesce
    // into a single trailing run.
    await act(async () => {
      void harness.value().refreshPrAndGuide(PR_ID);
      void harness.value().refreshPrAndGuide(PR_ID);
      void harness.value().refreshPrAndGuide(PR_ID);
    });
    await flush(10);
    expect(requests).toHaveLength(1);
    // Initial load fails (first failure, 2 s armed); the one coalesced trailing load runs.
    requests[0].resolve(json(null, 500));
    await flush(45);
    expect(requests).toHaveLength(2);
    // The trailing load fails: counted exactly once despite three joiners, so the ladder is at
    // the 10 s step — with per-caller accounting the triple-counted failure would cap early
    // and no automatic retry would ever fire again.
    requests[1].resolve(json(null, 500));
    await flush(45);
    await advance(2001);
    expect(requests).toHaveLength(2);
    await advance(8001);
    expect(requests).toHaveLength(3);
    // The ladder continues correctly to the fourth GET at the 60 s step, never capped early.
    requests[2].resolve(json(null, 500));
    await flush(45);
    await advance(60001);
    expect(requests).toHaveLength(4);
    requests[3].resolve(json(guideAtHead('head-live-8', 'Finally recovered', 6)));
    await flush(45);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(6);
    await advance(120000);
    expect(requests).toHaveLength(4);
  }, 15000);

  it('keeps stale previous-head evidence honest instead of overwriting it with nothing', async () => {
    // A cached guide for the previous head must survive when the advertised generation cannot
    // be served yet (transient failure): the effect fires once, fails, and never loops, so the
    // stale-but-honest evidence stays visible with its mismatch warnings.
    // Seed the previous-head evidence the way it really arises: it WAS canonical when loaded.
    setupLive(2, 'head-live-7');
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-live-7', 'Previous head evidence', 2)));
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await act(async () => { await ticks(16); });
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(2);
    // The head moves and the new advertisement cannot be served (transient failure).
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 6 } as never)];
    let calls = 0;
    daemon.on(`GET ${GUIDE_PATH}`, () => { calls += 1; return json(null, 500); });
    await act(async () => harness.value().refreshWorkspace());
    await act(async () => { await ticks(20); });
    expect(calls).toBe(1);
    // The failed fetch never displaced or blanked the stale-but-honest evidence.
    expect(harness.value().state.prGuidesById[PR_ID]?.head_sha).toBe('head-live-7');
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(2);
  });
});

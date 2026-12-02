import { act, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { installFakeDaemon, json, pullRequest, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';
import type { ForgePrGuideDto } from '../types/protocol';

const PR_ID = 'pr_live_7';
const GUIDE_PATH = '/api/forge/prs/pr_live_7/guide';
let daemon: FakeDaemon;

type Deferred<T> = { promise: Promise<T>; resolve: (value: T) => void };

function deferred<T>(): Deferred<T> {
  let resolve: (value: T) => void = () => undefined;
  const promise = new Promise<T>((resolvePromise) => { resolve = resolvePromise; });
  return { promise, resolve };
}

function guideAtHead(headSha: string, summary: string, generationSeq: number | null = 1): ForgePrGuideDto & Record<string, unknown> {
  return {
    pr_id: PR_ID,
    head_sha: headSha,
    generation_seq: generationSeq,
    guide_version: 1,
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

async function flush(count = 45) {
  await act(async () => { await ticks(count); });
}

async function advance(ms: number) {
  await act(async () => { await vi.advanceTimersByTimeAsync(ms); });
  await flush(25);
}

function setupLive(headSha = 'head-live-8', latestGuideSeq = 6) {
  daemon.data.attention = [];
  daemon.data.forgePrs = [pullRequest({ head_sha: headSha, latest_guide_seq: latestGuideSeq })];
  daemon.on('GET /api/secrets/requests', () => json([]));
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

async function startDeferredAdvertisement() {
  setupLive('head-live-8', 6);
  const requests = installDeferredGuide();
  const harness = renderWithWorkspace(<div />);
  await harness.ready('live');
  await waitFor(() => expect(requests).toHaveLength(1));
  vi.useFakeTimers();
  return { harness, requests };
}

beforeEach(() => {
  daemon = installFakeDaemon();
});

afterEach(() => {
  vi.useRealTimers();
});

describe('review-d14 adversarial guide-cache/retry interactions', () => {
  it('reconciles wrong-head high-sequence cached evidence when the canonical head reverts', async () => {
    setupLive('head-live-8', 8);
    let calls = 0;
    daemon.on(`GET ${GUIDE_PATH}`, () => {
      calls += 1;
      const head = daemon.data.forgePrs[0]?.head_sha ?? 'head-live-8';
      return json(guideAtHead(head, `guide for ${head}`, head === 'head-live-9' ? 9 : 8));
    });
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(8));
    expect(harness.value().state.prGuidesById[PR_ID]?.head_sha).toBe('head-live-8');
    expect(calls).toBe(1);

    // Move forward: current-head generation 9 correctly displaces the previous-head cache.
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-9', latest_guide_seq: 9 })];
    await act(async () => harness.value().refreshWorkspace());
    await waitFor(() => expect(harness.value().state.prGuidesById[PR_ID]?.head_sha).toBe('head-live-9'));
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(9);
    expect(calls).toBe(2);

    // Force-push/revert back to head-live-8. Its newest ready guide is still generation 8.
    // Numeric sequence convergence (8 <= cached 9) is not evidence convergence: the cached
    // object is for the wrong head, so reconciliation must fetch head-live-8 generation 8.
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 8 })];
    await act(async () => harness.value().refreshWorkspace());
    await flush(70);
    console.log(`head-revert calls=${calls} cache=${harness.value().state.prGuidesById[PR_ID]?.head_sha}/${harness.value().state.prGuidesById[PR_ID]?.generation_seq}`);
    expect(calls).toBe(3);
    expect(harness.value().state.prGuidesById[PR_ID]?.head_sha).toBe('head-live-8');
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(8);
    harness.view.unmount();
  }, 15000);

  it('does not strand the same advertisement after a latest_guide_seq zero episode consumes the retry timer', async () => {
    const { harness, requests } = await startDeferredAdvertisement();
    requests[0].resolve(json(null, 500));
    await flush(55);
    expect(requests).toHaveLength(1);

    // The head force-pushes to a commit with no ready guide yet, so the summary advertises
    // latest=0. The pending 2 s timer validates against that episode and chooses not to fetch.
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-9', latest_guide_seq: 0 })];
    await act(async () => harness.value().refreshWorkspace());
    await flush(55);
    await advance(2001);
    expect(requests).toHaveLength(1);

    // A second force-push returns to the original head, whose ready generation is still 6.
    // Whether the correct design restarts immediately or re-arms the first backoff step, a
    // request must exist within 2 s.
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 6 })];
    await act(async () => harness.value().refreshWorkspace());
    await flush(70);
    await advance(2001);
    const afterReadvertise = requests.length;
    await advance(120000);
    console.log(`zero-episode after-readvertise calls=${afterReadvertise} after-120s calls=${requests.length}`);
    expect(afterReadvertise).toBe(2);
    requests[1].resolve(json(guideAtHead('head-live-8', 'generation six after zero episode', 6)));
    await flush(55);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(6);
    harness.view.unmount();
  }, 15000);

  it('does not let remove/re-add mirror pruning turn reducer-rejected evidence into convergence', async () => {
    // Establish canonical head-live-8/gen6 in both the reducer cache and the mirror.
    setupLive('head-live-8', 6);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-live-8', 'canonical generation six', 6)));
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(6));

    // Removing the PR prunes the mirror but not the reducer cache. Re-adding it with a newer
    // advertisement therefore makes the next write decision diverge: mirror empty, cache full.
    daemon.data.forgePrs = [];
    await act(async () => harness.value().refreshWorkspace());
    await flush(55);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(6);

    const requests = installDeferredGuide();
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 7 })];
    await act(async () => harness.value().refreshWorkspace());
    await waitFor(() => expect(requests).toHaveLength(1));
    vi.useFakeTimers();

    // The server has moved to head-live-9 but the summary still says head-live-8. The reducer
    // correctly rejects this moved-head evidence because canonical gen6 is cached; the empty
    // mirror incorrectly accepts it.
    requests[0].resolve(json(guideAtHead('head-live-9', 'moved head generation seven', 7)));
    await flush(60);
    expect(harness.value().state.prGuidesById[PR_ID]?.head_sha).toBe('head-live-8');
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(6);

    // Before the 2 s failure retry, the summary catches up to head-live-9. Actual cached evidence
    // is still head-live-8/gen6, so the retry must fetch. If the stale mirror is consulted instead,
    // it falsely looks converged (head-live-9/gen7) and the timer deletes the attempt.
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-9', latest_guide_seq: 7 })];
    await act(async () => harness.value().refreshWorkspace());
    await flush(60);
    await advance(2001);
    const afterRetryWindow = requests.length;
    await advance(120000);
    console.log(`mirror-prune after-2s calls=${afterRetryWindow} after-120s calls=${requests.length} cache=${harness.value().state.prGuidesById[PR_ID]?.head_sha}/${harness.value().state.prGuidesById[PR_ID]?.generation_seq}`);
    expect(afterRetryWindow).toBe(2);
    requests[1].resolve(json(guideAtHead('head-live-9', 'canonical moved head generation seven', 7)));
    await flush(55);
    expect(harness.value().state.prGuidesById[PR_ID]?.head_sha).toBe('head-live-9');
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(7);
    harness.view.unmount();
  }, 15000);


  it('does not count a pre-signout load as the post-unlock manual epoch when a refresh joins it', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    setupLive('head-world-a', 6);
    let revoked = false;
    daemon.on('GET /api/agents', () => revoked ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
    daemon.on('POST /api/auth/logout', () => { revoked = true; return json({ logged_out: true }); });
    daemon.on('POST /api/auth/session', () => { revoked = false; return json({ session_id: 'fake_session', csrf_token: 'fake_csrf', expires_at: '2099-01-01T00:00:00.000Z' }); });
    const requests = installDeferredGuide();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(requests).toHaveLength(1));
    vi.useFakeTimers();

    await act(async () => { expect(await harness.value().signOut()).toBe(true); });
    await flush(55);
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-world-b', latest_guide_seq: 2 })];
    await act(async () => { expect(await harness.value().unlockDaemon('daemon-token', false)).toBe(true); });
    await flush(80);
    expect(harness.value().state.connectionMode).toBe('live');

    // The dead world-A chain is abandoned at the epoch boundary: the post-unlock world starts
    // its own independent chase immediately instead of queueing behind the never-settling
    // pre-signout read. That chase fails once — failure #1 in the post-unlock accounting.
    await flush(30);
    expect(requests).toHaveLength(2);
    requests[1].resolve(json(null, 500));
    await flush(70);

    // With the chain drained, the owner's manual refresh starts a fresh load immediately and
    // resets the backoff epoch — no trailing queue behind anything.
    let manual: Promise<unknown> | null = null;
    await act(async () => { manual = harness.value().refreshPrAndGuide(PR_ID); });
    await flush(20);
    expect(requests).toHaveLength(3);

    // The pre-signout failure arrives very late. It belongs to the dead world: discarded,
    // never accounted, never resurfacing as a retry-timer step.
    requests[0].resolve(json(null, 500));
    await flush(70);

    // The manual new-world load fails: exactly failure #1 of the manual epoch, retry due at
    // the 2 s step. Had the dead world's failure counted anywhere along the way, the ladder
    // would sit at 10 s or beyond and stay silent here.
    requests[2].resolve(json(null, 500));
    await act(async () => { await manual; });
    await flush(70);
    await advance(2001);
    console.log(`cross-world-accounting after-2s calls=${requests.length}`);
    expect(requests).toHaveLength(4);
    harness.view.unmount();
  }, 15000);

  it('does not write or account an old-world in-flight guide load into the post-unlock world', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    setupLive('head-world-a', 6);
    let revoked = false;
    daemon.on('GET /api/agents', () => revoked ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
    daemon.on('POST /api/auth/logout', () => { revoked = true; return json({ logged_out: true }); });
    daemon.on('POST /api/auth/session', () => { revoked = false; return json({ session_id: 'fake_session', csrf_token: 'fake_csrf', expires_at: '2099-01-01T00:00:00.000Z' }); });
    const requests = installDeferredGuide();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(requests).toHaveLength(1));
    vi.useFakeTimers();

    // Sign out while the world-A guide read is still in flight, then unlock into a world whose
    // same PR id has a different head and a lower current-head generation sequence.
    await act(async () => { expect(await harness.value().signOut()).toBe(true); });
    await flush(55);
    expect(harness.value().state.connectionMode).toBe('locked');
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-world-b', latest_guide_seq: 2 })];
    await act(async () => { expect(await harness.value().unlockDaemon('daemon-token', false)).toBe(true); });
    await flush(80);
    expect(harness.value().state.connectionMode).toBe('live');
    expect(harness.value().state.forgePrs[0]?.head_sha).toBe('head-world-b');
    expect(harness.value().state.prGuidesById[PR_ID]).toBeUndefined();

    // The pre-signout response now arrives. It belongs to the old world and must be discarded;
    // accepting it leaves wrong-head/high-seq evidence that suppresses the new world's fetch.
    requests[0].resolve(json(guideAtHead('head-world-a', 'old world generation nine', 9)));
    await flush(80);
    const contaminated = harness.value().state.prGuidesById[PR_ID];
    await advance(120000);
    console.log(`cross-world calls=${requests.length} cache=${contaminated?.head_sha}/${contaminated?.generation_seq} after-120s-calls=${requests.length}`);
    expect(contaminated).toBeUndefined();
    await advance(2001);
    expect(requests.length).toBeGreaterThan(1);
    harness.view.unmount();
  }, 15000);
});

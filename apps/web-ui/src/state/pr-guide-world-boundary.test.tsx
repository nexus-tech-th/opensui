import { act, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeSocket, installFakeDaemon, json, pullRequest, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';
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

function setupLive(headSha = 'head-shared', latestGuideSeq = 9) {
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

function installAuthControls() {
  let revoked = false;
  daemon.on('POST /api/auth/logout', () => { revoked = true; return json({ logged_out: true }); });
  daemon.on('POST /api/auth/session', () => {
    revoked = false;
    return json({ session_id: 'fake_session', csrf_token: 'fake_csrf', expires_at: '2099-01-01T00:00:00.000Z' });
  });
  return {
    setRevoked(value: boolean) { revoked = value; if (value) daemon.endSession(); },
    revoked() { return revoked; },
  };
}

beforeEach(() => {
  delete window.__OPENSUI_CONFIG__;
  daemon = installFakeDaemon();
});

afterEach(() => {
  vi.useRealTimers();
});

describe('review-d17 extended world-boundary probes', () => {
  it('applies a silently replaced session boundary even when post-auth rehydration never settles', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    setupLive('head-shared', 9);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'world A generation nine evidence', 9)));

    let revoked = false;
    let blockAgents = false;
    let sessionPosts = 0;
    const blockedAgents: Array<Deferred<Response>> = [];
    daemon.on('POST /api/auth/session', () => {
      sessionPosts += 1;
      revoked = false;
      return json({ session_id: `session_${sessionPosts}`, csrf_token: 'fake_csrf', expires_at: '2099-01-01T00:00:00.000Z' });
    });
    daemon.on('GET /api/agents', () => {
      if (revoked) return json({ error: 'unauthorized' }, 401);
      if (blockAgents) {
        const request = deferred<Response>();
        blockedAgents.push(request);
        return request.promise;
      }
      return json(daemon.data.agents);
    });

    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(9));
    const epochBefore = harness.value().worldEpoch();

    // The replacement world is restored behind the same endpoint. Its server-side latest for the
    // same head is only 2, but the post-auth central snapshot will never finish publishing that fact.
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-shared', latest_guide_seq: 2 })];
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'world B generation two evidence', 2)));
    revoked = true;
    daemon.endSession();
    blockAgents = true;
    // The replacement daemon answering behind the same endpoint is a different process world:
    // its very first response (including the session exchange itself) carries a new boot id.
    daemon.rotateBootId();

    await act(async () => { expect(await harness.value().retryPanel('agents')).toBe(false); });
    await waitFor(() => expect(sessionPosts).toBeGreaterThan(0));
    await waitFor(() => expect(blockedAgents.length).toBeGreaterThan(0));
    await flush(100);
    const epochDuringHungHydrate = harness.value().worldEpoch();

    // The visible manual recovery action does refresh the PR summary first, then reads the guide.
    let manual: Promise<unknown> | null = null;
    await act(async () => { manual = harness.value().refreshPrAndGuide(PR_ID); });
    await flush(120);
    await act(async () => { await manual; });
    const observed = harness.value().state.prGuidesById[PR_ID];
    console.log(`hung-reauth-boundary epoch=${epochBefore}->${epochDuringHungHydrate} cache=${observed?.head_sha}/${observed?.generation_seq} summary=${observed?.summary} blockedAgents=${blockedAgents.length}`);
    harness.view.unmount();

    // Correct behavior: the session replacement is a boundary as soon as it is known, so the old
    // generation-9 object is gone and the manual refresh can converge to world-B generation 2.
    expect(observed?.generation_seq).toBe(2);
  }, 15000);

  it('does not lose a silently replaced session boundary when a second hydration supersedes the re-authenticating one', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    setupLive('head-shared', 9);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'world A generation nine evidence', 9)));

    let revoked = false;
    let sessionPosts = 0;
    let holdNextSessionProbe = false;
    let sessionPostsWhenArmed = 0;
    const heldSessionProbes: Array<Deferred<Response>> = [];
    daemon.on('POST /api/auth/session', () => {
      sessionPosts += 1;
      revoked = false;
      return json({ session_id: `session_${sessionPosts}`, csrf_token: 'fake_csrf', expires_at: '2099-01-01T00:00:00.000Z' });
    });
    daemon.on('GET /api/auth/session', () => {
      if (sessionPosts > sessionPostsWhenArmed && holdNextSessionProbe) {
        holdNextSessionProbe = false;
        const request = deferred<Response>();
        heldSessionProbes.push(request);
        return request.promise;
      }
      return json({ authenticated: false, mode: 'none' });
    });
    daemon.on('GET /api/auth/status', () => json({ authenticated: false, mode: 'none' }));
    daemon.on('GET /api/agents', () => revoked ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));

    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(9));
    const epochBefore = harness.value().worldEpoch();

    revoked = true;
    daemon.rotateBootId();
    // The replacement world's store is consistent with its own lower advertisement.
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'world B generation two evidence', 2)));
    sessionPostsWhenArmed = sessionPosts;
    holdNextSessionProbe = true;
    await act(async () => { expect(await harness.value().retryPanel('agents')).toBe(false); });
    await waitFor(() => expect(heldSessionProbes.length).toBe(1));

    // At this point createAuthSessionDirect has already incremented the module-level session
    // generation, but the first re-authenticating hydration is still inside bootstrap. Start a
    // superseding hydration now: it captures the ALREADY incremented generation as its baseline.
    let secondHydrate: Promise<void> | null = null;
    await act(async () => { secondHydrate = harness.value().refreshWorkspace(); await ticks(3); });
    heldSessionProbes[0].resolve(json({ authenticated: true, mode: 'session', session_id: `session_${sessionPosts}`, csrf_token: 'fake_csrf', expires_at: '2099-01-01T00:00:00.000Z' }));
    await flush(140);
    await act(async () => { await secondHydrate; });
    await flush(80);

    const epochAfter = harness.value().worldEpoch();
    const observed = harness.value().state.prGuidesById[PR_ID];
    console.log(`superseded-reauth-boundary epoch=${epochBefore}->${epochAfter} cache=${observed?.head_sha}/${observed?.generation_seq} posts=${sessionPosts}`);
    harness.view.unmount();
    // The boundary is never lost: the world-A generation-9 object is gone no matter which
    // hydration wins. Anything later cached is revalidated world-B evidence.
    expect(observed?.generation_seq ?? 2).not.toBe(9);
    expect(observed?.summary ?? '').not.toBe('world A generation nine evidence');
    expect(epochAfter).toBeGreaterThan(epochBefore);
  }, 15000);

  it('treats a websocket reconnect after a hot daemon replacement as a guide-cache world boundary', async () => {
    setupLive('head-shared', 9);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'pre-restart generation nine evidence', 9)));
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(9));
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));

    // A hot restart/replacement can drop the websocket and answer the very next HTTP request
    // without any hydration ever observing daemonReachable=false. The replacement world behind
    // the same endpoint has only generation 2 for the same head.
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-shared', latest_guide_seq: 2 })];
    daemon.rotateBootId();
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'post-restart generation two evidence', 2)));
    vi.useFakeTimers();
    const first = FakeSocket.latest();
    act(() => { first.open(); });
    act(() => { first.drop(); });
    await act(async () => { await vi.advanceTimersByTimeAsync(1001); });
    await flush(20);
    const second = FakeSocket.latest();
    expect(second).not.toBe(first);
    act(() => { second.open(); });
    await flush(120);

    const observed = harness.value().state.prGuidesById[PR_ID];
    console.log(`hot-websocket-reconnect cache=${observed?.head_sha}/${observed?.generation_seq} latest=${harness.value().state.forgePrs[0]?.latest_guide_seq} sockets=${FakeSocket.instances.length}`);
    harness.view.unmount();
    // The pre-restart generation-9 object never survives the hello-proven world change;
    // anything cached afterwards is revalidated new-world evidence.
    expect(observed?.generation_seq ?? 2).not.toBe(9);
    expect(observed?.summary ?? '').not.toBe('pre-restart generation nine evidence');
  }, 15000);

  for (const outcome of ['success', 'failure'] as const) {
    it(`does not resurrect a pre-boundary trailing chain when an abandoned orphan resolves late with ${outcome}`, async () => {
      window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
      const auth = installAuthControls();
      setupLive('head-world-a', 6);
      daemon.on('GET /api/agents', () => auth.revoked() ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
      const requests = installDeferredGuide();
      const harness = renderWithWorkspace(<div />);
      await harness.ready('live');
      await waitFor(() => expect(requests).toHaveLength(1));

      // Queue a manual trailing run behind the world-A request, then cross into world B while
      // request zero is still open. The post-unlock reconciliation correctly starts request one.
      let manual: Promise<unknown> | null = null;
      await act(async () => { manual = harness.value().refreshPrAndGuide(PR_ID); });
      await flush(20);
      await act(async () => { expect(await harness.value().signOut()).toBe(true); });
      await flush(70);
      daemon.data.forgePrs = [pullRequest({ head_sha: 'head-world-b', latest_guide_seq: 2 })];
      await act(async () => { expect(await harness.value().unlockDaemon('daemon-token', false)).toBe(true); });
      await flush(100);
      expect(harness.value().state.connectionMode).toBe('live');
      await waitFor(() => expect(requests).toHaveLength(2));

      requests[0].resolve(outcome === 'success'
        ? json(guideAtHead('head-world-a', 'orphaned world A evidence', 9))
        : json(null, 500));
      await flush(120);
      const afterOrphanSettled = requests.length;
      console.log(`orphan-${outcome}-with-trailing after-settle-requests=${afterOrphanSettled} chainEntries=${harness.value().countPrGuideLoadEntries()} inFlight=${String(harness.value().state.prGuideLoadsInFlightById[PR_ID])}`);

      for (const request of requests.slice(1)) request.resolve(json(null, 500));
      await flush(60);
      await act(async () => { await manual; });
      harness.view.unmount();

      // Correct behavior: an abandoned dead-world chain must drain without starting its queued
      // trailing continuation. Only the original orphan and the new world's independent request may exist.
      expect(afterOrphanSettled).toBe(2);
    }, 15000);
  }

  it('accepts a legitimate newer read even when the summary advertisement lags', async () => {
    setupLive('head-shared', 6);
    const requests = installDeferredGuide();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(requests).toHaveLength(1));

    // Generation 7 commits after the summary snapshot that still advertises 6. Within one
    // provable boot world it is legitimate current-head evidence: no cap rejects it, and the
    // cache converges without any manual action.
    requests[0].resolve(json(guideAtHead('head-shared', 'legitimate generation seven evidence', 7)));
    await flush(90);
    const observed = harness.value().state.prGuidesById[PR_ID];
    console.log(`lagging-summary cache=${observed?.head_sha}/${observed?.generation_seq} guideRequests=${requests.length}`);
    harness.view.unmount();
    expect(observed?.generation_seq).toBe(7);
  }, 15000);

  it('resets the guide cache when the boot id changes on an HTTP response alone', async () => {
    setupLive('head-shared', 9);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'world A generation nine evidence', 9)));
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(9));

    daemon.rotateBootId();
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-shared', latest_guide_seq: 2 })];
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'world B generation two evidence', 2)));
    await act(async () => { await harness.value().refreshWorkspace(); });
    await flush(100);
    const observed = harness.value().state.prGuidesById[PR_ID];
    console.log(`boot-http-only cache=${observed?.head_sha}/${observed?.generation_seq}`);
    harness.view.unmount();
    expect(observed?.summary ?? '').not.toBe('world A generation nine evidence');
  }, 15000);

  it('resets the guide cache when the boot id changes in a websocket hello alone', async () => {
    setupLive('head-shared', 9);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'world A generation nine evidence', 9)));
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(9));
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));

    // No HTTP traffic carries the rotation at all: only the reopened socket's hello proves it.
    daemon.rotateBootId();
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-shared', latest_guide_seq: 2 })];
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'world B generation two evidence', 2)));
    const socket = FakeSocket.latest();
    act(() => { socket.open(); });
    await flush(60);
    expect(harness.value().state.prGuidesById[PR_ID]?.summary ?? '').not.toBe('world A generation nine evidence');
    harness.view.unmount();
  }, 15000);

  it('does not reset or storm when reconnect churn carries an unchanged boot id', async () => {
    setupLive('head-shared', 9);
    const requests = installDeferredGuide();
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'stable world evidence', 9)));
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(9));
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));
    const guideCallsBefore = daemon.callsTo('GET', GUIDE_PATH).length;

    vi.useFakeTimers();
    const first = FakeSocket.latest();
    act(() => { first.drop(); });
    await act(async () => { await vi.advanceTimersByTimeAsync(1001); });
    await flush(20);
    const second = FakeSocket.latest();
    act(() => { second.open(); });
    await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
    await flush(80);
    vi.useRealTimers();

    // Same boot id, same world: the cache is fully intact and no evidence refetch storm started.
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(9);
    expect(daemon.callsTo('GET', GUIDE_PATH).length).toBe(guideCallsBefore);
    harness.view.unmount();
  }, 15000);
});

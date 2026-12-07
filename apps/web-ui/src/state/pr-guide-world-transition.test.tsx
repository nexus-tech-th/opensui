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

function setupLive(headSha = 'head-world-a', latestGuideSeq = 6) {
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

describe('review-d16 world-transition chain probes', () => {
  it('does not strand post-unlock automatic/manual recovery behind a never-settling pre-signout guide request', async () => {
    const auth = installAuthControls();
    setupLive('head-world-a', 6);
    daemon.on('GET /api/agents', () => auth.revoked() ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
    const requests = installDeferredGuide();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(requests).toHaveLength(1));

    await act(async () => { expect(await harness.value().signOut()).toBe(true); });
    await flush(70);
    expect(harness.value().state.connectionMode).toBe('locked');

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-world-b', latest_guide_seq: 2 })];
    await act(async () => { expect(await harness.value().unlockDaemon('daemon-token', false)).toBe(true); });
    await flush(100);
    expect(harness.value().state.connectionMode).toBe('live');
    expect(harness.value().state.forgePrs[0]?.head_sha).toBe('head-world-b');

    // The new world advertises generation 2 and has an empty cache. A live-world chase must not
    // wait behind the old world's forever-pending request. Explicitly exercise the visible manual
    // recovery path too: it must start fresh work rather than only queue behind the dead chain.
    let manual: Promise<unknown> | null = null;
    await act(async () => { manual = harness.value().refreshPrAndGuide(PR_ID); });
    await flush(60);
    console.log(`hung-cross-world-chain post-unlock-requests=${requests.length} inFlight=${String(harness.value().state.prGuideLoadsInFlightById[PR_ID])} manual=${String(manual !== null)}`);
    expect(requests.length).toBeGreaterThan(1);

    harness.view.unmount();
  }, 15000);

  it('discards a pre-outage guide response after the daemon reconnects into a different live world', async () => {
    setupLive('head-shared', 6);
    const requests = installDeferredGuide();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(requests).toHaveLength(1));

    // The daemon disappears while the world-A guide read is in flight. An already-live workspace
    // intentionally stays in live mode with the last data rather than entering demo mode.
    daemon.setOffline(true);
    await act(async () => { await harness.value().refreshWorkspace(); });
    await flush(80);
    expect(harness.value().state.daemonReachable).toBe(false);
    expect(harness.value().state.connectionMode).toBe('live');

    // The process that answers afterwards cannot be proven to be the same world. Here the same
    // PR/head exists but its newest server generation is lower — exactly what a restarted or
    // restored daemon can produce. Because the mode stayed live, no epoch or cache boundary exists.
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-shared', latest_guide_seq: 2 })];
    // The process answering afterwards is a different daemon world — modeled exactly the way
    // the real wire proves it: a rotated server boot id on its very first response.
    daemon.rotateBootId();
    daemon.setOffline(false);
    await act(async () => { await harness.value().refreshWorkspace(); });
    await flush(90);
    expect(harness.value().state.daemonReachable).toBe(true);
    expect(harness.value().state.forgePrs[0]?.latest_guide_seq).toBe(2);

    requests[0].resolve(json(guideAtHead('head-shared', 'pre-outage generation nine evidence', 9)));
    await flush(90);
    console.log(`reconnect-cross-world cache=${harness.value().state.prGuidesById[PR_ID]?.head_sha}/${harness.value().state.prGuidesById[PR_ID]?.generation_seq} calls=${requests.length}`);
    expect(harness.value().state.prGuidesById[PR_ID]).toBeUndefined();

    harness.view.unmount();
  }, 15000);

  it('does not carry already-cached guide evidence across an outage/reconnect without revalidation', async () => {
    setupLive('head-shared', 9);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'pre-outage generation nine evidence', 9)));
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(9));

    daemon.setOffline(true);
    await act(async () => { await harness.value().refreshWorkspace(); });
    await flush(80);
    expect(harness.value().state.daemonReachable).toBe(false);

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-shared', latest_guide_seq: 2 })];
    daemon.rotateBootId();
    // The restored world's store is consistent with its own advertisement: generation 2.
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'post-restart generation two evidence', 2)));
    daemon.setOffline(false);
    await act(async () => { await harness.value().refreshWorkspace(); });
    await flush(90);
    // The pre-outage object never crosses the boundary: anything cached afterwards is
    // revalidated new-world evidence, provably refetched because its content differs.
    console.log(`reconnect-cached-world cache=${harness.value().state.prGuidesById[PR_ID]?.head_sha}/${harness.value().state.prGuidesById[PR_ID]?.generation_seq}`);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq ?? 2).not.toBe(9);
    expect(harness.value().state.prGuidesById[PR_ID]?.summary ?? '').not.toBe('pre-outage generation nine evidence');

    harness.view.unmount();
  }, 15000);

  it('discards pre-expiry evidence when a 401 is silently re-authenticated without a locked mode', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    const auth = installAuthControls();
    setupLive('head-shared', 6);
    daemon.on('GET /api/agents', () => auth.revoked() ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
    const requests = installDeferredGuide();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(requests).toHaveLength(1));

    // Expire/revoke the session, then let an ordinary panel read discover it. Central hydration
    // immediately exchanges the still-available bootstrap credential, so the user never passes
    // through a visible locked mode — but the old and new authenticated sessions are different.
    auth.setRevoked(true);
    // The still-available bootstrap credential is exchanged against the replacement daemon:
    // its session response carries the new world's boot id.
    daemon.rotateBootId();
    await act(async () => { expect(await harness.value().retryPanel('agents')).toBe(false); });
    await flush(120);
    expect(harness.value().state.connectionMode).toBe('live');
    expect(auth.revoked()).toBe(false);

    requests[0].resolve(json(guideAtHead('head-shared', 'pre-expiry generation nine evidence', 9)));
    await flush(90);
    console.log(`silent-reauth-cross-session cache=${harness.value().state.prGuidesById[PR_ID]?.head_sha}/${harness.value().state.prGuidesById[PR_ID]?.generation_seq}`);
    expect(harness.value().state.prGuidesById[PR_ID]).toBeUndefined();

    harness.view.unmount();
  }, 15000);
});

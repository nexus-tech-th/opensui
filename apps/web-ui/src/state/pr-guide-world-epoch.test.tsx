import { act, fireEvent, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { installFakeDaemon, json, pullRequest, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';
import { PrGuide } from '../components/review/PrGuide';
import { useWorkspace } from './workspace';
import type { ForgePrGuideDto } from '../types/protocol';

const PR_ID = 'pr_live_7';
const GUIDE_PATH = '/api/forge/prs/pr_live_7/guide';
const REGENERATE_PATH = '/api/forge/prs/pr_live_7/guide/regenerate';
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
    setRevoked(value: boolean) { revoked = value; },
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

describe('review-d15 extended world-epoch probes', () => {
  it('discards an in-flight guide success that completes after an auth-expiry lock and re-unlock world change', async () => {
    const auth = installAuthControls();
    setupLive('head-world-a', 6);
    daemon.on('GET /api/agents', () => auth.revoked() ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
    const requests = installDeferredGuide();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(requests).toHaveLength(1));

    // Expire the session without an explicit sign-out. This is still a world boundary: the
    // owner can unlock with a rotated token or against a different daemon/account.
    auth.setRevoked(true);
    await act(async () => { await harness.value().refreshWorkspace(); });
    await flush(80);
    expect(harness.value().state.connectionMode).toBe('locked');

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-world-b', latest_guide_seq: 2 })];
    await act(async () => { expect(await harness.value().unlockDaemon('daemon-token', false)).toBe(true); });
    await flush(90);
    expect(harness.value().state.connectionMode).toBe('live');
    expect(harness.value().state.forgePrs[0]?.head_sha).toBe('head-world-b');
    expect(harness.value().state.prGuidesById[PR_ID]).toBeUndefined();

    // The pre-expiry response now arrives. Auth expiry, the unlock attempt, and the unlock
    // completion each advanced the world epoch, so the dead world's write is discarded.
    requests[0].resolve(json(guideAtHead('head-world-a', 'expired-session world A evidence', 9)));
    await flush(80);
    console.log(`expiry-cross-world cache=${harness.value().state.prGuidesById[PR_ID]?.head_sha}/${harness.value().state.prGuidesById[PR_ID]?.generation_seq}`);
    expect(harness.value().state.prGuidesById[PR_ID]).toBeUndefined();
    harness.view.unmount();
  }, 15000);

  it('discards a regeneration write that completes after sign-out and unlock', async () => {
    const auth = installAuthControls();
    setupLive('head-world-a', 0);
    daemon.on('GET /api/agents', () => auth.revoked() ? json({ error: 'unauthorized' }, 401) : json(daemon.data.agents));
    const regeneration = deferred<Response>();
    daemon.on(`POST ${REGENERATE_PATH}`, () => regeneration.promise);

    const oldGuide = guideAtHead('head-world-a', 'old world regenerated evidence', 9);
    function Surface() {
      const workspace = useWorkspace();
      return <PrGuide guide={oldGuide} onRegenerated={workspace.setPrGuide} />;
    }
    const harness = renderWithWorkspace(<Surface />);
    await harness.ready('live');
    fireEvent.click(await screen.findByRole('button', { name: /Recompute guide/ }));
    await waitFor(() => expect(daemon.callsTo('POST', REGENERATE_PATH)).toHaveLength(1));

    await act(async () => { expect(await harness.value().signOut()).toBe(true); });
    await flush(70);
    expect(harness.value().state.connectionMode).toBe('locked');
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-world-b', latest_guide_seq: 2 })];
    await act(async () => { expect(await harness.value().unlockDaemon('daemon-token', false)).toBe(true); });
    await flush(90);
    expect(harness.value().state.connectionMode).toBe('live');
    expect(harness.value().state.prGuidesById[PR_ID]).toBeUndefined();

    regeneration.resolve(json({ guide: oldGuide, has_diff_evidence: true, coverage_complete: true }));
    await flush(90);
    console.log(`regeneration-cross-world cache=${harness.value().state.prGuidesById[PR_ID]?.head_sha}/${harness.value().state.prGuidesById[PR_ID]?.generation_seq}`);
    expect(harness.value().state.prGuidesById[PR_ID]).toBeUndefined();
    harness.view.unmount();
  }, 15000);

  it('discards a trailing load started after revocation but before the locked hydrate lands', async () => {
    const auth = installAuthControls();
    setupLive('head-world-a', 6);
    const blockedAgents: Array<Deferred<Response>> = [];
    daemon.on('GET /api/agents', () => {
      if (!auth.revoked()) return json(daemon.data.agents);
      const request = deferred<Response>();
      blockedAgents.push(request);
      return request.promise;
    });
    const requests = installDeferredGuide();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(requests).toHaveLength(1));

    // Queue exactly one manual trailing run while the first world-A load is occupied.
    let manual: Promise<unknown> | null = null;
    await act(async () => { manual = harness.value().refreshPrAndGuide(PR_ID); });
    await flush(20);
    expect(requests).toHaveLength(1);

    // Sign out, then hold the post-logout snapshot open. The second sign-out epoch increment
    // has already happened, but the reducer still publicly says live until that snapshot ends.
    let signOutPromise: Promise<boolean> | null = null;
    await act(async () => { signOutPromise = harness.value().signOut(); });
    await waitFor(() => expect(blockedAgents.length).toBeGreaterThan(0));
    expect(harness.value().state.connectionMode).toBe('live');

    // Finish the old run inside that crack. The transition-start contract refuses to start the
    // trailing run while the sign-out transition is in flight — no transition-gap request exists
    // at all, so nothing can leak into either world from the interlude.
    requests[0].resolve(json(null, 500));
    await flush(90);
    console.log(`post-revocation trailing requests-before-lock=${requests.length}`);
    expect(requests).toHaveLength(1);

    for (const request of blockedAgents) request.resolve(json({ error: 'unauthorized' }, 401));
    await act(async () => { expect(await signOutPromise).toBe(true); });
    await flush(80);
    expect(harness.value().state.connectionMode).toBe('locked');

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-world-b', latest_guide_seq: 2 })];
    await act(async () => { expect(await harness.value().unlockDaemon('daemon-token', false)).toBe(true); });
    await flush(100);
    expect(harness.value().state.connectionMode).toBe('live');
    expect(harness.value().state.prGuidesById[PR_ID]).toBeUndefined();

    // The only further request is the post-unlock world's own chase. Even a foreign world-A
    // generation-9 response to it contradicts the advertising world (latest 2) and is rejected
    // by the foreign-ordering cap before any cache write.
    await waitFor(() => expect(requests.length).toBeGreaterThan(1));
    requests[requests.length - 1].resolve(json(guideAtHead('head-world-a', 'post-revocation trailing evidence', 9)));
    await flush(90);
    console.log(`post-revocation trailing cache=${harness.value().state.prGuidesById[PR_ID]?.head_sha}/${harness.value().state.prGuidesById[PR_ID]?.generation_seq}`);
    expect(harness.value().state.prGuidesById[PR_ID]).toBeUndefined();
    await act(async () => { await manual; });
    harness.view.unmount();
  }, 15000);

  it('queues a newer advertisement as a trailing run even after the older in-flight state is published', async () => {
    setupLive('head-live-8', 6);
    const requests = installDeferredGuide();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(requests).toHaveLength(1));
    await waitFor(() => expect(harness.value().state.prGuideLoadsInFlightById[PR_ID]).not.toBeUndefined());

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 7 })];
    await act(async () => harness.value().refreshWorkspace());
    await flush(60);
    expect(requests).toHaveLength(1);

    vi.useFakeTimers();
    requests[0].resolve(json(null, 500));
    await flush(90);
    console.log(`newer-published-inflight immediate calls=${requests.length}`);
    expect(requests).toHaveLength(2);
    requests[1].resolve(json(guideAtHead('head-live-8', 'generation seven recovered evidence', 7)));
    await flush(55);
    expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(7);
    harness.view.unmount();
  }, 15000);

  it('characterizes null and unknown canonical heads as fail-closed but bounded', async () => {
    for (const head of [null, 'unknown'] as const) {
      daemon = installFakeDaemon();
      daemon.data.attention = [];
      daemon.data.forgePrs = [pullRequest({ head_sha: head as unknown as string, latest_guide_seq: 6 })];
      daemon.on('GET /api/secrets/requests', () => json([]));
      const requests = installDeferredGuide();
      const harness = renderWithWorkspace(<div />);
      await harness.ready('live');
      await waitFor(() => expect(requests).toHaveLength(1));
      vi.useFakeTimers();
      requests[0].resolve(json(guideAtHead('head-real', 'real head evidence', 6)));
      await flush(70);
      expect(harness.value().state.prGuidesById[PR_ID]?.head_sha).toBe('head-real');
      await advance(2001);
      expect(requests.length).toBeGreaterThanOrEqual(2);
      for (let index = 1; index < requests.length; index += 1) requests[index].resolve(json(null, 500));
      await flush(60);
      await advance(120000);
      console.log(`canonical-${String(head)} calls=${requests.length}`);
      expect(requests.length).toBeLessThanOrEqual(4);
      harness.view.unmount();
      vi.useRealTimers();
    }
  }, 20000);
});

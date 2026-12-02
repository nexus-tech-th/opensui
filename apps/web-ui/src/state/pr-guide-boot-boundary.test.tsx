import { act, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeSocket, installFakeDaemon, json, pullRequest, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';
import type { ForgePrGuideDto } from '../types/protocol';
import { api } from '../lib/api';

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

function wrapFetch(transform: (response: Response) => Response) {
  const inner = daemon.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
  vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => transform(await inner(String(input), init ?? {})));
}

beforeEach(() => {
  delete window.__OPENSUI_CONFIG__;
  daemon = installFakeDaemon();
});

afterEach(() => {
  vi.useRealTimers();
});

describe('review-d18 boot-boundary adversarial probes', () => {
  it('keeps websocket events live after the replacement hello proves a new boot world', async () => {
    setupLive('head-shared', 9);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'stable guide', 9)));
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));

    const first = FakeSocket.latest();
    act(() => { first.open(); });
    await flush(30);
    const epochBefore = harness.value().worldEpoch();

    daemon.rotateBootId('boot-replacement');
    vi.useFakeTimers();
    act(() => { first.drop(); });
    await act(async () => { await vi.advanceTimersByTimeAsync(1001); });
    await flush(20);
    const second = FakeSocket.latest();
    expect(second).not.toBe(first);
    act(() => { second.open(); });
    await flush(100);
    vi.useRealTimers();
    const epochAfterHello = harness.value().worldEpoch();

    act(() => {
      second.emit({ type: 'agent_status_changed', agent_id: 'live_agent', status: 'CODING', active_children: 0 });
    });
    await flush(30);
    const status = harness.value().state.agents.find((agent) => agent.id === 'live_agent')?.status;
    console.log(`post-replacement-websocket epoch=${epochBefore}->${epochAfterHello} status=${status}`);
    harness.view.unmount();
    expect(status).toBe('CODING');
  }, 15000);

  it('does not let a late old-world response drag the client back into the dead boot world', async () => {
    setupLive('head-shared', 9);
    wrapFetch((response) => {
      const forcedBoot = response.headers.get('x-simulated-boot-id');
      if (forcedBoot) {
        response.headers.set('x-opensui-boot-id', forcedBoot);
        response.headers.delete('x-simulated-boot-id');
      }
      return response;
    });
    const requests = installDeferredGuide();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(requests).toHaveLength(1));
    const epochBefore = harness.value().worldEpoch();

    // The endpoint has already switched to replacement world B. This response initializes the
    // boundary while the world-A guide request above is still in flight.
    daemon.rotateBootId('boot-replacement');
    await act(async () => { await harness.value().retryPanel('forge'); });
    await flush(90);
    const epochAfterReplacement = harness.value().worldEpoch();

    // In a real overlapping replacement this deferred response was generated by world A and keeps
    // world A's boot id even though it arrives after B was observed. It is a straggler, not a rollback.
    const oldWorldResponse = json(guideAtHead('head-shared', 'late world A generation nine evidence', 9));
    oldWorldResponse.headers.set('x-simulated-boot-id', 'boot-test-default');
    requests[0].resolve(oldWorldResponse);
    await flush(120);
    const epochAfterStraggler = harness.value().worldEpoch();
    console.log(`old-world-straggler epoch=${epochBefore}->${epochAfterReplacement}->${epochAfterStraggler} guideRequests=${requests.length} agentCalls=${daemon.callsTo('GET', '/api/agents').length}`);
    harness.view.unmount();
    expect(epochAfterReplacement).toBeGreaterThan(epochBefore);
    expect(epochAfterStraggler).toBe(epochAfterReplacement);
  }, 15000);

  it('treats the first appearance of a boot id after a headerless old daemon as a world boundary', async () => {
    setupLive('head-shared', 9);
    let stripBootHeaders = true;
    wrapFetch((response) => {
      if (stripBootHeaders) response.headers.delete('x-opensui-boot-id');
      return response;
    });
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'old daemon generation nine evidence', 9)));
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(9));

    // Roll forward from a pre-boot-id daemon to the new build behind the same endpoint. The first
    // stamped response is world evidence too: initializing tracking silently must not preserve A.
    daemon.rotateBootId('boot-after-upgrade');
    stripBootHeaders = false;
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-shared', latest_guide_seq: 2 })];
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'upgraded daemon generation two evidence', 2)));
    await act(async () => { await harness.value().refreshWorkspace(); });
    await flush(100);
    await act(async () => { await harness.value().refreshPrAndGuide(PR_ID); });
    await flush(100);

    const observed = harness.value().state.prGuidesById[PR_ID];
    console.log(`headerless-upgrade cache=${observed?.head_sha}/${observed?.generation_seq} summary=${observed?.summary}`);
    harness.view.unmount();
    expect(observed?.generation_seq).toBe(2);
  }, 15000);

  it('resolves a trailing guide waiter promptly when sign-out abandons its chain', async () => {
    window.__OPENSUI_CONFIG__ = { apiBaseUrl: 'http://127.0.0.1:4310', token: 'daemon-token' };
    setupLive('head-shared', 9);
    daemon.on('POST /api/auth/logout', () => json({ logged_out: true }));
    const requests = installDeferredGuide();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(requests).toHaveLength(1));

    let manual: Promise<unknown> | null = null;
    await act(async () => { manual = harness.value().refreshPrAndGuide(PR_ID); });
    let settled = false;
    void (manual as unknown as Promise<unknown>).then(() => { settled = true; }, () => { settled = true; });
    await act(async () => { expect(await harness.value().signOut()).toBe(true); });
    await flush(140);
    console.log(`signout-trailing-waiter settled=${settled} chainEntries=${harness.value().countPrGuideLoadEntries()} mode=${harness.value().state.connectionMode}`);
    harness.view.unmount();
    expect(settled).toBe(true);
  }, 15000);

  it('bounds alternating boot worlds and enters the degraded flap state', async () => {
    setupLive('head-shared', 9);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'stable guide', 9)));
    // Every response alternates between two daemon worlds — the multi-daemon/proxy nightmare.
    let flip = false;
    wrapFetch((response) => {
      flip = !flip;
      response.headers.set('x-opensui-boot-id', flip ? 'boot-flap-a' : 'boot-flap-b');
      return response;
    });
    const harness = renderWithWorkspace(<div />);
    // Refused evidence is never delivered now: mismatched reads fail closed instead of feeding
    // foreign bytes to the snapshot. The degraded state is reached within seconds of the flap.
    await waitFor(() => expect(api.isBootWorldDegraded()).toBe(true), { timeout: 5000 });

    // With no manual action at all, a degraded world produces zero automatic traffic: no
    // hydration storm, no background revalidation — evidence refusal is genuinely paused.
    await flush(100);
    const quietBaseline = daemon.callsTo('GET', '/api/agents').length;
    await flush(120);
    const quietGrowth = daemon.callsTo('GET', '/api/agents').length - quietBaseline;

    // Manual rounds still work through the flap: each read retries within its tight bound, so
    // cost is strictly proportional to explicit owner action — never to the flap itself.
    const epochBefore = harness.value().worldEpoch();
    const agentCallsBefore = daemon.callsTo('GET', '/api/agents').length;
    for (let round = 0; round < 4; round += 1) {
      await act(async () => { await harness.value().refreshWorkspace().catch(() => undefined); });
      await flush(30);
    }
    const agentCalls = daemon.callsTo('GET', '/api/agents').length - agentCallsBefore;
    const epochEnd = harness.value().worldEpoch();
    console.log(`flap-alternation epoch=${epochBefore}->${epochEnd} agentCalls=${agentCalls} quietGrowth=${quietGrowth} degraded=${api.isBootWorldDegraded()}`);
    harness.view.unmount();
    expect(api.isBootWorldDegraded()).toBe(true);
    expect(epochEnd).toBe(epochBefore);
    expect(quietGrowth).toBe(0);
    expect(agentCalls).toBeLessThanOrEqual(12);
  }, 20000);

  it('treats a headerless response after a known boot id as an unproven-world boundary', async () => {
    setupLive('head-shared', 9);
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'boot world generation nine evidence', 9)));
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.prGuidesById[PR_ID]?.generation_seq).toBe(9));
    const epochBefore = harness.value().worldEpoch();

    // Rollback/stripping intermediary: the boot header disappears after being known. Exactly one
    // conservative boundary — never a per-response storm.
    let strip = true;
    wrapFetch((response) => {
      if (strip) response.headers.delete('x-opensui-boot-id');
      return response;
    });
    await act(async () => { await harness.value().refreshWorkspace(); });
    await flush(80);
    const epochAfterLoss = harness.value().worldEpoch();
    await act(async () => { await harness.value().refreshWorkspace(); });
    await flush(80);
    const epochAfterMore = harness.value().worldEpoch();
    console.log(`headerless-rollback epoch=${epochBefore}->${epochAfterLoss}->${epochAfterMore}`);
    harness.view.unmount();
    expect(epochAfterLoss).toBeGreaterThan(epochBefore);
    expect(epochAfterMore).toBe(epochAfterLoss);
  }, 15000);

});

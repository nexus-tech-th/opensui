import { act, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeSocket, installFakeDaemon, json, pullRequest, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';
import { api } from '../lib/api';
import type { ForgePrGuideDto } from '../types/protocol';

const PR_ID = 'pr_live_7';
const GUIDE_PATH = '/api/forge/prs/pr_live_7/guide';
let daemon: FakeDaemon;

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

function setupLive(headSha = 'head-shared', latestGuideSeq = 0) {
  daemon.data.attention = [];
  daemon.data.forgePrs = [pullRequest({ head_sha: headSha, latest_guide_seq: latestGuideSeq })];
  daemon.on('GET /api/secrets/requests', () => json([]));
}

beforeEach(() => {
  delete window.__OPENSUI_CONFIG__;
  daemon = installFakeDaemon();
});

afterEach(() => {
  vi.useRealTimers();
});

describe('review-d19 generation and degraded-world adversarial probes', () => {
  it('does not adopt a websocket hello whose connection started before an HTTP-proven boundary', async () => {
    setupLive('head-shared', 0);
    const inner = daemon.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
    let holdPostBoundaryApi = false;
    vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
      const path = new URL(String(input), 'http://daemon.test').pathname;
      // Once the one-shot health probe has proven world B, hold the replacement hydration open.
      // Then there is no later B response that can hide a backwards websocket oscillation.
      if (holdPostBoundaryApi && path !== '/health') return new Promise<Response>(() => {});
      return inner(String(input), init ?? {});
    });
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));

    const first = FakeSocket.latest();
    act(() => { first.open(); });
    await flush(30);

    // The reconnect handshake starts while the old world is still the one this socket can reach.
    // Before its hello arrives, HTTP proves that replacement world B is now in force.
    vi.useFakeTimers();
    act(() => { first.drop(); });
    await act(async () => { await vi.advanceTimersByTimeAsync(1001); });
    await flush(20);
    const second = FakeSocket.latest();
    expect(second).not.toBe(first);
    vi.useRealTimers();

    holdPostBoundaryApi = true;
    daemon.rotateBootId('boot-replacement');
    await act(async () => { await api.health(); });
    await flush(60);
    const acceptedAfterHttp = api.getAcceptedBootId();
    const epochAfterHttp = harness.value().worldEpoch();
    expect(acceptedAfterHttp).toBe('boot-replacement');

    // Only now does the pre-boundary socket complete its handshake, with old world A's hello.
    // That hello is straggler evidence from a connection rooted in the dead world, not fresh proof
    // that A became current again.
    act(() => {
      second.onopen?.();
      second.emit({ type: 'server_hello', boot_id: 'boot-test-default' });
    });
    await flush(30);
    const acceptedAfterLateHello = api.getAcceptedBootId();
    const epochAfterLateHello = harness.value().worldEpoch();

    act(() => {
      second.emit({ type: 'agent_status_changed', agent_id: 'live_agent', status: 'CODING', active_children: 0 });
    });
    await flush(30);
    const status = harness.value().state.agents.find((agent) => agent.id === 'live_agent')?.status;
    console.log(`late-websocket-hello accepted=${acceptedAfterHttp}->${acceptedAfterLateHello} epoch=${epochAfterHttp}->${epochAfterLateHello} status=${status}`);
    harness.view.unmount();

    expect(acceptedAfterLateHello).toBe('boot-replacement');
    expect(status).not.toBe('CODING');
  }, 15000);

  it('replaces a still-open websocket after HTTP proves it belongs to a drained old world', async () => {
    setupLive('head-shared', 0);
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));
    const first = FakeSocket.latest();
    act(() => { first.open(); });
    await flush(30);
    const socketsBefore = FakeSocket.instances.length;

    // Zero-downtime replacement: HTTP reaches new world B while the old world A process is
    // still draining and therefore keeps its already-established websocket open.
    daemon.rotateBootId('boot-replacement');
    await act(async () => { await api.health(); });
    await flush(100);
    expect(api.getAcceptedBootId()).toBe('boot-replacement');

    act(() => {
      first.emit({ type: 'agent_status_changed', agent_id: 'live_agent', status: 'CODING', active_children: 0 });
    });
    await flush(60);
    const status = harness.value().state.agents.find((agent) => agent.id === 'live_agent')?.status;
    const socketsAfter = FakeSocket.instances.length;
    console.log(`draining-old-socket sockets=${socketsBefore}->${socketsAfter} status=${status} socketStatus=${harness.value().state.liveSocket}`);
    harness.view.unmount();

    // Dropping the foreign events is necessary but not sufficient: a socket that never closes
    // must be actively replaced, or every live update remains paused forever behind the drain.
    expect(socketsAfter).toBeGreaterThan(socketsBefore);
  }, 15000);

  it('does not consume foreign-world guide/panel responses after flap evidence is refused', async () => {
    setupLive('head-shared', 0);
    const inner = daemon.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
    let flip = false;
    let fixedBootId: string | null = null;
    vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
      const response = await inner(String(input), init ?? {});
      if (fixedBootId) {
        response.headers.set('x-opensui-boot-id', fixedBootId);
      } else {
        flip = !flip;
        response.headers.set('x-opensui-boot-id', flip ? 'boot-flap-a' : 'boot-flap-b');
      }
      return response;
    });

    const harness = renderWithWorkspace(<div />);
    await waitFor(() => expect(api.isBootWorldDegraded()).toBe(true), { timeout: 5000 });
    await harness.ready('live');
    await flush(80);
    expect(harness.value().state.prGuidesById[PR_ID]).toBeUndefined();

    const accepted = api.getAcceptedBootId();
    expect(accepted === 'boot-flap-a' || accepted === 'boot-flap-b').toBe(true);
    const foreignBoot = accepted === 'boot-flap-a' ? 'boot-flap-b' : 'boot-flap-a';
    fixedBootId = foreignBoot;
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-shared', latest_guide_seq: 9 })];
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'foreign world generation nine evidence', 9)));

    const epochBefore = harness.value().worldEpoch();
    await act(async () => { await harness.value().refreshPrAndGuide(PR_ID); });
    await flush(100);
    const observed = harness.value().state.prGuidesById[PR_ID];
    const acceptedAfter = api.getAcceptedBootId();
    const epochAfter = harness.value().worldEpoch();
    console.log(`degraded foreign-read accepted=${accepted}->${acceptedAfter} epoch=${epochBefore}->${epochAfter} cache=${observed?.head_sha}/${observed?.generation_seq} summary=${observed?.summary}`);

    // Now let the accepted world stabilize. Because its boot id never changes again, no later
    // boundary rescue occurs: the visible manual refresh fetches the legitimate generation 2,
    // but same-head monotonicity must not be asked to distinguish it from foreign generation 9.
    fixedBootId = accepted;
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-shared', latest_guide_seq: 2 })];
    daemon.on(`GET ${GUIDE_PATH}`, () => json(guideAtHead('head-shared', 'legitimate accepted-world generation two evidence', 2)));
    await act(async () => { await harness.value().refreshPrAndGuide(PR_ID); });
    await flush(100);
    const repaired = harness.value().state.prGuidesById[PR_ID];
    console.log(`degraded-manual-repair cache=${repaired?.head_sha}/${repaired?.generation_seq} summary=${repaired?.summary}`);
    harness.view.unmount();

    // Refusing the boundary evidence must not mean trusting the foreign response body. Either
    // the response belongs to the accepted world, or it must be dead to every caller.
    expect(acceptedAfter).toBe(accepted);
    expect(observed?.summary).not.toBe('foreign world generation nine evidence');
    expect(repaired?.generation_seq).toBe(2);
  }, 15000);

  it('keeps flap evidence refused until boundary evidence has actually been quiet for the full window', () => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date('2026-12-02T00:00:00Z'));

    api.reportDaemonBootId('boot-flap-a');
    api.reportDaemonBootId('boot-flap-b');
    api.reportDaemonBootId('boot-flap-a');
    api.reportDaemonBootId('boot-flap-b');
    api.reportDaemonBootId('boot-flap-a');
    expect(api.isBootWorldDegraded()).toBe(true);
    expect(api.getAcceptedBootId()).toBe('boot-flap-b');

    // 29 seconds later flapping is still actively observed. That observation must restart the
    // quiet window; two quiet seconds afterwards are not 30 quiet seconds.
    vi.advanceTimersByTime(29_000);
    api.reportDaemonBootId('boot-flap-a');
    expect(api.getAcceptedBootId()).toBe('boot-flap-b');
    vi.advanceTimersByTime(2_000);
    api.reportDaemonBootId('boot-flap-a');

    console.log(`flap-quiet-window accepted=${api.getAcceptedBootId()} degraded=${api.isBootWorldDegraded()}`);
    expect(api.getAcceptedBootId()).toBe('boot-flap-b');
    vi.useRealTimers();
  });
});

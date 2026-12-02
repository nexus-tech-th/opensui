import { act, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { FakeSocket, installFakeDaemon, json, pullRequest, renderWithWorkspace, type FakeDaemon } from '../test/fake-daemon';
import { api } from '../lib/api';

let daemon: FakeDaemon;

async function ticks(count: number) {
  for (let index = 0; index < count; index += 1) await Promise.resolve();
}

async function flush(count = 45) {
  await act(async () => { await ticks(count); });
}

function setupLive() {
  daemon.data.attention = [];
  daemon.data.forgePrs = [pullRequest({ head_sha: 'head-shared' })];
  daemon.on('GET /api/secrets/requests', () => json([]));
}

function liveSockets(): FakeSocket[] {
  return FakeSocket.instances.filter((socket) => !socket.closed && !socket.dropped);
}

beforeEach(() => {
  delete window.__OPENSUI_CONFIG__;
  daemon = installFakeDaemon();
});

afterEach(() => {
  vi.useRealTimers();
});

describe('websocket lifecycle: one live socket per accepted world', () => {
  it('a replacement hello that is itself the first proof leaves exactly one live socket — and it is that socket', async () => {
    setupLive();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));
    const first = FakeSocket.latest();
    act(() => { first.open(); });
    await flush(30);

    // The replacement daemon takes over with no HTTP proof at all: the fresh connection's own
    // hello is the very first evidence of the new world.
    daemon.rotateBootId('boot-replacement');
    vi.useFakeTimers();
    act(() => { first.drop(); });
    await act(async () => { await vi.advanceTimersByTimeAsync(1001); });
    await flush(20);
    vi.useRealTimers();
    const second = FakeSocket.latest();
    expect(second).not.toBe(first);
    const countBefore = FakeSocket.instances.length;

    act(() => { second.open(); });
    await flush(40);
    console.log(`replacement-hello-first-proof instances=${countBefore}->${FakeSocket.instances.length} secondClosed=${second.closed} live=${liveSockets().length}`);

    expect(api.getAcceptedBootId()).toBe('boot-replacement');
    expect(second.closed).toBe(false);
    expect(liveSockets()).toEqual([second]);
    expect(FakeSocket.instances.length).toBe(countBefore);
    harness.view.unmount();
  }, 15000);

  it('a restart with a pending retry timer followed by HTTP proof and flushed timers leaves exactly one live socket', async () => {
    setupLive();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));
    const first = FakeSocket.latest();
    act(() => { first.open(); });
    await flush(30);

    // The link drops and the backoff timer is pending — connect() must not run twice when the
    // HTTP proof lands in the middle of the wait.
    vi.useFakeTimers();
    act(() => { first.drop(); });
    await flush(10);
    daemon.rotateBootId('boot-replacement');
    await act(async () => { await api.health(); });
    await flush(20);
    await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
    await flush(30);
    vi.useRealTimers();
    const live = liveSockets();
    console.log(`restart-pending-retry instances=${FakeSocket.instances.length} live=${live.length}`);
    expect(live.length).toBe(1);

    act(() => { live[0].open(); });
    await flush(30);
    expect(liveSockets().length).toBe(1);
    expect(api.getAcceptedBootId()).toBe('boot-replacement');
    harness.view.unmount();
  }, 15000);

  it('five restarts in a row never leave more than one live socket', async () => {
    setupLive();
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));
    act(() => { FakeSocket.latest().open(); });
    await flush(30);

    vi.useFakeTimers();
    let maxLive = 0;
    for (let restart = 0; restart < 5; restart += 1) {
      const current = FakeSocket.latest();
      act(() => { current.drop(); });
      await act(async () => { await vi.advanceTimersByTimeAsync(5200); });
      await flush(15);
      maxLive = Math.max(maxLive, liveSockets().length);
      const next = FakeSocket.latest();
      expect(next.closed).toBe(false);
      act(() => { next.open(); });
      await flush(15);
      maxLive = Math.max(maxLive, liveSockets().length);
    }
    vi.useRealTimers();
    console.log(`five-restarts maxLive=${maxLive} instances=${FakeSocket.instances.length}`);
    expect(maxLive).toBeLessThanOrEqual(1);
    expect(liveSockets().length).toBe(1);
    harness.view.unmount();
  }, 20000);
});

describe('evidence conflict honesty and hung-hydration supersede', () => {
  it('surfaces the honest evidence-conflict copy rather than a head-moved misreport', async () => {
    setupLive();
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => json({
      error: 'forge_pr_review_evidence_conflict',
      reason: 'guide_id_mismatch',
      message: "This review's evidence changed or came from a different daemon. Refresh the PR and guide, then decide again.",
    }, 409));
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await flush(30);

    let outcome: boolean | undefined;
    await act(async () => {
      outcome = await harness.value().reviewPullRequest('pr_live_7', 'approve', undefined, { headSha: 'head-shared', generationSeq: 1, guideId: 'prg-foreign' });
    });
    await flush(30);
    expect(outcome).toBe(false);
    const messages = harness.value().state.notices.map((notice) => notice.message).join('\n');
    expect(messages).toContain('evidence changed or came from a different daemon');
    expect(messages).not.toContain('head moved');
    harness.view.unmount();
  }, 15000);

  it('a post-boundary central hydration starts and publishes while the pre-boundary one is still hung', async () => {
    // On the pre-fix commit this test fails: the boundary hydration coalesces into the trailing
    // slot behind a hydration that never completes, so the new world is never published.
    setupLive();
    const inner = daemon.fetch as unknown as (input: string, init?: RequestInit) => Promise<Response>;
    let holding = false;
    const seen: string[] = [];
    vi.stubGlobal('fetch', async (input: string, init?: RequestInit) => {
      const path = new URL(String(input), 'http://daemon.test').pathname;
      if (holding && path !== '/health') { seen.push(`HUNG:${path}`); return new Promise<Response>(() => {}); }
      seen.push(`PASS:${path}`);
      return inner(String(input), init ?? {});
    });
    const harness = renderWithWorkspace(<div />);
    await harness.ready('live');
    await waitFor(() => expect(FakeSocket.instances.length).toBeGreaterThan(0));
    act(() => { FakeSocket.latest().open(); });
    await flush(30);
    expect(api.getAcceptedBootId()).toBe('boot-test-default');

    // A reconnect-triggered central hydration starts in world A and hangs on the blackholed
    // connection. This is the pre-boundary hydration the replacement must supersede.
    holding = true;
    vi.useFakeTimers();
    act(() => { FakeSocket.latest().drop(); });
    await act(async () => { await vi.advanceTimersByTimeAsync(1001); });
    await flush(20);
    vi.useRealTimers();
    const reconnect = FakeSocket.latest();
    act(() => { reconnect.open(); });
    await flush(30);

    // HTTP proves the replacement world. The boundary hydration must NOT queue behind the hung
    // pre-boundary one: it starts immediately and publishes the new world's snapshot.
    daemon.rotateBootId('boot-replacement');
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-world-b' })];
    // The gate is released synchronously with the proof: the boundary and the post-boundary
    // hydration's requests are all microtasks of the health response, so they are created after
    // the flip and pass — while the pre-boundary hydration's requests were created as permanent
    // promises before it and stay hung forever, exactly like the blackholed connection.
    await act(async () => {
      const proof = api.health();
      holding = false;
      await proof;
    });
    await flush(10);
    expect(api.getAcceptedBootId()).toBe('boot-replacement');
    await flush(60);
    console.log(`hung-supersede pre-publish head=${harness.value().state.forgePrs[0]?.head_sha} seen=${seen.slice(-14).join('|')}`);
    await waitFor(() => expect(harness.value().state.forgePrs[0]?.head_sha).toBe('head-world-b'), { timeout: 5000 });
    harness.view.unmount();
  }, 15000);
});

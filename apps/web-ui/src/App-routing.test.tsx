import { act, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { HashRouteSync } from './App';
import { agent, installFakeDaemon, json, renderWithWorkspace, thread } from './test/fake-daemon';

function changeHash(hash: string) {
  window.location.hash = hash;
  window.dispatchEvent(new Event('hashchange'));
}

describe('URL hash deep linking', () => {
  beforeEach(() => {
    installFakeDaemon();
  });

  it('boots into a deep-linked view and follows hashchange back/forward navigation', async () => {
    window.location.hash = '#/needs-you';
    const harness = renderWithWorkspace(<HashRouteSync />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.activeView).toBe('attention'));

    await act(async () => changeHash('#/projects'));
    await waitFor(() => expect(harness.value().state.activeView).toBe('projects'));

    await act(async () => changeHash('#/quota'));
    await waitFor(() => expect(harness.value().state.activeView).toBe('quota'));

    await act(async () => changeHash('#/needs-you'));
    await waitFor(() => expect(harness.value().state.activeView).toBe('attention'));
  });

  it('writes a canonical refresh-safe hash for the selected chat', async () => {
    window.location.hash = '#/chat';
    const harness = renderWithWorkspace(<HashRouteSync />);
    await harness.ready('live');
    await waitFor(() => expect(window.location.hash).toBe('#/chat/live_agent/live_thread'), { timeout: 3_000 });
    expect(harness.value().state.selectedAgentId).toBe('live_agent');
    expect(harness.value().state.selectedThreadId).toBe('live_thread');
  });

  it('does not let a stale hash undo selection of a newly forked side thread', async () => {
    const daemon = installFakeDaemon();
    daemon.on('POST /api/threads/live_thread/fork', () =>
      json(thread({ id: 'live_fork', parent_thread_id: 'live_thread', relationship_to_parent: 'fork', title: 'Side thread' }), 201),
    );
    window.location.hash = '#/chat/live_agent/live_thread';
    const harness = renderWithWorkspace(<HashRouteSync />);
    await harness.ready('live');
    await waitFor(() => expect(window.location.hash).toBe('#/chat/live_agent/live_thread'));

    await act(async () => {
      await harness.value().createSideThread('Side thread');
    });
    await waitFor(() => expect(harness.value().state.selectedThreadId).toBe('live_fork'));
    await waitFor(() => expect(window.location.hash).toBe('#/chat/live_agent/live_fork'));
  });

  it('restores a mission deep link after hydration', async () => {
    window.location.hash = '#/missions/mis_live';
    const harness = renderWithWorkspace(<HashRouteSync />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.selectedMissionId).toBe('mis_live'));
    expect(harness.value().state.activeView).toBe('missions');
    await waitFor(() => expect(window.location.hash).toBe('#/missions/mis_live'));
  });

  it('preserves and restores a non-default cold-start agent/thread deep link', async () => {
    const daemon = installFakeDaemon();
    daemon.data.agents.push(agent({ id: 'second_agent', name: 'Second' }));
    daemon.data.threads.push(thread({ id: 'second_thread', agent_id: 'second_agent', title: 'Second chat' }));
    window.location.hash = '#/chat/second_agent/second_thread';
    const harness = renderWithWorkspace(<HashRouteSync />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.selectedAgentId).toBe('second_agent'));
    expect(harness.value().state.selectedThreadId).toBe('second_thread');
    expect(window.location.hash).toBe('#/chat/second_agent/second_thread');
  });

  it('restores agent/thread and studio deep links after hydration', async () => {
    window.location.hash = '#/chat/live_agent/live_thread';
    const harness = renderWithWorkspace(<HashRouteSync />);
    await harness.ready('live');
    await waitFor(() => expect(harness.value().state.selectedAgentId).toBe('live_agent'));
    expect(harness.value().state.selectedThreadId).toBe('live_thread');
    harness.view.unmount();

    window.location.hash = '#/studio/live_agent';
    const studio = renderWithWorkspace(<HashRouteSync />);
    await studio.ready('live');
    await waitFor(() => expect(studio.value().state.studioOpen).toBe(true));
    expect(studio.value().state.studioAgentId).toBe('live_agent');
  });
});

import { act, cleanup, render, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { defaultDroplet } from '../lib/demo-data';
import { loadWorkspaceSnapshotWithFallback } from './workspace-data';
import { useWorkspace, WorkspaceProvider } from './workspace';

class MockWebSocket {
  onmessage: ((event: MessageEvent) => void) | null = null;
  onclose: (() => void) | null = null;

  constructor(readonly url: string) {}

  close() {}
}

type WorkspaceValue = ReturnType<typeof useWorkspace>;

function renderWorkspace() {
  let current: WorkspaceValue | null = null;
  function Probe() {
    current = useWorkspace();
    return null;
  }
  render(
    <WorkspaceProvider>
      <Probe />
    </WorkspaceProvider>,
  );
  return {
    value(): WorkspaceValue {
      if (!current) throw new Error('workspace probe not mounted');
      return current;
    },
  };
}

beforeEach(() => {
  vi.stubGlobal('WebSocket', MockWebSocket);
  vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new TypeError('daemon offline')));
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe('workspace live-to-demo fallback and state transitions', () => {
  it('falls back to the rich demo workspace when the daemon is offline', async () => {
    const result = await loadWorkspaceSnapshotWithFallback();
    expect(result.mode).toBe('demo');
    expect(result.snapshot.agents.length).toBeGreaterThan(0);
    expect(result.snapshot.missions.length).toBeGreaterThan(0);
    expect(result.snapshot.connectDevices.length).toBeGreaterThan(0);
  });

  it('creates an agent and mission, pauses/resumes, resolves Needs You, pairs and revokes a device', async () => {
    const harness = renderWorkspace();
    await waitFor(() => expect(harness.value().state.connectionMode).toBe('demo'));
    expect(harness.value().state.agents.length).toBeGreaterThan(0);
    expect(harness.value().state.missions.length).toBeGreaterThan(0);

    const agentCount = harness.value().state.agents.length;
    await act(async () => {
      await harness.value().summonDroplet({
        name: 'Nami',
        roleTitle: 'Mobile QA Specialist',
        prompt: 'Verify mobile UI parity with evidence.',
        config: defaultDroplet,
        provider: 'claude-code',
        model: 'claude-sonnet-5-5',
        executionRole: 'SPECIALIST',
        workspacePath: '/workspace/demo/nami',
        accessPolicy: 'ASK_FIRST',
      });
    });
    expect(harness.value().state.agents.length).toBe(agentCount + 1);
    expect(harness.value().state.agents.some((agent) => agent.name === 'Nami')).toBe(true);
    expect(harness.value().state.threads.some((thread) => thread.agent_id === harness.value().state.selectedAgentId)).toBe(true);

    let missionId = '';
    await act(async () => {
      const mission = await harness.value().createMission({ title: 'Test parity slice', mode: 'CUSTOM', repo_path: '/repo', goal: 'prove it' });
      missionId = mission?.id ?? '';
    });
    expect(missionId).not.toBe('');
    expect(harness.value().state.missions.find((mission) => mission.id === missionId)?.status).toBe('ACTIVE');

    await act(async () => {
      await harness.value().pauseMission(missionId);
    });
    expect(harness.value().state.missions.find((mission) => mission.id === missionId)?.status).toBe('PAUSED');

    await act(async () => {
      await harness.value().resumeMission(missionId);
    });
    expect(harness.value().state.missions.find((mission) => mission.id === missionId)?.status).toBe('ACTIVE');

    const attention = harness.value().state.attention[0];
    await act(async () => {
      await harness.value().resolveAttention(attention, 'Approve & Open PR');
    });
    expect(harness.value().state.attention.some((item) => item.id === attention.id)).toBe(false);

    await act(async () => {
      await harness.value().pairDevice({ device_name: 'Test Phone' });
    });
    expect(harness.value().state.activePairing?.offer.short_code).toMatch(/^[0-9A-HJKMNP-TV-Z]{4}(-[0-9A-HJKMNP-TV-Z]{4}){2}$/);

    const device = harness.value().state.connectDevices.find((item) => !item.revoked);
    expect(device).toBeDefined();
    await act(async () => {
      await harness.value().revokeDevice(device?.device_id ?? '');
    });
    expect(harness.value().state.connectDevices.find((item) => item.device_id === device?.device_id)?.revoked).toBe(true);
  });
});

import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import type { HumanTakeoverDto, MissionDagDto, PlaybookRunResponseDto, PlaybookSummaryDto } from '../../types/protocol';
import { installFakeDaemon, json, renderWithWorkspace, thread, type FakeDaemon } from '../../test/fake-daemon';
import { MissionsView, PlaybooksView } from './MissionsView';
import { dependencyEntries, groupMissionItemsByLayer, missionDagLayerLabels, normalizeMissionDagShape } from './mission-dag-utils';

const NOW = '2026-11-28T10:00:00.000Z';

function liveDag(): MissionDagDto {
  return {
    mission: {
      id: 'mis_live',
      name: 'Keep platforms in step',
      status: 'ACTIVE',
      target_repos: ['/home/dev/code/service-api'],
    },
    items: [
      {
        id: 'item_scaffold',
        mission_id: 'mis_live',
        item_key: 'scaffold',
        title: 'Scaffold the base project',
        kind: 'MODULE',
        status: 'DONE',
        priority: 10,
        layer_rank: 0,
        depends_on: [],
        input: { parity_layer: 'LAYER_0_SCAFFOLD' },
        source_paths: ['ios/Package.swift'],
        target_paths: ['android/build.gradle.kts'],
        acceptance_criteria: [],
        assigned_thread_id: null,
        verification_status: 'PASSED',
        review_status: 'APPROVED',
        retry_count: 0,
        created_at: NOW,
        updated_at: NOW,
      },
      {
        id: 'item_network',
        mission_id: 'mis_live',
        item_key: 'network',
        title: 'Port the network core',
        kind: 'MODULE',
        status: 'IMPLEMENTING',
        priority: 10,
        layer_rank: 1,
        depends_on: ['scaffold'],
        input: { parity_layer: 'LAYER_1_CORE_NETWORK_AUTH' },
        source_paths: ['ios/APIClient.swift'],
        target_paths: ['android/core/network/ApiClient.kt'],
        acceptance_criteria: [],
        assigned_thread_id: 'worker_thread',
        verification_status: 'RUNNING',
        review_status: 'PENDING',
        retry_count: 0,
        created_at: NOW,
        updated_at: NOW,
      },
      {
        id: 'item_login',
        mission_id: 'mis_live',
        item_key: 'login',
        title: 'Port the login screen',
        kind: 'FEATURE',
        status: 'BLOCKED_NEEDS_HUMAN',
        priority: 9,
        layer_rank: 2,
        depends_on: ['network'],
        input: { parity_layer: 'LAYER_2_DOMAIN_MODELS' },
        source_paths: ['ios/LoginView.swift'],
        target_paths: ['android/feature/auth/LoginScreen.kt'],
        acceptance_criteria: [],
        assigned_thread_id: 'worker_thread',
        verification_status: 'FAILED',
        review_status: 'CHANGES_REQUESTED',
        retry_count: 2,
        last_error_fingerprint: 'fp_verify_login',
        created_at: NOW,
        updated_at: NOW,
      },
    ],
    dependencies: [
      { item_key: 'network', depends_on_item_key: 'scaffold', dependency_kind: 'BLOCKS' },
      { item_key: 'login', depends_on_item_key: 'network', dependency_kind: 'BLOCKS' },
    ],
    file_pairs: [
      {
        mission_item_id: 'item_network',
        item_key: 'network',
        source_path: 'ios/APIClient.swift',
        target_path: 'android/core/network/ApiClient.kt',
      },
      {
        mission_item_id: 'item_login',
        item_key: 'login',
        source_path: 'ios/LoginView.swift',
        target_path: 'android/feature/auth/LoginScreen.kt',
      },
    ],
    stuck_signals: [
      {
        id: 'sig_login',
        mission_item_id: 'item_login',
        thread_id: 'worker_thread',
        kind: 'REPEATED_FAILURE',
        severity: 'HIGH',
        evidence: { message: 'Verification failed twice for the login parity item.' },
        first_seen_at: NOW,
        last_seen_at: NOW,
      },
    ],
  };
}

function installMissionRoutes(daemon: FakeDaemon) {
  daemon.data.threads = [
    thread(),
    thread({ id: 'worker_thread', title: 'Mission worker: login', provider: 'codex', model: 'gpt-5-codex' }),
  ];
  daemon.on('GET /api/missions/mis_live/dag', () => json(liveDag()));
  daemon.on('GET /api/takeovers', () => json({ takeovers: [] }));
}

function playbook(overrides: Partial<PlaybookSummaryDto> = {}): PlaybookSummaryDto {
  return {
    id: 'pb_live',
    slug: 'pr-review-splash',
    title: 'PR Review Splash',
    description: 'Review a pull request with evidence.',
    node_count: 3,
    is_valid: true,
    updated_at: NOW,
    ...overrides,
  };
}

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

async function renderLive(ui: React.ReactNode) {
  const harness = renderWithWorkspace(ui);
  await harness.ready('live');
  return harness;
}

describe('live mission DAG inspector', () => {
  it('fetches and renders the real bottom-up Layer 0 → Layer N DAG with parity paths, dependencies, and stuck signals', async () => {
    installMissionRoutes(daemon);
    await renderLive(<MissionsView />);

    await waitFor(() => expect(daemon.callsTo('GET', '/api/missions/mis_live/dag').length).toBeGreaterThan(0));
    expect(await screen.findByText('Live mission inspector')).toBeTruthy();

    const body = document.body.textContent ?? '';
    expect(body.indexOf('Layer 0 · Scaffold')).toBeGreaterThanOrEqual(0);
    expect(body.indexOf('Layer 0 · Scaffold')).toBeLessThan(body.indexOf('Layer 1 · Core Network Auth'));
    expect(body.indexOf('Layer 1 · Core Network Auth')).toBeLessThan(body.indexOf('Layer 2 · Domain Models'));

    expect(screen.getByText('Port the network core')).toBeTruthy();
    expect(screen.getAllByText('android/core/network/ApiClient.kt').length).toBeGreaterThan(0);
    expect(screen.getAllByText('ios/APIClient.swift').length).toBeGreaterThan(0);
    expect(screen.getByText(/Depends on scaffold · Done/)).toBeTruthy();
    expect(screen.getByText(/Depends on network · Implementing/)).toBeTruthy();
    expect(screen.getAllByText(/codex \/ gpt-5-codex/).length).toBeGreaterThan(0);
    expect(screen.getByText('Stuck & blocker signals')).toBeTruthy();
    expect(screen.getByText('Verification failed twice for the login parity item.')).toBeTruthy();
    expect(screen.getAllByText('Retry 2').length).toBeGreaterThan(0);
    expect(screen.getAllByRole('button', { name: 'Open thread' }).length).toBeGreaterThan(0);
    expect(screen.getAllByRole('button', { name: /Take over/ }).length).toBeGreaterThan(0);
    expect(body).not.toContain('demo sample');
  });

  it('Tick mission calls POST /api/missions/{id}/tick', async () => {
    installMissionRoutes(daemon);
    daemon.on('POST /api/missions/mis_live/tick', () => json({ mission_id: 'mis_live', ready_count: 1, dispatched: [], dispatch_errors: [], stuck_signals_recorded: 0 }));
    await renderLive(<MissionsView />);

    fireEvent.click(await screen.findByRole('button', { name: 'Tick mission' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/missions/mis_live/tick')).toHaveLength(1));
  });

  it('Refresh DAG refetches GET /api/missions/{id}/dag', async () => {
    installMissionRoutes(daemon);
    await renderLive(<MissionsView />);
    await waitFor(() => expect(daemon.callsTo('GET', '/api/missions/mis_live/dag').length).toBeGreaterThan(0));
    const before = daemon.callsTo('GET', '/api/missions/mis_live/dag').length;

    fireEvent.click(await screen.findByRole('button', { name: 'Refresh DAG' }));
    await waitFor(() => expect(daemon.callsTo('GET', '/api/missions/mis_live/dag').length).toBeGreaterThan(before));
  });

  it('Take over starts a human takeover for the linked worker thread', async () => {
    installMissionRoutes(daemon);
    const takeover: HumanTakeoverDto = {
      id: 'takeover_new',
      thread_id: 'worker_thread',
      mission_item_id: 'item_login',
      status: 'HUMAN_CONTROL',
      before_checkpoint_ref: null,
      after_checkpoint_ref: null,
      takeover_delta: null,
      user_note: 'Mission item login needs human review.',
      started_at: NOW,
      completed_at: null,
    };
    daemon.on('POST /api/threads/worker_thread/takeovers', () => json({ takeover }));
    await renderLive(<MissionsView />);

    await waitFor(() => expect(document.querySelector<HTMLElement>('[data-mission-item="login"]')).toBeTruthy());
    const loginRow = document.querySelector<HTMLElement>('[data-mission-item="login"]');
    fireEvent.click(within(loginRow!).getByRole('button', { name: /Take over/ }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads/worker_thread/takeovers')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/threads/worker_thread/takeovers')[0].body).toEqual({
      user_note: 'Mission item login needs human review.',
      mission_item_id: 'item_login',
    });
  });

  it('normalizes graph-shaped nodes, links, and layer metadata without demo fallback', () => {
    const shaped = {
      mission: { id: 'mis_live', name: 'Graph shaped', status: 'ACTIVE' },
      nodes: [
        {
          id: 'node_base',
          mission_id: 'mis_live',
          item_key: 'base',
          title: 'Base layer item',
          status: 'DONE',
          layer_index: 0,
          depends_on: [],
          source_paths: [],
          target_paths: [],
        },
        {
          id: 'node_feature',
          mission_id: 'mis_live',
          item_key: 'feature',
          title: 'Feature layer item',
          status: 'READY',
          layer_index: 1,
          depends_on: [],
          source_paths: [],
          target_paths: [],
        },
      ],
      links: [{ source: 'base', target: 'feature', dependency_kind: 'BLOCKS' }],
      layers: [
        { layer_index: 0, title: 'Scaffold' },
        { layer_index: 1, title: 'Feature screens' },
      ],
      file_pairs: [],
      stuck_signals: [],
    } as unknown as MissionDagDto;

    const normalized = normalizeMissionDagShape(shaped);
    expect(normalized.items.map((item) => item.item_key)).toEqual(['base', 'feature']);
    const feature = normalized.items.find((item) => item.item_key === 'feature')!;
    expect(dependencyEntries(feature, normalized.items, normalized.dependencies)).toEqual([
      { key: 'base', title: 'Base layer item', status: 'DONE', unresolved: false },
    ]);
    const groups = groupMissionItemsByLayer(normalized.items, missionDagLayerLabels(normalized));
    expect(groups.map((group) => group.title)).toEqual(['Layer 0 · Scaffold', 'Layer 1 · Feature screens']);
  });
});

describe('human takeover banner', () => {
  it('renders active takeovers and Release Takeover calls POST /api/takeovers/{id}/release with the note', async () => {
    installMissionRoutes(daemon);
    const takeover: HumanTakeoverDto = {
      id: 'takeover_1',
      thread_id: 'worker_thread',
      mission_item_id: 'item_login',
      status: 'HUMAN_CONTROL',
      before_checkpoint_ref: 'refs/opensui/checkpoints/before',
      after_checkpoint_ref: null,
      takeover_delta: null,
      user_note: 'Inspecting the failed login verification by hand.',
      started_at: NOW,
      completed_at: null,
    };
    daemon.on('GET /api/takeovers', () => json({ takeovers: [takeover] }));
    daemon.on('POST /api/takeovers/takeover_1/release', () => json({ takeover: { ...takeover, status: 'RESUME_RECONCILIATION' } }));

    await renderLive(<MissionsView />);
    expect(await screen.findByText('Human takeover active')).toBeTruthy();
    expect(screen.getByText('Mission worker: login is paused for human control')).toBeTruthy();
    expect(screen.getByText(/Inspecting the failed login verification by hand\./)).toBeTruthy();

    fireEvent.change(screen.getByLabelText('Release note (optional)'), { target: { value: 'Human fixed the blocker' } });
    fireEvent.click(screen.getByRole('button', { name: 'Release and resume' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/takeovers/takeover_1/release')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/takeovers/takeover_1/release')[0].body).toEqual({ user_note: 'Human fixed the blocker' });
  });
});



describe('demo mission detail', () => {
  it('shows an offline detail summary instead of hiding mission context', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<MissionsView />);
    await harness.ready('demo');

    fireEvent.click((await screen.findAllByRole('button', { name: 'View details' }))[0]);
    expect(await screen.findByText('Mission detail')).toBeTruthy();
    expect(screen.getByText(/Offline demo summary/)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Hide details' })).toBeTruthy();
  });
});

describe('calm authoring disclosure', () => {
  it('collapses mission authoring behind New mission and opens it from the empty-state CTA', async () => {
    daemon.data.missions = [];
    await renderLive(<MissionsView />);
    expect(screen.getByRole('button', { name: 'New mission' }).getAttribute('aria-expanded')).toBe('false');
    expect(screen.getByText('Start a new mission').closest('#mission-composer-panel')?.className).toContain('hidden');

    fireEvent.click(screen.getByRole('button', { name: 'Create your first mission' }));
    expect(await screen.findByRole('button', { name: 'Hide mission form' })).toBeTruthy();
    expect(screen.getByLabelText('Mission title')).toBeTruthy();
  });

  it('collapses the playbook markdown editor behind New playbook and opens it from the template CTA', async () => {
    daemon.on('GET /api/playbooks', () => json([]));
    await renderLive(<PlaybooksView />);
    expect(screen.getByRole('button', { name: 'New playbook' }).getAttribute('aria-expanded')).toBe('false');
    expect(screen.getByText('Create playbook').closest('#playbook-composer-panel')?.className).toContain('hidden');

    fireEvent.click(screen.getByRole('button', { name: 'Start from the template' }));
    expect(await screen.findByRole('button', { name: 'Hide playbook form' })).toBeTruthy();
    expect(screen.getByLabelText('PLAYBOOK.md')).toBeTruthy();
  });

  it('canonicalizes a typed slug before saving both the request and generated PIR', async () => {
    daemon.on('GET /api/playbooks', () => json([]));
    daemon.on('POST /api/playbooks', () => json(playbook({ id: 'pb_new', slug: 'custom-slug', title: 'Custom playbook' })));
    await renderLive(<PlaybooksView />);

    fireEvent.click(screen.getByRole('button', { name: 'New playbook' }));
    fireEvent.change(screen.getByLabelText('Slug'), { target: { value: ' Custom Slug!! ' } });
    fireEvent.change(screen.getByLabelText('Title'), { target: { value: 'Custom playbook' } });
    expect(screen.getByText('custom-slug')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Save playbook' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/playbooks')).toHaveLength(1));
    const body = daemon.callsTo('POST', '/api/playbooks')[0].body as { slug: string; markdown: string };
    expect(body.slug).toBe('custom-slug');
    expect(body.markdown).toContain('"id": "custom-slug"');
  });

  it('surfaces the missing verification command when the starter playbook is saved unchanged', async () => {
    daemon.on('GET /api/playbooks', () => json([]));
    daemon.on('POST /api/playbooks', () => json(playbook({
      is_valid: false,
      validation_error: "playbook error: closed-loop verify node 'verify': verification not configured",
    })));
    const harness = await renderLive(<PlaybooksView />);
    fireEvent.click(screen.getByRole('button', { name: 'Start from the template' }));
    fireEvent.click(await screen.findByRole('button', { name: 'Save playbook' }));

    await waitFor(() => expect(harness.value().state.notices.some((notice) => notice.message.includes('Add at least one verification command.'))).toBe(true));
    expect(harness.value().state.notices.some((notice) => /no valid PIR block was found/i.test(notice.message))).toBe(false);
  });
});

describe('interactive playbook runner', () => {
  it('Run playbook invokes POST /api/playbooks/{id}/run and renders the real run outcome', async () => {
    daemon.on('GET /api/playbooks', () => json([playbook()]));
    const result: PlaybookRunResponseDto = {
      run_id: 'run_42',
      status: 'COMPLETED',
      executed_nodes: ['watch', 'delta', 'verify'],
      waiting_human_nodes: ['human approval'],
      outputs: { mission_id: 'mis_created', report: '3 nodes passed' },
      checkpoint: { checkpoint_id: 'chk_run_42' },
    };
    daemon.on('POST /api/playbooks/pb_live/run', () => json(result));

    await renderLive(<PlaybooksView />);
    fireEvent.click(await screen.findByRole('button', { name: 'Configure run' }));
    fireEvent.change(screen.getByLabelText(/Repo path/), { target: { value: '/home/dev/code/service-api' } });
    fireEvent.change(screen.getByLabelText(/JSON inputs/), { target: { value: '{"pr_number":42}' } });
    fireEvent.click(screen.getByRole('button', { name: 'Run playbook' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/playbooks/pb_live/run')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/playbooks/pb_live/run')[0].body).toEqual({
      repo_path: '/home/dev/code/service-api',
      inputs: { pr_number: 42 },
    });
    expect(await screen.findByText('Run completed')).toBeTruthy();
    expect(screen.getByText('Run run_42')).toBeTruthy();
    expect(screen.getByText('watch')).toBeTruthy();
    expect(screen.getByText('human approval')).toBeTruthy();
    expect(screen.getAllByText(/mis_created/).length).toBeGreaterThan(0);
  });

  it('renders the daemon error message when a playbook run fails', async () => {
    daemon.on('GET /api/playbooks', () => json([playbook()]));
    daemon.on('POST /api/playbooks/pb_live/run', () => json({
      run_id: 'run_failed',
      status: 'FAILED',
      executed_nodes: ['watch'],
      waiting_human_nodes: [],
      outputs: {},
      error: 'Delta mapper rejected an empty repository diff.',
    }));

    await renderLive(<PlaybooksView />);
    fireEvent.click(await screen.findByRole('button', { name: 'Run playbook' }));

    expect(await screen.findByText('Delta mapper rejected an empty repository diff.')).toBeTruthy();
    expect(screen.getByText('Run failed')).toBeTruthy();
  });


  it('warns about a relative repo path but leaves acceptance to the daemon', async () => {
    daemon.on('GET /api/playbooks', () => json([playbook()]));
    await renderLive(<PlaybooksView />);

    fireEvent.click(await screen.findByRole('button', { name: 'Configure run' }));
    fireEvent.change(screen.getByLabelText(/Repo path/), { target: { value: 'relative/repo' } });
    expect(screen.getByText(/A relative path resolves against the daemon's working directory/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Run playbook' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/playbooks/pb_live/run')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/playbooks/pb_live/run')[0].body).toMatchObject({ repo_path: 'relative/repo' });
  });

  it('refuses raw secrets in run inputs under suffixed or camel-case keys', async () => {
    daemon.on('GET /api/playbooks', () => json([playbook()]));
    await renderLive(<PlaybooksView />);

    fireEvent.click(await screen.findByRole('button', { name: 'Configure run' }));
    for (const inputs of ['{"aws_secret_access_key":"abc123"}', '{"githubToken":"x"}', '{"nested":{"X-Api-Key":"k"}}']) {
      fireEvent.change(screen.getByLabelText(/JSON inputs/), { target: { value: inputs } });
      fireEvent.click(screen.getByRole('button', { name: 'Run playbook' }));
      expect(await screen.findByRole('alert')).toBeTruthy();
    }
    expect(daemon.callsTo('POST', '/api/playbooks/pb_live/run')).toHaveLength(0);
  });

  it('lets ordinary inputs that merely contain credential words through', async () => {
    daemon.on('GET /api/playbooks', () => json([playbook()]));
    await renderLive(<PlaybooksView />);

    fireEvent.click(await screen.findByRole('button', { name: 'Configure run' }));
    fireEvent.change(screen.getByLabelText(/JSON inputs/), {
      // Credential words inside key names are ordinary. Bearer/Basic prose is not: intake is strict by
      // policy (docs/testing/playbook-secret-guard-vectors.json), so it is covered by the rejection test.
      target: { value: '{"token_budget":4096,"max_tokens":2048,"secretary_name":"Mizu","password_hint":"ask Kori","note":"rotate the deploy key weekly"}' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Run playbook' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/playbooks/pb_live/run')).toHaveLength(1));
  });

  it('keeps invalid playbooks disabled with an honest PIR graph hint', async () => {
    daemon.on('GET /api/playbooks', () => json([playbook({
      id: 'pb_invalid',
      is_valid: false,
      validation_error: "playbook error: closed-loop verify node 'verify': verification not configured",
    })]));
    await renderLive(<PlaybooksView />);

    const button = await screen.findByRole('button', { name: 'Run playbook' });
    expect(button).toHaveProperty('disabled', true);
    expect(screen.getByText('Add at least one verification command.')).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/playbooks/pb_invalid/run')).toHaveLength(0);
  });

  it('blocks raw secret fields in playbook JSON inputs while allowing vault references and clears stale output on error', async () => {
    daemon.on('GET /api/playbooks', () => json([playbook()]));
    daemon.on('POST /api/playbooks/pb_live/run', () => json({
      run_id: 'run_first',
      status: 'COMPLETED',
      executed_nodes: ['watch'],
      waiting_human_nodes: [],
      outputs: { ok: true },
    }));

    await renderLive(<PlaybooksView />);
    fireEvent.click(await screen.findByRole('button', { name: 'Configure run' }));
    const inputs = screen.getByLabelText(/JSON inputs/);
    fireEvent.change(inputs, { target: { value: '{"deploy_token":"opensui-secret://sec_123","token_budget":5000,"max_tokens":8000,"secretary_name":"Ada","password_hint":"trail","note":"deployment notes"}' } });
    fireEvent.click(screen.getByRole('button', { name: 'Run playbook' }));
    expect(await screen.findByText('Run run_first')).toBeTruthy();

    // Now supply a raw secret -> blocked client-side AND stale prior run report is cleared.
    fireEvent.change(inputs, { target: { value: '{"deploy_token":"raw-secret-token-value"}' } });
    fireEvent.click(screen.getByRole('button', { name: 'Run playbook' }));
    expect(await screen.findByRole('alert')).toBeTruthy();
    expect(screen.queryByText('Run run_first')).toBeNull();
    expect(daemon.callsTo('POST', '/api/playbooks/pb_live/run')).toHaveLength(1);

    // Strict intake has no prose exceptions for authorization-shaped values.
    fireEvent.change(inputs, { target: { value: '{"note":"Bearer authentication"}' } });
    fireEvent.click(screen.getByRole('button', { name: 'Run playbook' }));
    const authAlert = await screen.findByRole('alert');
    expect(authAlert.textContent).toContain('Authorization credential');
    expect(authAlert.textContent).not.toContain('Bearer authentication');
    expect(daemon.callsTo('POST', '/api/playbooks/pb_live/run')).toHaveLength(1);

    // A secret-shaped key is reported without echoing that key back into the DOM.
    fireEvent.change(inputs, { target: { value: '{"sk-1234567890abcdef":"ordinary"}' } });
    fireEvent.click(screen.getByRole('button', { name: 'Run playbook' }));
    const keyAlert = await screen.findByRole('alert');
    expect(keyAlert.textContent).toContain('a secret-shaped key');
    expect(keyAlert.textContent).not.toContain('sk-1234567890abcdef');
    expect(daemon.callsTo('POST', '/api/playbooks/pb_live/run')).toHaveLength(1);
  });
});

describe('verification playbook repository path requirement', () => {
  it('requires an explicit repository path before running a verification playbook', async () => {
    daemon.on('GET /api/playbooks', () => json([playbook({ has_verification: true })]));
    await renderLive(<PlaybooksView />);

    fireEvent.click(await screen.findByRole('button', { name: 'Configure run' }));
    const input = screen.getByLabelText(/Repo path/);
    expect(input.getAttribute('required')).not.toBeNull();
    expect(screen.getByText(/Required because this playbook runs verification commands/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Run playbook' }));

    expect((await screen.findByRole('alert')).textContent).toContain('Repository path is required');
    expect(daemon.callsTo('POST', '/api/playbooks/pb_live/run')).toHaveLength(0);
  });
});

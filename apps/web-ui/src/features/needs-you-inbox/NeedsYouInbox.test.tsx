import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { PrGuide } from '../../components/review/PrGuide';
import { createDemoPendingChannelActions, createDemoProjects } from '../../lib/demo-data';
import type { ForgePrGuideDto, SecretRequestDto } from '../../types/protocol';
import { attention, installFakeDaemon, json, pullRequest, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { NeedsYouInbox } from './NeedsYouInbox';

let daemon: FakeDaemon;

const NOW = '2026-11-28T10:00:00.000Z';

function secretRequest(overrides: Partial<SecretRequestDto> = {}): SecretRequestDto {
  return {
    id: 'secret_req_1',
    thread_id: 'live_thread',
    agent_id: 'live_agent',
    label: 'Deploy token',
    reason: 'Needed only for the production deploy step.',
    status: 'PENDING',
    secret_ref: null,
    attention_item_id: null,
    created_at: NOW,
    resolved_at: null,
    expires_at: null,
    ...overrides,
  };
}

async function renderInbox() {
  const harness = renderWithWorkspace(<NeedsYouInbox />);
  await harness.ready('live');
  return harness;
}

beforeEach(() => {
  daemon = installFakeDaemon();
});

describe('interactive private secret request cards', () => {
  it('renders a pending request with trust copy, expiry context, and one-thumb actions', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [];
    const request = secretRequest({ expires_at: '2099-01-01T00:30:00.000Z' });
    daemon.on('GET /api/secrets/requests', () => json([request]));

    await renderInbox();

    expect(await screen.findByText('Deploy token')).toBeTruthy();
    expect(screen.getByText(/Delivered straight to the encrypted daemon vault/)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Deliver to Vault' }).classList.contains('min-h-11')).toBe(true);
    expect(screen.getByRole('button', { name: 'Decline / Cancel' }).classList.contains('min-h-11')).toBe(true);
    expect(screen.getByRole('button', { name: 'Show secret' }).classList.contains('size-11')).toBe(true);
    const input = screen.getByLabelText(/Secret value for Deploy token/);
    expect(input.getAttribute('type')).toBe('password');
    fireEvent.click(screen.getByRole('button', { name: 'Show secret' }));
    expect(input.getAttribute('type')).toBe('text');
    fireEvent.click(screen.getByRole('button', { name: 'Hide secret' }));
    expect(input.getAttribute('type')).toBe('password');
  });

  it('fulfills through the secret-request endpoint, clears immediately, and only shows the opaque receipt', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [];
    const pending = secretRequest();
    let requests = [pending];
    daemon.on('GET /api/secrets/requests', () => json(requests));
    daemon.on('POST /api/secrets/requests/secret_req_1/fulfill', () => {
      requests = [secretRequest({ status: 'FULFILLED', secret_ref: JSON.stringify({ id: 'sec_vault_receipt' }), resolved_at: NOW })];
      return json(requests[0]);
    });

    await renderInbox();
    const input = await screen.findByLabelText(/Secret value for Deploy token/);
    fireEvent.change(input, { target: { value: 'correct horse battery staple' } });
    fireEvent.click(screen.getByRole('button', { name: 'Deliver to Vault' }));

    expect((input as HTMLInputElement).value).toBe('');
    await screen.findByText(/sec_vault_receipt/);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/secrets/requests/secret_req_1/fulfill')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/secrets/requests/secret_req_1/fulfill')[0].body).toEqual({ value: 'correct horse battery staple' });
    expect(document.body.textContent).not.toContain('correct horse battery staple');
    expect(screen.getByText(/Plaintext is not shown or stored here/)).toBeTruthy();
  });

  it('warns for fewer than 6 non-whitespace bytes before sending anything', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [];
    daemon.on('GET /api/secrets/requests', () => json([secretRequest()]));

    await renderInbox();
    const input = await screen.findByLabelText(/Secret value for Deploy token/);
    fireEvent.change(input, { target: { value: '  abc  ' } });
    fireEvent.click(screen.getByRole('button', { name: 'Deliver to Vault' }));

    expect((input as HTMLInputElement).value).toBe('');
    expect(await screen.findByText(/at least 6 non-whitespace bytes/)).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/secrets/requests/secret_req_1/fulfill')).toHaveLength(0);
  });

  it('uses an opaque error message on fulfillment failure so even a long echoed PEM secret leaks zero bytes', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [];
    const pemBody = 'MIIEpAIBAAKCAQEA'.repeat(60);
    const secret = `-----BEGIN PRIVATE KEY-----\n${pemBody}\n-----END PRIVATE KEY-----`;
    daemon.on('GET /api/secrets/requests', () => json([secretRequest()]));
    daemon.on('POST /api/secrets/requests/secret_req_1/fulfill', () => json({ error: `daemon rejected ${secret}` }, 400));

    await renderInbox();
    const input = await screen.findByLabelText(/Secret value for Deploy token/);
    fireEvent.change(input, { target: { value: secret } });
    fireEvent.click(screen.getByRole('button', { name: 'Deliver to Vault' }));

    expect((await screen.findAllByText(/rejected the secret/i)).length).toBeGreaterThan(0);
    expect(document.body.textContent).not.toContain('BEGIN PRIVATE KEY');
    expect(document.body.textContent).not.toContain('MIIEpAIBAAKCAQEA');
  });

  it('cancels through the cancel endpoint without exposing a value', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [];
    let requests = [secretRequest()];
    daemon.on('GET /api/secrets/requests', () => json(requests));
    daemon.on('POST /api/secrets/requests/secret_req_1/cancel', () => {
      requests = [];
      return json(secretRequest({ status: 'CANCELLED', resolved_at: NOW }));
    });

    await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: 'Decline / Cancel' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/secrets/requests/secret_req_1/cancel')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/secrets/requests/secret_req_1/cancel')[0].body).toEqual({});
    await waitFor(() => expect(screen.queryByText('Deploy token')).toBeNull());
  });

  it('deduplicates same-thread linked secret attention without dropping distinct requests or unrelated approvals', async () => {
    daemon.data.forgePrs = [];
    daemon.data.attention = [
      attention({ id: 'att_secret', kind: 'SECRET_REQUEST', thread_id: 'live_thread', title: 'Legacy duplicate deploy secret' }),
      attention({ id: 'att_cmd_collision', kind: 'COMMAND_APPROVAL', thread_id: 'live_thread', title: 'Dangerous shell command' }),
    ];
    daemon.on('GET /api/secrets/requests', () => json([
      secretRequest({ id: 'secret_req_1', label: 'Deploy token', attention_item_id: 'att_secret' }),
      secretRequest({ id: 'secret_req_2', label: 'Secondary token', attention_item_id: 'att_secret' }),
      secretRequest({ id: 'secret_req_3', label: 'Collision token', attention_item_id: 'att_cmd_collision' }),
    ]));

    await renderInbox();

    expect(await screen.findByText('Deploy token')).toBeTruthy();
    expect(screen.getByText('Secondary token')).toBeTruthy();
    expect(screen.getByText('Collision token')).toBeTruthy();
    expect(screen.getByText('Dangerous shell command')).toBeTruthy();
    expect(screen.queryByText('Legacy duplicate deploy secret')).toBeNull();
    expect(screen.getAllByLabelText(/Secret value for/)).toHaveLength(3);
  });
});

describe('honest 60-second PR guide', () => {
  const readyGuide = {
    pr_id: 'pr_live_7',
    summary: 'A focused parser change.',
    risk_level: 'high',
    estimated_review_seconds: 60,
    walkthrough_steps: [
      { order: 1, title: 'Inspect parser fallback', file_path: 'src/parser.ts', explanation: 'The fallback now preserves ordering.', risk_note: null },
    ],
    status: 'ready',
    coverage_complete: true,
    evidence_state: 'diff_grounded',
    head_sha: 'abcdef1234567890',
    diff_hunks: [
      {
        path: 'src/parser.ts',
        header: '@@ -10,3 +10,4 @@',
        lines: [' const items = readItems();', '-return items;', '+return stableSort(items);', '+'],
      },
    ],
  } as ForgePrGuideDto & Record<string, unknown>;

  it('renders ready evidence and syntax-tinted diff lines directly from the real Rust unified_diff wire payload', () => {
    const wireGuide = {
      pr_id: 'pr_live_wire',
      head_sha: 'abcdef1234567890',
      guide_version: 1,
      summary: 'Real wire parser change.',
      risk_level: 'medium',
      estimated_review_seconds: 30,
      status: 'ready',
      coverage_complete: true,
      evidence_state: 'diff_grounded',
      coverage: { changed_files: 1, covered_files: 1, generated_excluded: 0, generated_excluded_files: [] },
      stops: [{
        id: 'stop-1',
        title: 'Inspect parser fallback',
        summary: 'The fallback now preserves ordering.',
        excerpts: [{ path: 'src/parser.ts', side: 'new', start: 10, end: 13, caption: 'ordering fallback' }],
        files: [{ path: 'src/parser.ts', note: 'modified' }],
        notes: [],
        questions: [],
      }],
      walkthrough_steps: [
        { order: 1, title: 'Inspect parser fallback', file_path: 'src/parser.ts', explanation: 'The fallback now preserves ordering.', risk_note: null },
      ],
      unified_diff: [
        'diff --git a/src/parser.ts b/src/parser.ts',
        '--- a/src/parser.ts',
        '+++ b/src/parser.ts',
        '@@ -10,3 +10,4 @@',
        ' const items = readItems();',
        '-return items;',
        '+return stableSort(items);',
      ].join('\n'),
    } as ForgePrGuideDto & Record<string, unknown>;

    const { container } = render(<PrGuide guide={wireGuide} />);

    expect(screen.getByText('ready · real git diff + citations')).toBeTruthy();
    expect(screen.getByText('@@ -10,3 +10,4 @@')).toBeTruthy();
    expect(container.querySelector('[data-diff-line="add"]')?.textContent).toContain('+return stableSort(items);');
    expect(container.querySelector('[data-diff-line="remove"]')?.textContent).toContain('-return items;');
    expect(screen.getByTestId('diff-hunk-scroll').classList.contains('overflow-x-auto')).toBe(true);
  });

  it('renders ready evidence and syntax-tinted diff lines in a horizontally contained viewer', () => {
    const { container } = render(<PrGuide guide={readyGuide} />);

    expect(screen.getByText('ready · real git diff + citations')).toBeTruthy();
    expect(screen.getByText('@@ -10,3 +10,4 @@')).toBeTruthy();
    expect(container.querySelector('[data-diff-line="add"]')?.textContent).toContain('+return stableSort(items);');
    expect(container.querySelector('[data-diff-line="remove"]')?.textContent).toContain('-return items;');
    expect(screen.getByTestId('diff-hunk-scroll').classList.contains('overflow-x-auto')).toBe(true);
  });

  it('renders rich verification proof, citations, and file rationale when present', () => {
    const richGuide = {
      ...readyGuide,
      decision_summary: { one_liner: 'Rich guide summary', merge_recommendation: 'review_carefully', confidence: 'medium', estimated_review_seconds: 55 },
      verification_proof: {
        commands: [{ cmd: 'cargo test -p parser', status: 'passed', evidence: '18 passed' }],
        ci_summary: { required_passing: 2, required_pending: 0, required_failed: 0 },
        coverage_notes: 'Branch coverage unchanged.',
        visual_evidence: [],
      },
      stops: [{
        id: 'stop-1',
        title: 'Check parser ordering',
        summary: 'Ordering is now stable.',
        attention: { kind: 'focus', note: 'high risk ordering invariant' },
        excerpts: [{ path: 'src/parser.ts', side: 'new', start: 10, end: 13, caption: 'ordering fallback' }],
        files: [{ path: 'src/parser.ts', note: 'high risk parser core; status modified; +2/-1' }],
        notes: [{ path: 'src/parser.ts', line: 12, title: 'Ordering evidence', body: '`stableSort` preserves duplicate keys.' }],
        questions: [],
      }],
    };
    render(<PrGuide guide={richGuide} />);

    expect(screen.getByText('Rich guide summary')).toBeTruthy();
    expect(screen.getByText('cargo test -p parser')).toBeTruthy();
    expect(screen.getByText('18 passed')).toBeTruthy();
    expect(screen.getByText('Branch coverage unchanged.')).toBeTruthy();
    expect(screen.getByText('ordering fallback')).toBeTruthy();
    expect(screen.getByText('Ordering evidence', { exact: false })).toBeTruthy();
  });

  it('accepts forward-compatible object-keyed hunk line arrays', () => {
    const keyedGuide = {
      ...readyGuide,
      walkthrough_steps: [],
      diff_hunks: {
        'src/keyed.ts': ['@@ -1,2 +1,2 @@', ' const enabled = true;', '-return legacy();', '+return modern();'],
      },
    };
    const { container } = render(<PrGuide guide={keyedGuide} />);

    expect(screen.getByText('src/keyed.ts')).toBeTruthy();
    expect(screen.getByText('@@ -1,2 +1,2 @@')).toBeTruthy();
    expect(container.querySelector('[data-diff-line="add"]')?.textContent).toContain('+return modern();');
    expect(container.querySelector('[data-diff-line="remove"]')?.textContent).toContain('-return legacy();');
  });

  it('never upgrades a degraded guide or hunkless/citationless ready guide into fake readiness', () => {
    const degradedGuide = { ...readyGuide, status: 'degraded', coverage_complete: false, evidence_state: 'insufficient_diff_evidence', diff_hunks: [] };
    const { rerender } = render(<PrGuide guide={degradedGuide} />);

    expect(screen.getByText('degraded — real diff unavailable; inspect source before approving')).toBeTruthy();
    expect(screen.queryByText('ready · real git diff + citations')).toBeNull();

    // A daemon claiming status=ready with neither diff hunks nor line citations must degrade honestly.
    const emptyReady = { ...readyGuide, diff_hunks: [], stops: [] };
    rerender(<PrGuide guide={emptyReady} />);
    expect(screen.getByText('degraded — real diff unavailable; inspect source before approving')).toBeTruthy();

    // A daemon with citations only (no inline diff hunks) must label itself honestly without claiming inline hunks.
    const citationsOnly = {
      ...readyGuide,
      diff_hunks: [],
      stops: [{
        id: 'stop-1',
        title: 'Cited step',
        summary: 'Cited line range only.',
        excerpts: [{ path: 'src/parser.ts', side: 'new', start: 10, end: 13, caption: 'ordering fallback' }],
      }],
    };
    rerender(<PrGuide guide={citationsOnly} />);
    expect(screen.getByText('ready · diff citations (no inline hunks)')).toBeTruthy();
    expect(screen.queryByText('ready · real git diff + citations')).toBeNull();
  });

  it('persists a regenerated guide into the workspace cache across card remounts', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest({ id: 'pr_live_7' })];
    daemon.on('GET /api/secrets/requests', () => json([]));
    const staleGuide = { ...readyGuide, status: 'degraded', coverage_complete: false, evidence_state: 'insufficient_diff_evidence', diff_hunks: [], summary: 'Initial stale summary' };
    const freshGuide = { ...readyGuide, summary: 'Persisted regenerated summary' };
    let guideFetches = 0;
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => {
      guideFetches += 1;
      return json(guideFetches === 1 ? staleGuide : freshGuide);
    });
    daemon.on('POST /api/forge/prs/pr_live_7/guide/regenerate', () => json({
      guide_id: 'guide_after',
      risk_level: 'high',
      coverage_complete: true,
      has_diff_evidence: true,
    }));

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /ดู 60s Review Guide/ }));
    expect(await screen.findByText('Initial stale summary')).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: /Regenerate Guide/ }));
    expect(await screen.findByText('Persisted regenerated summary')).toBeTruthy();

    // Collapsing and re-opening (remounting PrGuide) must read the persisted regenerated guide from workspace state.
    fireEvent.click(screen.getByRole('button', { name: /ดู 60s Review Guide/ }));
    fireEvent.click(screen.getByRole('button', { name: /ดู 60s Review Guide/ }));
    expect(await screen.findByText('Persisted regenerated summary')).toBeTruthy();
    expect(harness.value().state.prGuidesById.pr_live_7?.summary).toBe('Persisted regenerated summary');
  });

  it('uses a full regenerated guide embedded in the regenerate response without another fetch', async () => {
    const degradedGuide = { ...readyGuide, status: 'degraded', coverage_complete: false, evidence_state: 'insufficient_diff_evidence', summary: 'Old degraded summary' };
    const regeneratedGuide = { ...readyGuide, summary: 'Embedded regenerated summary' };
    daemon.on('POST /api/forge/prs/pr_live_7/guide/regenerate', () => json({
      guide_id: 'guide_after',
      risk_level: 'high',
      coverage_complete: true,
      has_diff_evidence: true,
      regenerated_at: NOW,
      guide: regeneratedGuide,
    }));

    render(<PrGuide guide={degradedGuide} />);
    fireEvent.click(screen.getByRole('button', { name: /Regenerate Guide/ }));

    expect(await screen.findByText('Embedded regenerated summary')).toBeTruthy();
    expect(daemon.callsTo('GET', '/api/forge/prs/pr_live_7/guide')).toHaveLength(0);
  });

  it('regenerates through the forge endpoint and reloads the displayed guide', async () => {
    const degradedGuide = { ...readyGuide, status: 'degraded', coverage_complete: false, evidence_state: 'insufficient_diff_evidence', summary: 'Old degraded summary' };
    const regeneratedGuide = { ...readyGuide, summary: 'Regenerated guide summary' };
    daemon.on('POST /api/forge/prs/pr_live_7/guide/regenerate', () => json({
      guide_id: 'guide_after',
      risk_level: 'high',
      coverage_complete: true,
      has_diff_evidence: true,
      regenerated_at: NOW,
    }));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(regeneratedGuide));

    render(<PrGuide guide={degradedGuide} />);
    fireEvent.click(screen.getByRole('button', { name: /Regenerate Guide/ }));

    expect(await screen.findByText('Regenerated guide summary')).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/guide/regenerate')).toHaveLength(1);
    expect(daemon.callsTo('GET', '/api/forge/prs/pr_live_7/guide')).toHaveLength(1);
    expect(screen.getByText(/regenerated with real diff evidence/i)).toBeTruthy();
  });
});

describe('pull request decision hierarchy', () => {
  it('stacks approve and request-change actions on mobile with a clear gap', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));

    await renderInbox();
    const approve = await screen.findByRole('button', { name: 'Approve PR #7' });
    const pair = approve.parentElement!;
    expect(pair.className).toContain('flex-col');
    expect(pair.className).toContain('sm:flex-row');
    expect(pair.className).toContain('gap-2.5');
    expect(screen.getByRole('button', { name: 'Request changes' })).toBeTruthy();
  });
});

describe('one-thumb inbox filtering', () => {
  it('filters secrets, PR approvals, tracked PRs, and other approvals accurately', async () => {
    daemon.data.attention = [
      attention({ id: 'att_secret', kind: 'SECRET_REQUEST', title: 'Vault secret needed' }),
      attention({ id: 'att_diff', kind: 'DIFF_APPROVAL', title: 'Review the parser diff' }),
      attention({ id: 'att_command', kind: 'COMMAND_APPROVAL', title: 'Run migration command?' }),
    ];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));

    await renderInbox();
    expect(await screen.findByText('Vault secret needed')).toBeTruthy();
    expect(screen.getByText('Review the parser diff')).toBeTruthy();
    expect(screen.getByText('Run migration command?')).toBeTruthy();
    expect(screen.getByText('Harden retry middleware')).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: /Secrets/ }));
    expect(screen.getByText('Vault secret needed')).toBeTruthy();
    expect(screen.queryByText('Review the parser diff')).toBeNull();
    expect(screen.queryByText('Run migration command?')).toBeNull();
    expect(screen.queryByText('Harden retry middleware')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /PRs/ }));
    expect(screen.getByText('Review the parser diff')).toBeTruthy();
    expect(screen.getByText('Harden retry middleware')).toBeTruthy();
    expect(screen.queryByText('Vault secret needed')).toBeNull();
    expect(screen.queryByText('Run migration command?')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /Approvals/ }));
    expect(screen.getByText('Run migration command?')).toBeTruthy();
    expect(screen.queryByText('Vault secret needed')).toBeNull();
    expect(screen.queryByText('Review the parser diff')).toBeNull();
    expect(screen.queryByText('Harden retry middleware')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /All/ }));
    expect(screen.getByText('Vault secret needed')).toBeTruthy();
    expect(screen.getByText('Review the parser diff')).toBeTruthy();
    expect(screen.getByText('Run migration command?')).toBeTruthy();
    expect(screen.getByText('Harden retry middleware')).toBeTruthy();
  });
});


describe('LINE project confirmations', () => {
  it('deduplicates the generic attention card when the interactive LINE action owns it', async () => {
    daemon.data.forgePrs = [];
    daemon.data.attention = [
      attention({ id: 'att_line_pick', kind: 'ARCHITECTURE_QUESTION', title: 'Choose LINE project', summary: 'Generic duplicate picker attention' }),
    ];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.data.projects = structuredClone(createDemoProjects());
    daemon.data.pendingChannelActions = structuredClone(createDemoPendingChannelActions())
      .filter((action) => action.kind === 'pick_project')
      .map((action) => ({ ...action, attention_item_id: 'att_line_pick' }));

    await renderInbox();

    expect(await screen.findByText('@mizu please start the checkout investigation.')).toBeTruthy();
    expect(screen.getByLabelText('Project for LINE action line_action_pick')).toBeTruthy();
    expect(screen.queryByText('Choose LINE project')).toBeNull();
    expect(screen.queryByText('Generic duplicate picker attention')).toBeNull();
  });

  it('surfaces a pending LINE picker with project override and two-way Approve & Start resolution', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.data.projects = structuredClone(createDemoProjects());
    daemon.data.pendingChannelActions = structuredClone(createDemoPendingChannelActions())
      .filter((action) => action.kind === 'pick_project');

    await renderInbox();

    expect(await screen.findByText(/@mizu please start the checkout investigation./)).toBeTruthy();
    const picker = screen.getByLabelText('Project for LINE action line_action_pick') as HTMLSelectElement;
    expect(picker.value).toBe('proj_ops');
    fireEvent.change(picker, { target: { value: 'proj_parity' } });
    fireEvent.click(screen.getByRole('button', { name: /Approve & Start/ }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/channels/actions/line_action_pick/resolve')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/channels/actions/line_action_pick/resolve')[0].body).toEqual({
      decision: 'approve',
      selected_project_id: 'proj_parity',
    });
    await waitFor(() => expect(screen.queryByText(/@mizu please start the checkout investigation./)).toBeNull());
  });
  it('tracks a pull request manually from either URL syntax through the forge API', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [];
    daemon.on('GET /api/secrets/requests', () => json([]));
    await renderInbox();

    fireEvent.click(screen.getByRole('button', { name: /Track PR/ }));
    fireEvent.change(screen.getByLabelText(/Pull request URL or owner/), { target: { value: 'https://github.com/dev/service-api/pull/42' } });
    const buttons = screen.getAllByRole('button', { name: /^Track PR$/ });
    fireEvent.click(buttons[buttons.length - 1]);

    await waitFor(() => expect(daemon.callsTo('POST', '/api/forge/prs')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/forge/prs')[0].body).toMatchObject({
      repo: 'dev/service-api',
      number: 42,
      url: 'https://github.com/dev/service-api/pull/42',
    });
  });


});

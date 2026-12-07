import { useState } from 'react';
import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { PrGuide } from '../../components/review/PrGuide';
import { ReviewGuideCard } from '../../components/chat/ReviewGuideCard';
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
  daemon.establishSession();
});

describe('interactive private secret request cards', () => {
  it('renders a pending request with trust copy, expiry context, and one-thumb actions', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [];
    const request = secretRequest({ expires_at: '2099-01-01T00:30:00.000Z' });
    daemon.on('GET /api/secrets/requests', () => json([request]));

    await renderInbox();

    expect(await screen.findByText('Deploy token')).toBeTruthy();
    expect(screen.getByText(/Write-only delivery to the encrypted daemon vault/)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Deliver to vault' }).classList.contains('min-h-11')).toBe(true);
    expect(screen.getByRole('button', { name: 'Decline request' }).classList.contains('min-h-11')).toBe(true);
    expect(screen.queryByRole('button', { name: /show secret|hide secret/i })).toBeNull();
    const input = screen.getByLabelText(/Secret value for Deploy token/);
    expect(input.getAttribute('type')).toBe('password');
    expect(input.getAttribute('placeholder')).toContain('Write-only');
    expect(screen.getByText(/this page cannot show the value back/i)).toBeTruthy();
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
    fireEvent.click(screen.getByRole('button', { name: 'Deliver to vault' }));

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
    fireEvent.click(screen.getByRole('button', { name: 'Deliver to vault' }));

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
    fireEvent.click(screen.getByRole('button', { name: 'Deliver to vault' }));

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
    fireEvent.click(await screen.findByRole('button', { name: 'Decline request' }));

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
    head_sha: 'head-live-7',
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

    expect(screen.getByText('ready · real git diff')).toBeTruthy();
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

    expect(screen.getByText('degraded evidence')).toBeTruthy();
    expect(screen.getByText(/Real diff or coverage evidence is incomplete\. Inspect the source diff before approving\./)).toBeTruthy();
    expect(screen.queryByText('ready · real git diff + citations')).toBeNull();

    // A daemon claiming status=ready with neither diff hunks nor line citations must degrade honestly.
    const emptyReady = { ...readyGuide, diff_hunks: [], stops: [] };
    rerender(<PrGuide guide={emptyReady} />);
    expect(screen.getByText('degraded evidence')).toBeTruthy();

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
    const freshGuide = { ...readyGuide, summary: 'Persisted regenerated summary', generation_seq: 2 };
    let guideFetches = 0;
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => {
      guideFetches += 1;
      return json(guideFetches === 1 ? { ...staleGuide, generation_seq: 1 } : freshGuide);
    });
    daemon.on('POST /api/forge/prs/pr_live_7/guide/regenerate', () => json({
      guide_id: 'guide_after',
      risk_level: 'high',
      coverage_complete: true,
      has_diff_evidence: true,
    }));

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Initial stale summary')).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: /Recompute guide/ }));
    expect(await screen.findByText('Persisted regenerated summary')).toBeTruthy();

    // Collapsing and re-opening (remounting PrGuide) must read the persisted regenerated guide from workspace state.
    fireEvent.click(screen.getByRole('button', { name: /60s review guide/ }));
    fireEvent.click(screen.getByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Persisted regenerated summary')).toBeTruthy();
    expect(harness.value().state.prGuidesById.pr_live_7?.summary).toBe('Persisted regenerated summary');
  });

  it('uses a full regenerated guide embedded in the regenerate response without another fetch', async () => {
    const degradedGuide = { ...readyGuide, status: 'degraded', coverage_complete: false, evidence_state: 'insufficient_diff_evidence', summary: 'Old degraded summary', generation_seq: 1 };
    const regeneratedGuide = { ...readyGuide, summary: 'Embedded regenerated summary', generation_seq: 2 };
    daemon.on('POST /api/forge/prs/pr_live_7/guide/regenerate', () => json({
      guide_id: 'guide_after',
      risk_level: 'high',
      coverage_complete: true,
      has_diff_evidence: true,
      regenerated_at: NOW,
      guide: regeneratedGuide,
    }));

    function StatefulGuide({ initial }: { initial: typeof degradedGuide }) {
      const [guide, setGuide] = useState<ForgePrGuideDto>(initial);
      return <PrGuide guide={guide} onRegenerated={setGuide} />;
    }
    render(<StatefulGuide initial={degradedGuide} />);
    fireEvent.click(screen.getByRole('button', { name: /Recompute guide/ }));

    expect(await screen.findByText('Embedded regenerated summary')).toBeTruthy();
    expect(daemon.callsTo('GET', '/api/forge/prs/pr_live_7/guide')).toHaveLength(0);
  });

  it('regenerates through the forge endpoint and reloads the displayed guide', async () => {
    const degradedGuide = { ...readyGuide, status: 'degraded', coverage_complete: false, evidence_state: 'insufficient_diff_evidence', summary: 'Old degraded summary', generation_seq: 1 };
    const regeneratedGuide = { ...readyGuide, summary: 'Regenerated guide summary', generation_seq: 2 };
    daemon.on('POST /api/forge/prs/pr_live_7/guide/regenerate', () => json({
      guide_id: 'guide_after',
      risk_level: 'high',
      coverage_complete: true,
      has_diff_evidence: true,
      regenerated_at: NOW,
    }));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(regeneratedGuide));

    function ReloadingGuide({ initial }: { initial: typeof degradedGuide }) {
      const [guide, setGuide] = useState<ForgePrGuideDto>(initial);
      return <PrGuide guide={guide} onRegenerated={setGuide} />;
    }
    render(<ReloadingGuide initial={degradedGuide} />);
    fireEvent.click(screen.getByRole('button', { name: /Recompute guide/ }));

    expect(await screen.findByText('Regenerated guide summary')).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/guide/regenerate')).toHaveLength(1);
    expect(daemon.callsTo('GET', '/api/forge/prs/pr_live_7/guide')).toHaveLength(1);
    expect(screen.getByText(/regenerated with real diff evidence/i)).toBeTruthy();
  });
});

describe('pull request decision hierarchy', () => {
  async function flushReviewMutation() {
    await act(async () => {
      for (let index = 0; index < 8; index += 1) await Promise.resolve();
    });
  }

  function guideAtHead(headSha: string, summary: string, generationSeq?: number): ForgePrGuideDto & Record<string, unknown> {
    return {
      pr_id: 'pr_live_7',
      head_sha: headSha,
      generation_seq: generationSeq ?? 1,
      summary,
      risk_level: 'low',
      estimated_review_seconds: 45,
      walkthrough_steps: [
        { order: 1, title: 'Inspect the behavioral hotspot', file_path: 'src/parser.ts', explanation: 'Check the exact changed behavior.', risk_note: null },
      ],
      status: 'ready',
      coverage_complete: true,
      evidence_state: 'diff_grounded',
    } as ForgePrGuideDto & Record<string, unknown>;
  }

  function recordReviewDecision(decision: 'approved' | 'changes_requested') {
    daemon.data.forgePrs = daemon.data.forgePrs.map((pr) => ({
      ...pr,
      status: 'open',
      review_decision: 'review_required',
      owner_review_decision: decision,
      owner_reviewed_head_sha: pr.head_sha ?? null,
      owner_reviewed_at: NOW,
    }));
    return json({
      status: decision,
      owner_review_decision: decision,
      owner_reviewed_head_sha: 'head-live-7',
      owner_reviewed_at: NOW,
    });
  }

  it('disables decisions for a stale guide until reload, then sends the reloaded head', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    let currentGuide = guideAtHead('head-live-7', 'Guide evidence for head seven', 1);
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(currentGuide));
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => {
      const reviewedHead = daemon.data.forgePrs[0].head_sha;
      daemon.data.forgePrs = daemon.data.forgePrs.map((pr) => ({
        ...pr,
        owner_review_decision: 'approved',
        owner_reviewed_head_sha: reviewedHead,
        owner_reviewed_at: NOW,
      }));
      return json({
        status: 'approved',
        owner_review_decision: 'approved',
        owner_reviewed_head_sha: reviewedHead,
        owner_reviewed_at: NOW,
      });
    });

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head seven')).toBeTruthy();
    expect((screen.getByRole('button', { name: 'Approve PR #7' }) as HTMLButtonElement).disabled).toBe(false);

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];
    await act(async () => harness.value().refreshWorkspace());

    expect(await screen.findByText("This guide doesn't match the PR head OpenSUI last loaded.")).toBeTruthy();
    expect((screen.getByRole('button', { name: 'Approve PR #7' }) as HTMLButtonElement).disabled).toBe(true);
    expect((screen.getByRole('button', { name: 'Request changes' }) as HTMLButtonElement).disabled).toBe(true);

    currentGuide = guideAtHead('head-live-8', 'Guide evidence for head eight', 2);
    const forgeReadsBeforeRefresh = daemon.callsTo('GET', '/api/forge/prs').length;
    fireEvent.click(screen.getByRole('button', { name: 'Refresh PR + guide' }));
    expect(await screen.findByText('Guide evidence for head eight')).toBeTruthy();
    expect(daemon.callsTo('GET', '/api/forge/prs').length).toBeGreaterThan(forgeReadsBeforeRefresh);
    await waitFor(() => expect((screen.getByRole('button', { name: 'Approve PR #7' }) as HTMLButtonElement).disabled).toBe(false));

    fireEvent.click(screen.getByRole('button', { name: 'Approve PR #7' }));
    await flushReviewMutation();
    expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')[0].body).toEqual({
      decision: 'approve',
      expected_head_sha: 'head-live-8',
      guide_generation_seq: 2,
    });
  });

  it('reconciles a freshly fetched newer guide with the canonical PR snapshot', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-8', 'Guide evidence for server head eight', 1)));

    const harness = await renderInbox();
    await waitFor(() => expect(harness.value().state.forgePrs[0]?.head_sha).toBe('head-live-7'));
    await act(async () => {
      for (let index = 0; index < 10; index += 1) await Promise.resolve();
    });
    const initialForgeReads = daemon.callsTo('GET', '/api/forge/prs').length;
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];

    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for server head eight')).toBeTruthy();

    await act(async () => harness.value().refreshWorkspace());
    await waitFor(() => expect(harness.value().state.forgePrs[0].head_sha).toBe('head-live-8'));
    await waitFor(() => expect((screen.getByRole('button', { name: 'Approve PR #7' }) as HTMLButtonElement).disabled).toBe(false));
    expect(daemon.callsTo('GET', '/api/forge/prs').length).toBeGreaterThan(initialForgeReads);
    await waitFor(() => expect(daemon.callsTo('GET', '/api/forge/prs/pr_live_7/guide')).toHaveLength(2));
  });

  it('announces stale guide evidence once through the workspace notice channel', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-7', 'Guide evidence for head seven', 1)));

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head seven')).toBeTruthy();

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];
    await act(async () => harness.value().refreshWorkspace());
    expect(await screen.findByText("This guide doesn't match the PR head OpenSUI last loaded.")).toBeTruthy();

    await waitFor(() => {
      const announcements = harness.value().state.notices.filter((notice) => notice.message === "This guide doesn't match the PR head OpenSUI last loaded.");
      expect(announcements).toHaveLength(1);
      expect(announcements[0].tone).toBe('info');
    });
    await act(async () => harness.value().refreshWorkspace());
    expect(harness.value().state.notices.filter((notice) => notice.message === "This guide doesn't match the PR head OpenSUI last loaded.")).toHaveLength(1);
  });

  it('describes the disabled change-request submit with the stale-guide explanation', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-7', 'Guide evidence for head seven', 1)));

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head seven')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Request changes' }));

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];
    await act(async () => harness.value().refreshWorkspace());
    const noticeText = await screen.findByText("This guide doesn't match the PR head OpenSUI last loaded.");
    const noticeId = noticeText.closest('div[id]')?.id;
    expect(noticeId).toBeTruthy();

    const submit = screen.getByRole('button', { name: 'Send change request' }) as HTMLButtonElement;
    expect(submit.disabled).toBe(true);
    expect(submit.getAttribute('aria-describedby')?.split(/\s+/)).toContain(noticeId);
  });

  it('does not reuse a cached prior-head guide when the panel is reopened', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    let currentGuide = guideAtHead('head-live-7', 'Guide evidence for head seven', 1);
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(currentGuide));

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head seven')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: /60s review guide/ }));

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];
    currentGuide = guideAtHead('head-live-8', 'Guide evidence for head eight', 2);
    await act(async () => harness.value().refreshWorkspace());

    // The mismatch episode reconciles automatically: evidence converges to head eight without
    // waiting for the panel to reopen, and reopening never displays the prior-head cache.
    await waitFor(() => expect(harness.value().state.prGuidesById.pr_live_7?.head_sha).toBe('head-live-8'));
    fireEvent.click(screen.getByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head eight')).toBeTruthy();
    expect(screen.queryByText('Guide evidence for head seven')).toBeNull();
    expect(daemon.callsTo('GET', '/api/forge/prs/pr_live_7/guide').length).toBeGreaterThanOrEqual(2);
  });

  it('keeps card-only decisions bound to the rendered head even when a closed guide is stale', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-7', 'Guide evidence for head seven', 1)));
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => recordReviewDecision('approved'));

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head seven')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: /60s review guide/ }));

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];
    await act(async () => harness.value().refreshWorkspace());
    expect(screen.queryByText("This guide doesn't match the PR head OpenSUI last loaded.")).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: 'Approve PR #7' }));
    await flushReviewMutation();
    expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')[0].body).toEqual({
      decision: 'approve',
      expected_head_sha: 'head-live-8',
    });
  });

  it('sends the displayed guide head and refreshes that guide after a head conflict', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    let currentGuide = guideAtHead('head-live-7', 'Guide evidence for head seven', 1);
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(currentGuide));
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => {
      daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];
      currentGuide = guideAtHead('head-live-8', 'Guide evidence for head eight', 2);
      return json({
        error: 'forge_pr_head_conflict',
        message: 'Pull request head moved while the review was being recorded. The daemon is now at head-live-8; refresh the card before deciding.',
        expected_head_sha: 'head-live-7',
        current_head_sha: 'head-live-8',
      }, 409);
    });

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head seven')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Approve PR #7' }));

    await waitFor(() => expect(harness.value().state.forgePrs[0].head_sha).toBe('head-live-8'));
    await waitFor(() => expect(harness.value().state.prGuidesById.pr_live_7?.head_sha).toBe('head-live-8'));
    expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')[0].body).toEqual({
      decision: 'approve',
      expected_head_sha: 'head-live-7',
      guide_generation_seq: 1,
    });
    expect(daemon.callsTo('GET', '/api/forge/prs/pr_live_7/guide')).toHaveLength(2);
    expect(harness.value().state.forgePrs[0].owner_review_decision).toBeNull();
    expect(harness.value().state.forgePrs[0].owner_reviewed_head_sha).toBeNull();
  });

  it('never lets an older overlapping guide response overwrite newer evidence after a 409', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    const deferredGuides: Array<(response: Response) => void> = [];
    let guideCalls = 0;
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => {
      guideCalls += 1;
      if (guideCalls === 1) return json(guideAtHead('head-live-7', 'Guide evidence for head seven', 1));
      if (guideCalls === 2) return json(guideAtHead('head-live-8', 'Guide evidence for head eight', 2));
      return new Promise<Response>((resolve) => {
        deferredGuides.push(resolve);
      });
    });
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => {
      daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-9', latest_guide_seq: 3 })];
      return json({
        error: 'forge_pr_head_conflict',
        message: 'Pull request head moved while the review was being recorded.',
        expected_head_sha: 'head-live-8',
        current_head_sha: 'head-live-9',
      }, 409);
    });

    const harness = await renderInbox();
    await waitFor(() => expect(harness.value().state.forgePrs[0]?.head_sha).toBe('head-live-7'));
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];

    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head seven')).toBeTruthy();
    await act(async () => harness.value().refreshWorkspace());
    await waitFor(() => expect(harness.value().state.forgePrs[0]?.head_sha).toBe('head-live-8'));
    // The advertised generation-two invalidation converges the cache to the current head
    // before any decision is even possible.
    await waitFor(() => expect(guideCalls).toBe(2));
    expect(await screen.findByText('Guide evidence for head eight')).toBeTruthy();
    await waitFor(() => expect((screen.getByRole('button', { name: 'Approve PR #7' }) as HTMLButtonElement).disabled).toBe(false));

    fireEvent.click(screen.getByRole('button', { name: 'Approve PR #7' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')).toHaveLength(1));

    // The 409 recovery refresh is in flight when a stale pre-move read resolves afterwards;
    // the acceptance rule can never let it overwrite the fresher evidence that follows.
    await waitFor(() => expect(deferredGuides.length).toBeGreaterThanOrEqual(1));
    deferredGuides[deferredGuides.length - 1](json(guideAtHead('head-live-9', 'Fresh guide evidence for head nine', 3)));

    await waitFor(() => expect(harness.value().state.prGuidesById.pr_live_7?.head_sha).toBe('head-live-9'));
    await act(async () => {
      for (let index = 0; index < 20; index += 1) await Promise.resolve();
    });
    expect(harness.value().state.prGuidesById.pr_live_7?.head_sha).toBe('head-live-9');
    expect(harness.value().state.prGuidesById.pr_live_7?.generation_seq).toBe(3);
    expect(harness.value().state.forgePrs[0]?.head_sha).toBe('head-live-9');
    await waitFor(() => expect((screen.getByRole('button', { name: 'Approve PR #7' }) as HTMLButtonElement).disabled).toBe(false));
  });

  it('does not overwrite an explicit regenerated guide with an older in-flight response', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    const deferredGuides: Array<(response: Response) => void> = [];
    let guideCalls = 0;
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => {
      guideCalls += 1;
      if (guideCalls === 1) return json(guideAtHead('head-live-7', 'Guide evidence for head seven', 1));
      return new Promise<Response>((resolve) => {
        deferredGuides.push(resolve);
      });
    });

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head seven')).toBeTruthy();

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];
    await act(async () => harness.value().refreshWorkspace());
    expect(await screen.findByText("This guide doesn't match the PR head OpenSUI last loaded.")).toBeTruthy();
    // The mismatch episode reconciles automatically; its fetch is in flight when the owner recomputes.
    await waitFor(() => expect(guideCalls).toBe(2));

    // The regenerated evidence is server-newer than anything the in-flight read can carry.
    await act(async () => {
      harness.value().setPrGuide(guideAtHead('head-live-8', 'Regenerated evidence for head eight', 2));
    });
    deferredGuides[0](json(guideAtHead('head-live-7', 'Stale in-flight evidence for head seven', 1)));
    await act(async () => {
      for (let index = 0; index < 20; index += 1) await Promise.resolve();
    });

    expect(harness.value().state.prGuidesById.pr_live_7?.head_sha).toBe('head-live-8');
    expect(harness.value().state.prGuidesById.pr_live_7?.summary).toBe('Regenerated evidence for head eight');
    expect((screen.getByRole('button', { name: 'Approve PR #7' }) as HTMLButtonElement).disabled).toBe(false);
  });

  it('keeps regenerated evidence canonical when a joiner and a stale trailing response race it', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-7', 'Guide evidence for head seven', 1)));

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head seven')).toBeTruthy();

    // Install deferred guide reads before the mismatch appears, so the automatic reconciliation
    // fetch stays in flight while the joiner and the explicit regeneration race it.
    const deferred: Array<(response: Response) => void> = [];
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => new Promise<Response>((resolve) => {
      deferred.push(resolve);
    }));
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];
    await act(async () => harness.value().refreshWorkspace());
    expect(await screen.findByText("This guide doesn't match the PR head OpenSUI last loaded.")).toBeTruthy();
    await waitFor(() => expect(deferred).toHaveLength(1));
    await act(async () => {
      void harness.value().loadPrGuide('pr_live_7', true);
    });
    await act(async () => {
      harness.value().setPrGuide(guideAtHead('head-live-8', 'Regenerated evidence for head eight', 2));
    });
    // Each chain run's fetch resolves with the same pre-regeneration copy; the trailing run only
    // starts after the first response lands, so resolve them as they appear.
    for (let round = 0; round < 2; round += 1) {
      await waitFor(() => expect(deferred.length).toBeGreaterThan(round));
      await act(async () => {
        deferred[round](json(guideAtHead('head-live-7', 'Eventually consistent pre-regeneration copy', 1)));
        for (let index = 0; index < 12; index += 1) await Promise.resolve();
      });
    }
    await act(async () => {
      for (let index = 0; index < 20; index += 1) await Promise.resolve();
    });

    expect(harness.value().state.prGuidesById.pr_live_7?.head_sha).toBe('head-live-8');
    expect(harness.value().state.prGuidesById.pr_live_7?.summary).toBe('Regenerated evidence for head eight');
    expect(harness.value().state.prGuideLoadsInFlightById.pr_live_7).toBeUndefined();
    expect((screen.getByRole('button', { name: 'Approve PR #7' }) as HTMLButtonElement).disabled).toBe(false);
    expect(harness.value().countPrGuideLoadEntries()).toBe(0);
  });

  it('binds the decision to the rendered generation even when a newer same-head copy lands first', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-7', 'Guide evidence for head seven', 1)));
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => recordReviewDecision('approved'));

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head seven')).toBeTruthy();

    // A newer generation for the SAME head lands in the cache before the owner clicks: the
    // visible summary does not change in this fixture, so the click still comes from the
    // generation-one render and must bind exactly that generation — never the newer cache.
    fireEvent.click(screen.getByRole('button', { name: 'Approve PR #7' }));
    const pendingDecision = daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review');
    await act(async () => {
      harness.value().setPrGuide(guideAtHead('head-live-7', 'Guide evidence for head seven', 2));
    });
    await flushReviewMutation();
    expect(pendingDecision[0]?.body ?? daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')[0].body).toEqual({
      decision: 'approve',
      expected_head_sha: 'head-live-7',
      guide_generation_seq: 1,
    });
  });

  it('recovers a wrong-head high-sequence cache automatically once the canonical head is known', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-7', latest_guide_seq: 9 })];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-7', 'Guide evidence for head seven', 9)));

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head seven')).toBeTruthy();

    // The head moves; the server's current-head generation carries a LOWER sequence than the
    // cached wrong-head generation (a legacy-backfill artifact). Sequence alone is not
    // convergence: canonical-aware invalidation refetches automatically, and a manual Refresh
    // PR + guide recovers the state as well — either path must converge the cache.
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 8 })];
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-8', 'Guide evidence for head eight', 8)));
    await act(async () => harness.value().refreshWorkspace());
    // Canonical-aware invalidation recovers without any manual intervention: sequence alone
    // is not convergence, so the wrong-head high-sequence cache never suppresses the refetch.
    await waitFor(() => expect(harness.value().state.prGuidesById.pr_live_7?.generation_seq).toBe(8));
    expect(harness.value().state.prGuidesById.pr_live_7?.head_sha).toBe('head-live-8');
    expect(await screen.findByText('Guide evidence for head eight')).toBeTruthy();
  });

  it('converges when the owner clicks the visible Refresh PR + guide control after the backoff cap', async () => {
    // The cache converges at generation 5, then the head moves: the displayed guide is stale,
    // and every automatic attempt for the new advertisement fails past the whole backoff
    // ladder — only the visible manual control can still recover the evidence.
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 5 })];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-8', 'Generation five evidence', 5)));

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Generation five evidence')).toBeTruthy();

    type DeferredGuide = { promise: Promise<Response>; resolve: (value: Response) => void };
    const requests: Array<DeferredGuide> = [];
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => {
      let resolve: (value: Response) => void = () => undefined;
      const promise = new Promise<Response>((res) => { resolve = res; });
      const request = { promise, resolve };
      requests.push(request);
      return promise;
    });
    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-9', latest_guide_seq: 6 })];
    await act(async () => harness.value().refreshWorkspace());
    expect(await screen.findByText("This guide doesn't match the PR head OpenSUI last loaded.")).toBeTruthy();
    await waitFor(() => expect(requests).toHaveLength(1));
    vi.useFakeTimers();
    const flush = async (count = 45) => act(async () => { for (let i = 0; i < count; i += 1) await Promise.resolve(); });
    const advance = async (ms: number) => {
      await act(async () => { await vi.advanceTimersByTimeAsync(ms); });
      await flush(25);
    };
    // Drive the ladder: initial chase + 2 s + 10 s + 60 s all fail — four GETs, then silence.
    requests[0].resolve(json({ error: 'unavailable' }, 500));
    await flush();
    for (const step of [2001, 10001, 60001]) {
      await advance(step);
      requests[requests.length - 1].resolve(json({ error: 'unavailable' }, 500));
      await flush();
    }
    expect(requests).toHaveLength(4);
    await advance(120000);
    expect(requests).toHaveLength(4);
    vi.useRealTimers();

    // The server heals; the owner clicks the visible control; the manual epoch converges.
    fireEvent.click(screen.getByRole('button', { name: 'Refresh PR + guide' }));
    await waitFor(() => expect(requests).toHaveLength(5));
    requests[4].resolve(json(guideAtHead('head-live-9', 'Manually recovered evidence', 6)));
    await waitFor(() => expect(harness.value().state.prGuidesById.pr_live_7?.generation_seq).toBe(6));
    expect(await screen.findByText('Manually recovered evidence')).toBeTruthy();
    await waitFor(() => expect((screen.getByRole('button', { name: 'Approve PR #7' }) as HTMLButtonElement).disabled).toBe(false));
  }, 15000);

  it('drops per-PR load chain entries once chains settle', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-7', 'Guide evidence for head seven', 1)));

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: /60s review guide/ }));
    expect(await screen.findByText('Guide evidence for head seven')).toBeTruthy();
    await act(async () => {
      for (let index = 0; index < 12; index += 1) await Promise.resolve();
    });
    expect(harness.value().countPrGuideLoadEntries()).toBe(0);

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];
    await act(async () => harness.value().refreshWorkspace());
    expect(await screen.findByText("This guide doesn't match the PR head OpenSUI last loaded.")).toBeTruthy();
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-8', 'Guide evidence for head eight', 2)));

    fireEvent.click(screen.getByRole('button', { name: 'Refresh PR + guide' }));
    expect(await screen.findByText('Guide evidence for head eight')).toBeTruthy();
    await act(async () => {
      for (let index = 0; index < 12; index += 1) await Promise.resolve();
    });
    expect(harness.value().countPrGuideLoadEntries()).toBe(0);
  });

  it('announces a stale episode once even when a second surface joins it', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-7', 'Guide evidence for head seven', 1)));
    const staleMessage = "This guide doesn't match the PR head OpenSUI last loaded.";

    function Surfaces() {
      const [showChat, setShowChat] = useState(false);
      return (
        <>
          <NeedsYouInbox />
          <button type="button" onClick={() => setShowChat(true)}>Open chat surface</button>
          {showChat && <div data-testid="in-chat-review"><ReviewGuideCard metadata={{ pr_id: 'pr_live_7', title: 'Retry middleware review' }} /></div>}
        </>
      );
    }
    const harness = renderWithWorkspace(<Surfaces />);
    await harness.ready('live');

    const inboxCard = await screen.findByRole('article', { name: 'Pull request #7' });
    fireEvent.click(within(inboxCard).getByRole('button', { name: /60s review guide/ }));
    expect(await within(inboxCard).findByText('Guide evidence for head seven')).toBeTruthy();

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];
    await act(async () => harness.value().refreshWorkspace());
    await waitFor(() => expect(harness.value().state.notices.some((notice) => notice.message === staleMessage)).toBe(true));
    const firstId = harness.value().state.notices.find((notice) => notice.message === staleMessage)?.id;

    fireEvent.click(screen.getByRole('button', { name: 'Open chat surface' }));
    const chatScope = await screen.findByTestId('in-chat-review');
    fireEvent.click(within(chatScope as HTMLElement).getByRole('button', { name: /60s review guide/ }));
    expect(await within(chatScope as HTMLElement).findByText('Guide evidence for head seven')).toBeTruthy();
    await act(async () => {
      for (let index = 0; index < 20; index += 1) await Promise.resolve();
    });

    const staleNotices = harness.value().state.notices.filter((notice) => notice.message === staleMessage);
    expect(staleNotices).toHaveLength(1);
    expect(staleNotices[0].id).toBe(firstId);
  });

  it('binds an in-chat card decision to the rendered generation across a same-head cache advance', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-7', 'Guide evidence for head seven', 1)));
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => recordReviewDecision('approved'));

    function Surfaces() {
      return (
        <>
          <NeedsYouInbox />
          <div data-testid="in-chat-review"><ReviewGuideCard metadata={{ pr_id: 'pr_live_7', title: 'Retry middleware review' }} /></div>
        </>
      );
    }
    const harness = renderWithWorkspace(<Surfaces />);
    await harness.ready('live');

    const chatScope = await screen.findByTestId('in-chat-review');
    fireEvent.click(within(chatScope as HTMLElement).getByRole('button', { name: /60s review guide/ }));
    expect(await within(chatScope as HTMLElement).findByText('Guide evidence for head seven')).toBeTruthy();

    fireEvent.click(within(chatScope as HTMLElement).getByRole('button', { name: 'Approve PR #7' }));
    await act(async () => {
      harness.value().setPrGuide(guideAtHead('head-live-7', 'Guide evidence for head seven', 2));
    });
    await flushReviewMutation();
    expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')[0].body).toEqual({
      decision: 'approve',
      expected_head_sha: 'head-live-7',
      guide_generation_seq: 1,
    });
  });

  it('resolves every id in the change-request submit aria-describedby chain to visible text', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(guideAtHead('head-live-7', 'Guide evidence for head seven', 1)));
    const staleMessage = "This guide doesn't match the PR head OpenSUI last loaded.";

    const harness = await renderInbox();
    const inboxCard = await screen.findByRole('article', { name: 'Pull request #7' });
    fireEvent.click(within(inboxCard).getByRole('button', { name: /60s review guide/ }));
    expect(await within(inboxCard).findByText('Guide evidence for head seven')).toBeTruthy();
    fireEvent.click(within(inboxCard).getByRole('button', { name: 'Request changes' }));

    daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];
    await act(async () => harness.value().refreshWorkspace());
    const submit = within(inboxCard).getByRole('button', { name: 'Send change request' }) as HTMLButtonElement;
    expect(submit.disabled).toBe(true);
    const ids = submit.getAttribute('aria-describedby')?.split(/\s+/).filter(Boolean) ?? [];
    expect(ids.length).toBeGreaterThan(0);
    const missing = ids.filter((id) => !document.getElementById(id));
    const empty = ids.filter((id) => !document.getElementById(id)?.textContent?.trim());
    expect({ missing, empty }).toEqual({ missing: [], empty: [] });
    expect(ids.map((id) => document.getElementById(id)?.textContent).join(' ')).toContain(staleMessage);
  });

  it('keeps approval settled through the timer and a live refresh', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => recordReviewDecision('approved'));

    const harness = await renderInbox();
    vi.useFakeTimers();
    try {
      fireEvent.click(screen.getByRole('button', { name: 'Approve PR #7' }));
      await flushReviewMutation();

      const settled = screen.getByRole('article', { name: 'Pull request #7' });
      expect(settled.dataset.settled).toBe('true');
      expect(within(settled).getByText('Approval recorded. This card is leaving Needs You.')).toBeTruthy();
      expect(within(settled).queryByRole('status')).toBeNull();
      expect(screen.queryByRole('button', { name: 'Approve PR #7' })).toBeNull();

      act(() => vi.advanceTimersByTime(1_799));
      expect(screen.getByRole('article', { name: 'Pull request #7' })).toBeTruthy();
      act(() => vi.advanceTimersByTime(1));
      expect(screen.queryByRole('article', { name: 'Pull request #7' })).toBeNull();

      await act(async () => harness.value().refreshWorkspace());
      expect(harness.value().state.forgePrs[0]).toMatchObject({ status: 'open', review_decision: 'review_required', owner_review_decision: 'approved', owner_reviewed_head_sha: 'head-live-7' });
      expect(screen.queryByRole('article', { name: 'Pull request #7' })).toBeNull();
      expect(screen.queryByText(/Approval recorded\. This card/)).toBeNull();
      expect(screen.queryByRole('button', { name: 'Approve PR #7' })).toBeNull();
      expect(screen.queryByRole('button', { name: 'Request changes' })).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it('keeps a requested-change decision settled through the timer and a live refresh', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => recordReviewDecision('changes_requested'));

    const harness = await renderInbox();
    vi.useFakeTimers();
    try {
      fireEvent.click(screen.getByRole('button', { name: 'Request changes' }));
      fireEvent.click(screen.getByRole('button', { name: 'Send change request' }));
      await flushReviewMutation();
      expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')[0].body).toEqual({ decision: 'request_changes', expected_head_sha: 'head-live-7' });

      const settled = screen.getByRole('article', { name: 'Pull request #7' });
      expect(within(settled).getByText('Change request recorded. This card is leaving Needs You.')).toBeTruthy();
      expect(within(settled).queryByRole('status')).toBeNull();

      act(() => vi.advanceTimersByTime(1_800));
      expect(screen.queryByRole('article', { name: 'Pull request #7' })).toBeNull();

      await act(async () => harness.value().refreshWorkspace());
      expect(harness.value().state.forgePrs[0]).toMatchObject({ status: 'open', review_decision: 'review_required', owner_review_decision: 'changes_requested', owner_reviewed_head_sha: 'head-live-7' });
      expect(screen.queryByRole('article', { name: 'Pull request #7' })).toBeNull();
      expect(screen.queryByText(/Change request recorded\. This card/)).toBeNull();
      expect(screen.queryByRole('button', { name: 'Approve PR #7' })).toBeNull();
      expect(screen.queryByRole('button', { name: 'Request changes' })).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it('brings an approved PR back when new commits move its head', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => recordReviewDecision('approved'));

    const harness = await renderInbox();
    vi.useFakeTimers();
    try {
      fireEvent.click(screen.getByRole('button', { name: 'Approve PR #7' }));
      await flushReviewMutation();
      act(() => vi.advanceTimersByTime(1_800));
      expect(screen.queryByRole('article', { name: 'Pull request #7' })).toBeNull();

      daemon.data.forgePrs = daemon.data.forgePrs.map((pr) => ({
        ...pr,
        head_sha: 'head-live-8',
        owner_review_decision: 'approved',
        owner_reviewed_head_sha: 'head-live-7',
      }));
      await act(async () => harness.value().refreshWorkspace());

      const card = screen.getByRole('article', { name: 'Pull request #7' });
      expect(within(card).getByText('New commits since your approval.')).toBeTruthy();
      expect(within(card).getByRole('button', { name: 'Approve PR #7' })).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it('accepts the post-review forge reconciliation even when the canonical head has moved', async () => {
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => {
      daemon.data.forgePrs = [pullRequest({
        head_sha: 'head-live-8',
        owner_review_decision: 'approved',
        owner_reviewed_head_sha: 'head-live-7',
        owner_reviewed_at: NOW,
      })];
      return json({
        pr_id: 'pr_live_7',
        decision: 'approve',
        status: 'approved',
        owner_review_decision: 'approved',
        owner_reviewed_head_sha: 'head-live-7',
        owner_reviewed_at: NOW,
      });
    });

    const harness = renderWithWorkspace();
    await harness.ready('live');
    let submitted = false;
    await act(async () => {
      submitted = await harness.value().reviewPullRequest('pr_live_7', 'approve');
    });

    expect(submitted).toBe(true);
    await waitFor(() => expect(harness.value().state.forgePrs[0].head_sha).toBe('head-live-8'));
    expect(harness.value().state.forgePrs[0].owner_reviewed_head_sha).toBe('head-live-7');
    expect(daemon.callsTo('GET', '/api/forge/prs').length).toBeGreaterThan(1);
  });

  it('refreshes the moved head and explains the conflict instead of recording a review', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => {
      daemon.data.forgePrs = [pullRequest({ head_sha: 'head-live-8', latest_guide_seq: 2 })];
      return json({
        error: 'forge_pr_head_conflict',
        message: 'Pull request head moved while the review was being recorded. The daemon is now at head-live-8; refresh the card before deciding.',
        expected_head_sha: 'head-live-7',
        current_head_sha: 'head-live-8',
      }, 409);
    });

    const harness = await renderInbox();
    fireEvent.click(await screen.findByRole('button', { name: 'Approve PR #7' }));

    await waitFor(() => expect(harness.value().state.forgePrs[0].head_sha).toBe('head-live-8'));
    expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')[0].body).toEqual({
      decision: 'approve',
      expected_head_sha: 'head-live-7',
    });
    expect(harness.value().state.forgePrs[0].owner_review_decision).toBeNull();
    expect(harness.value().state.notices.some((notice) => (
      notice.tone === 'error'
      && notice.message.includes('head moved')
      && notice.message.includes('head-live-8')
    ))).toBe(true);
    expect(await screen.findByRole('button', { name: 'Approve PR #7' })).toBeTruthy();
  });

  it('keeps a legacy owner decision without a reviewed head visible and honest', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest({
      owner_review_decision: 'approved',
      owner_reviewed_head_sha: null,
    })];
    daemon.on('GET /api/secrets/requests', () => json([]));

    await renderInbox();

    const card = screen.getByRole('article', { name: 'Pull request #7' });
    expect(within(card).getByText('This decision was recorded before a verifiable head was available — review the current head.')).toBeTruthy();
    expect(within(card).getByRole('button', { name: 'Approve PR #7' })).toBeTruthy();
  });

  it('does not let an overlapping forge hydration erase a confirmed review', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest()];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => recordReviewDecision('approved'));

    const harness = await renderInbox();
    vi.useFakeTimers();
    try {
      const stalePrs = daemon.data.forgePrs.map((pr) => ({ ...pr }));
      let releaseStale: () => void = () => undefined;
      const staleResponse = new Promise<Response>((resolve) => {
        releaseStale = () => resolve(json(stalePrs));
      });
      let forgeReads = 0;
      daemon.on('GET /api/forge/prs', () => {
        forgeReads += 1;
        return forgeReads === 1 ? staleResponse : json(daemon.data.forgePrs);
      });

      let refreshPromise: Promise<void> = Promise.resolve();
      await act(async () => {
        refreshPromise = harness.value().refreshWorkspace();
        for (let index = 0; index < 8; index += 1) await Promise.resolve();
      });
      expect(forgeReads).toBe(1);

      fireEvent.click(screen.getByRole('button', { name: 'Approve PR #7' }));
      await flushReviewMutation();
      expect(harness.value().state.forgePrs[0]).toMatchObject({
        owner_review_decision: 'approved',
        owner_reviewed_head_sha: 'head-live-7',
      });

      await act(async () => {
        releaseStale();
        await refreshPromise;
      });
      await flushReviewMutation();

      expect(forgeReads).toBeGreaterThanOrEqual(2);
      expect(harness.value().state.forgePrs[0]).toMatchObject({
        status: 'open',
        owner_review_decision: 'approved',
        owner_reviewed_head_sha: 'head-live-7',
      });
      act(() => vi.advanceTimersByTime(1_800));
      expect(screen.queryByRole('article', { name: 'Pull request #7' })).toBeNull();
      expect(screen.queryByRole('button', { name: 'Approve PR #7' })).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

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


describe('inbox safety and keyboard recovery', () => {
  it('keeps the guide as a client-side disclosure while sending the original approve wire choice', async () => {
    daemon.data.forgePrs = [];
    daemon.data.attention = [
      attention({ id: 'att_diff', kind: 'DIFF_APPROVAL', title: 'Review the checkout diff', options: ['Approve & Open PR', 'ดู 60s Review Guide', 'Request Changes'] }),
    ];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('POST /api/attention/att_diff/resolve', () => json({ resolved: true }));

    await renderInbox();
    const guideButtons = screen.getAllByRole('button', { name: '60s review guide' });
    expect(guideButtons).toHaveLength(1);
    expect(document.body.textContent).not.toContain('ดู 60s Review Guide');
    expect(screen.getByRole('button', { name: 'Approve and open PR' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Request changes' })).toBeTruthy();

    fireEvent.click(guideButtons[0]);
    expect(daemon.callsTo('POST', '/api/attention/att_diff/resolve')).toHaveLength(0);
    expect(screen.getByText('scan the diffstat and files touched')).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: 'Approve and open PR' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/attention/att_diff/resolve')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/attention/att_diff/resolve')[0].body).toEqual({ choice: 'Approve & Open PR' });
  });

  it('moves focus to the next card after the focused approval resolves', async () => {
    daemon.data.forgePrs = [];
    daemon.data.attention = [
      attention({ id: 'att_first', title: 'First approval', options: ['Approve'] }),
      attention({ id: 'att_second', kind: 'BUILD_BLOCKER', title: 'Second blocker', options: ['Retry'] }),
    ];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.on('POST /api/attention/att_first/resolve', () => json({ resolved: true }));

    await renderInbox();
    const firstCard = document.querySelector('[data-attention-id="att_first"]') as HTMLElement;
    const approve = within(firstCard).getByRole('button', { name: 'Approve' });
    approve.focus();
    fireEvent.click(approve);

    await waitFor(() => expect(screen.queryByText('First approval')).toBeNull());
    await waitFor(() => expect((document.activeElement as HTMLElement | null)?.dataset.inboxCard).toBe('attention:att_second'));
  });

  it('warns honestly when a tracked PR has failing checks without disabling approval', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [pullRequest({ checks_state: 'failing' })];
    daemon.on('GET /api/secrets/requests', () => json([]));

    await renderInbox();
    // One caution, from the shared decision control, so chat and the inbox say the same thing.
    expect(await screen.findByText(/checks are failing — approval does not make this safe to merge\./i)).toBeTruthy();
    expect(screen.getAllByText(/checks are failing/i)).toHaveLength(1);
    expect((screen.getByRole('button', { name: 'Approve PR #7' }) as HTMLButtonElement).disabled).toBe(false);
  });

  it('normalizes command approval copy and keeps the risky action visually guarded', async () => {
    daemon.data.forgePrs = [];
    daemon.data.attention = [attention({ id: 'att_cmd', kind: 'COMMAND_APPROVAL', title: 'Run a privileged command?', options: ['Approve and run', 'Deny'] })];
    daemon.on('GET /api/secrets/requests', () => json([]));

    await renderInbox();
    const approve = await screen.findByRole('button', { name: 'Approve and run' });
    expect(approve.dataset.tone).toBe('warn');
    expect(approve.className).not.toContain('cute-button');
    expect(screen.getByRole('button', { name: 'Reject' }).dataset.tone).toBe('bad');
    expect(screen.getByText(/Read all of it before you approve it/)).toBeTruthy();
  });

  it('focuses the track PR input on open and returns focus to the disclosure on Escape', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [];
    daemon.on('GET /api/secrets/requests', () => json([]));
    await renderInbox();

    const disclosure = screen.getByRole('button', { name: 'Track PR' });
    fireEvent.click(disclosure);
    const input = await screen.findByLabelText(/Pull request URL or owner/);
    expect(document.activeElement).toBe(input);

    fireEvent.keyDown(input, { key: 'Escape' });
    expect(screen.queryByLabelText(/Pull request URL or owner/)).toBeNull();
    expect(document.activeElement).toBe(disclosure);
  });
});


describe('LINE project confirmations', () => {
  it('keeps the inbox focus-ring class on programmatically focusable LINE cards', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.data.projects = structuredClone(createDemoProjects());
    daemon.data.pendingChannelActions = structuredClone(createDemoPendingChannelActions())
      .filter((action) => action.kind === 'pick_project');

    await renderInbox();

    const card = document.querySelector('[data-inbox-card="line:line_action_pick"]') as HTMLElement | null;
    expect(card).not.toBeNull();
    expect(card?.classList.contains('inbox-card')).toBe(true);
    expect(card?.tabIndex).toBe(-1);
  });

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
    const picker = screen.getByLabelText('Project for LINE action line_action_pick');
    expect((picker.closest('[data-line-action-card]') as HTMLElement | null)?.dataset.lineActionCard).toBe('line_action_pick');
    expect(picker).toBeTruthy();
    expect(screen.queryByText('Choose LINE project')).toBeNull();
    expect(screen.queryByText('Generic duplicate picker attention')).toBeNull();
  });

  it('surfaces a pending LINE picker with project override and two-way Approve and start resolution', async () => {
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
    fireEvent.click(screen.getByRole('button', { name: /Approve and start/ }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/channels/actions/line_action_pick/resolve')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/channels/actions/line_action_pick/resolve')[0].body).toEqual({
      decision: 'approve',
      selected_project_id: 'proj_parity',
    });
    await waitFor(() => expect(screen.queryByText(/@mizu please start the checkout investigation./)).toBeNull());
  });
  it('disables every LINE approval while one is resolving, like the Projects banner', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [];
    daemon.on('GET /api/secrets/requests', () => json([]));
    daemon.data.projects = structuredClone(createDemoProjects());
    daemon.data.pendingChannelActions = structuredClone(createDemoPendingChannelActions());
    let release: () => void = () => undefined;
    daemon.on('POST /api/channels/actions/line_action_pick/resolve', () => new Promise<Response>((resolve) => {
      release = () => resolve(json({ ok: true }));
    }));

    await renderInbox();
    await screen.findByText(/@mizu please start the checkout investigation./);
    const approves = screen.getAllByRole('button', { name: /Approve and start/ });
    expect(approves.length).toBeGreaterThan(1);
    fireEvent.click(approves[0]);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/channels/actions/line_action_pick/resolve')).toHaveLength(1));

    // Only the resolving card says "Approving…", but no other LINE approval looks clickable meanwhile.
    expect(screen.getAllByRole('button', { name: /Approving…/ })).toHaveLength(1);
    for (const button of screen.getAllByRole('button', { name: /Approve and start|Approving…/ })) {
      expect((button as HTMLButtonElement).disabled).toBe(true);
    }
    release();
  });

  it('tracks a pull request manually from either URL syntax through the forge API', async () => {
    daemon.data.attention = [];
    daemon.data.forgePrs = [];
    daemon.on('GET /api/secrets/requests', () => json([]));
    await renderInbox();

    fireEvent.click(screen.getByRole('button', { name: /Track PR/ }));
    fireEvent.change(screen.getByLabelText(/Pull request URL or owner/), { target: { value: 'https://user:token@github.com/dev/service-api/pull/42?utm_source=secret#fragment' } });
    fireEvent.click(screen.getByRole('button', { name: 'Start tracking' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/forge/prs')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/forge/prs')[0].body).toMatchObject({
      repo: 'dev/service-api',
      number: 42,
      url: 'https://github.com/dev/service-api/pull/42',
    });
  });


  it('renders daemon pairing approvals as guarded approval cards, never as secret requests', async () => {
    daemon.data.attention = [attention({
      id: 'att_pairing_inbox',
      kind: 'DEVICE_PAIRING',
      thread_id: null,
      title: 'Approve remote device pairing',
      summary: 'Remote device `Pocket Phone` (dev_pair) requests scopes task-delegate. Compare SAS `AAAA-BBBB-CCCC` on both devices before approving.',
      context: { type: 'device_pairing', pairing_session_id: 'sess_pair', device_id: 'dev_pair', device_label: 'Pocket Phone', platform: 'android', requested_scopes: ['task-delegate'], sas: 'AAAA-BBBB-CCCC', expires_at: new Date(Date.now() + 90_000).toISOString() },
      options: ['Approve pairing', 'Reject pairing'],
      created_at: new Date().toISOString(),
    })];
    daemon.on('GET /api/secrets/requests', () => json([]));
    await renderInbox();

    const card = (await screen.findByText('Approve remote device pairing')).closest('article')!;
    expect(within(card).getByText('Device pairing')).toBeTruthy();
    expect(within(card).getByText('AAAA-BBBB-CCCC')).toBeTruthy();
    expect(within(card).getByText(/About 1:30 left/)).toBeTruthy();
    expect(within(card).queryByLabelText(/Secret value for/)).toBeNull();
    expect(within(card).queryByText(/vault/i)).toBeNull();
    expect(within(card).queryByText(/Never type or paste passwords, tokens, or keys here/)).toBeNull();

    const approve = within(card).getByRole('button', { name: 'Approve pairing' });
    const warning = document.getElementById(approve.getAttribute('aria-describedby')!);
    expect(warning?.textContent).toContain('Approve only if the code on your phone matches exactly');
    expect(approve.className).toContain('outline-button');
    expect(approve.className).not.toContain('cute-button');
    fireEvent.click(approve);
    await waitFor(() => expect(daemon.callsTo('POST', '/api/attention/att_pairing_inbox/resolve')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/attention/att_pairing_inbox/resolve')[0].rawBody).toBe('{"choice":"Approve pairing"}');
  });

  it('shows expired inbox pairing requests with only a Dismiss action that rejects them', async () => {
    daemon.data.attention = [attention({
      id: 'att_pairing_expired',
      kind: 'SECRET_REQUEST',
      thread_id: null,
      title: 'Approve remote device pairing',
      summary: 'Remote device `Old Phone` (dev_old) requests scopes read-only. Compare SAS `DDDD-EEEE-FFFF` on both devices before approving.',
      options: ['Approve pairing', 'Reject pairing'],
      created_at: new Date(Date.now() - 91_000).toISOString(),
    })];
    daemon.on('GET /api/secrets/requests', () => json([]));
    await renderInbox();

    const card = (await screen.findByText('Approve remote device pairing')).closest('article')!;
    expect(within(card).getByText('The daemon stopped waiting and rejected this pairing; start a new session to try again')).toBeTruthy();
    expect(within(card).queryByRole('button', { name: 'Approve pairing' })).toBeNull();
    expect(within(card).queryByRole('button', { name: 'Reject pairing' })).toBeNull();
    fireEvent.click(within(card).getByRole('button', { name: 'Dismiss' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/attention/att_pairing_expired/resolve')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/attention/att_pairing_expired/resolve')[0].rawBody).toBe('{"choice":"Reject pairing"}');
  });


});

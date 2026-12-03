import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { FakeSocket, installFakeDaemon, json, pullRequest, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import type { ForgePrGuideDto, OwnerReviewPostingDto } from '../../types/protocol';
import { ReviewGuideCard } from '../chat/ReviewGuideCard';
import { PrDecision } from './PrDecision';
import { PrGuide } from './PrGuide';
import { normalizePrGuide, parseUnifiedDiffHunks } from './guide-model';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

function postingFixture(overrides: Partial<OwnerReviewPostingDto> = {}): OwnerReviewPostingDto {
  return {
    generation: 3,
    decision: 'approve',
    reviewed_head_sha: 'head-live-7',
    status: 'pending',
    reason: null,
    github_review_id: null,
    github_review_html_url: null,
    posted_event: null,
    attempt_count: 0,
    error_detail: null,
    first_attempted_at: null,
    last_attempted_at: null,
    posted_at: null,
    created_at: '2026-11-28T10:00:00.000Z',
    updated_at: '2026-11-28T10:00:00.000Z',
    ...overrides,
  };
}

async function renderLive(ui: React.ReactNode) {
  const harness = renderWithWorkspace(ui);
  await harness.ready('live');
  return harness;
}

function guideFixture(overrides: Record<string, unknown> = {}): ForgePrGuideDto & Record<string, unknown> {
  return {
    pr_id: 'pr_live_7',
    head_sha: 'head-live-7',
    summary: 'A focused parser change.',
    risk_level: 'low',
    estimated_review_seconds: 45,
    walkthrough_steps: [],
    ...overrides,
  } as ForgePrGuideDto & Record<string, unknown>;
}

function inlineDiffGuide(overrides: Record<string, unknown> = {}) {
  return guideFixture({
    status: 'ready',
    coverage_complete: true,
    evidence_state: 'diff_grounded',
    diff_hunks: [
      {
        path: 'src/parser.ts',
        header: '@@ -10,2 +10,2 @@',
        lines: [' const items = readItems();', '-return items;', '+return stableSort(items);'],
      },
    ],
    ...overrides,
  });
}

describe('in-chat review card craft', () => {
  it('uses exact English guide chrome and labelled diff stats instead of colour-only numbers', async () => {
    daemon.data.forgePrs = [pullRequest({ id: 'pr_live_7', number: 42 })];
    await renderLive(
      <ReviewGuideCard
        metadata={{
          pr_id: 'pr_live_7',
          title: 'พอร์ตหน้า LoginScreen.kt เสร็จแล้ว',
          additions: 1200,
          deletions: 34,
          files: 4,
          verdict: 'Verified by Mizu + fresh Sora review',
        }}
      />,
    );

    expect(screen.getByRole('button', { name: '60s review guide' })).toBeTruthy();
    expect(screen.queryByRole('button', { name: /ดู/ })).toBeNull();
    const added = screen.getByText('+1,200 added');
    const removed = screen.getByText('−34 removed');
    expect(added.className).toContain('text-good');
    expect(removed.className).toContain('text-bad');
    expect(screen.getByText('4 files')).toBeTruthy();
    expect(screen.getByText('Verified by Mizu + fresh Sora review')).toBeTruthy();
  });

  it('only points aria-controls at the guide panel while it is open', async () => {
    daemon.data.forgePrs = [pullRequest({ id: 'pr_live_7', number: 42 })];
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => json(inlineDiffGuide()));
    await renderLive(<ReviewGuideCard metadata={{ pr_id: 'pr_live_7', title: 'Parser' }} />);

    const toggle = screen.getByRole('button', { name: '60s review guide' });
    expect(toggle.getAttribute('aria-controls')).toBeNull();
    fireEvent.click(toggle);
    await screen.findByText('A focused parser change.');
    const panelId = toggle.getAttribute('aria-controls');
    expect(panelId && document.getElementById(panelId)).toBeTruthy();
  });

  it('reports a missing guide inline and offers a retry instead of silently showing an empty panel', async () => {
    daemon.data.forgePrs = [pullRequest({ id: 'pr_live_7' })];
    let available = false;
    daemon.on('GET /api/forge/prs/pr_live_7/guide', () => available
      ? json(inlineDiffGuide())
      : json({ error: 'guide missing' }, 404));

    await renderLive(<ReviewGuideCard metadata={{ pr_id: 'pr_live_7', title: 'Retry diff' }} />);
    fireEvent.click(screen.getByRole('button', { name: '60s review guide' }));

    expect((await screen.findByRole('alert')).textContent).toContain('review guide could not be loaded');
    available = true;
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(await screen.findByText('A focused parser change.')).toBeTruthy();
  });
});

describe('pull request decision craft', () => {
  it('warns honestly before approval when risk is high and checks are failing', async () => {
    await renderLive(<PrDecision pr={pullRequest({ risk_level: 'high', checks_state: 'failing' })} />);

    expect(screen.getByText(/High risk and checks are failing/)).toBeTruthy();
    const approve = screen.getByRole('button', { name: 'Approve PR #7' });
    const request = screen.getByRole('button', { name: 'Request changes' });
    expect(approve.className).toContain('min-h-11');
    expect(request.className).toContain('min-h-11');
    expect(approve.compareDocumentPosition(request) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it('does not cry wolf for a low-risk PR with passing checks', async () => {
    await renderLive(<PrDecision pr={pullRequest({ risk_level: 'low', checks_state: 'passing' })} />);
    expect(screen.queryByText(/before approving|safe to merge|not confirmed passing/)).toBeNull();
  });

  it('keeps approval success visual-only so the workspace toast is the single live announcement', async () => {
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => json({ pr_id: 'pr_live_7', decision: 'approve', status: 'approved' }));
    const harness = await renderLive(<PrDecision pr={pullRequest()} />);

    fireEvent.click(screen.getByRole('button', { name: 'Approve PR #7' }));
    expect(await screen.findByText('Approval recorded.')).toBeTruthy();
    expect(screen.queryByRole('status')).toBeNull();
    expect(harness.value().state.notices.at(-1)).toMatchObject({ tone: 'success' });
  });

  it('shows a submitting state and inline failure feedback when approval cannot be recorded', async () => {
    let finish!: (response: Response) => void;
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => new Promise<Response>((resolve) => {
      finish = resolve;
    }));
    await renderLive(<PrDecision pr={pullRequest({ risk_level: 'low', checks_state: 'passing' })} />);

    fireEvent.click(screen.getByRole('button', { name: 'Approve PR #7' }));
    expect(await screen.findByText('Sending review…')).toBeTruthy();
    finish(json({ error: 'forge unavailable' }, 503));

    expect((await screen.findByRole('alert')).textContent).toContain('review was not recorded');
    expect(screen.getByRole('button', { name: 'Approve PR #7' })).toBeTruthy();
  });

  it('returns focus to Request changes when the comment form is cancelled with Escape', async () => {
    await renderLive(<PrDecision pr={pullRequest()} />);
    const request = screen.getByRole('button', { name: 'Request changes' });
    fireEvent.click(request);

    const textarea = screen.getByLabelText(/What should change on #7/);
    expect(document.activeElement).toBe(textarea);
    fireEvent.keyDown(textarea, { key: 'Escape' });

    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Request changes' })));
  });


  it('shows the GitHub toggle on by default and omits post_to_forge for the default path', async () => {
    daemon.data.forgePrs = [pullRequest()];
    await renderLive(<PrDecision pr={daemon.data.forgePrs[0]} />);
    const toggle = screen.getByRole('checkbox', { name: 'Also post to GitHub' });
    expect((toggle as HTMLInputElement).checked).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: 'Approve PR #7' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')).toHaveLength(1));
    expect((daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')[0].body as { post_to_forge?: unknown } | undefined)?.post_to_forge).toBeUndefined();
    expect(await screen.findByText('Posting to GitHub…')).toBeTruthy();
  });

  it('sends post_to_forge false when the owner turns the GitHub toggle off', async () => {
    daemon.data.forgePrs = [pullRequest()];
    await renderLive(<PrDecision pr={daemon.data.forgePrs[0]} />);
    fireEvent.click(screen.getByRole('checkbox', { name: 'Also post to GitHub' }));
    fireEvent.click(screen.getByRole('button', { name: 'Approve PR #7' }));

    await waitFor(() => expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')).toHaveLength(1));
    expect((daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')[0].body as { post_to_forge?: unknown } | undefined)?.post_to_forge).toBe(false);
    expect(await screen.findByText('Saved in OpenSUI only')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Post to GitHub' })).toBeTruthy();
  });

  it('hides the GitHub toggle for non-GitHub pull requests', async () => {
    const pr = pullRequest({ provider: 'gitlab', host: 'gitlab.example' });
    daemon.data.forgePrs = [pr];
    await renderLive(<PrDecision pr={pr} />);
    expect(screen.queryByRole('checkbox', { name: 'Also post to GitHub' })).toBeNull();
  });

  it('hides the GitHub toggle and posting actions for a GitHub Enterprise host', async () => {
    const localOnly = pullRequest({
      provider: 'github',
      host: 'ghe.corp.example',
      owner_review_posting: postingFixture({ status: 'local_only' }),
    });
    daemon.data.forgePrs = [localOnly];
    const first = await renderLive(<PrDecision pr={localOnly} />);
    expect(screen.queryByRole('checkbox', { name: 'Also post to GitHub' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Post to GitHub' })).toBeNull();
    first.view.unmount();

    const failed = pullRequest({
      id: 'pr_ghe_failed',
      provider: 'github',
      host: 'ghe.corp.example',
      owner_review_posting: postingFixture({ status: 'failed', reason: 'unauthorized' }),
    });
    daemon.data.forgePrs = [failed];
    await renderLive(<PrDecision pr={failed} />);
    expect(screen.queryByRole('checkbox', { name: 'Also post to GitHub' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Try again' })).toBeNull();
  });

  it('posts later from local-only state with the current generation', async () => {
    const pr = pullRequest({
      owner_review_posting: postingFixture({ generation: 4, status: 'local_only' }),
    });
    daemon.data.forgePrs = [pr];
    await renderLive(<PrDecision pr={pr} />);

    fireEvent.click(screen.getByRole('button', { name: 'Post to GitHub' }));
    await waitFor(() => expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review/post')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review/post')[0].body).toEqual({ expected_generation: 4 });
    expect(await screen.findByText('Posting to GitHub…')).toBeTruthy();
  });

  it('shows posted, comment-fallback, failure, and no-reviewed-head states honestly', async () => {
    const posted = pullRequest({
      owner_review_posting: postingFixture({
        status: 'posted',
        github_review_html_url: 'https://github.test/review/1',
        posted_event: 'APPROVE',
      }),
    });
    daemon.data.forgePrs = [posted];
    await renderLive(<PrDecision pr={posted} />);
    expect(screen.getByRole('link', { name: 'Posted to GitHub' }).getAttribute('href')).toBe('https://github.test/review/1');

    const comment = pullRequest({
      id: 'pr_comment',
      owner_review_posting: postingFixture({ status: 'posted_as_comment', reason: 'own_pull_request', posted_event: 'COMMENT' }),
    });
    daemon.data.forgePrs = [comment];
    const second = await renderLive(<PrDecision pr={comment} />);
    expect(screen.getByText(/posted as a comment because GitHub does not let you approve or request changes on your own pull request/i)).toBeTruthy();
    expect(screen.getByText(/does not count it as an approval or a blocking review/i)).toBeTruthy();
    second.view.unmount();

    const failed = pullRequest({
      id: 'pr_failed',
      owner_review_posting: postingFixture({ status: 'failed', reason: 'unauthorized' }),
    });
    daemon.data.forgePrs = [failed];
    await renderLive(<PrDecision pr={failed} />);
    expect(screen.getByText(/Not posted to GitHub: GitHub rejected the configured credentials/)).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Try again' })).toBeTruthy();

    const headless = pullRequest({
      id: 'pr_headless',
      owner_review_posting: postingFixture({ status: 'not_posted', reason: 'no_reviewed_head', reviewed_head_sha: null }),
    });
    daemon.data.forgePrs = [headless];
    await renderLive(<PrDecision pr={headless} />);
    expect(screen.getByText("Not posted: this decision isn't tied to a reviewed commit")).toBeTruthy();
  });

  it('updates the posting status line from a live forge_pr_updated websocket event', async () => {
    const pr = pullRequest({
      owner_review_posting: postingFixture({ status: 'pending' }),
    });
    daemon.data.forgePrs = [pr];
    await renderLive(<PrDecision pr={pr} />);
    expect(await screen.findByText('Posting to GitHub…')).toBeTruthy();

    act(() => {
      FakeSocket.latest().emit({
        type: 'forge_pr_updated',
        pr: {
          ...pr,
          owner_review_posting: postingFixture({
            status: 'posted',
            github_review_html_url: 'https://github.test/review/live',
            posted_event: 'APPROVE',
          }),
        },
      });
    });

    expect(await screen.findByRole('link', { name: 'Posted to GitHub' })).toBeTruthy();
  });
});

describe('60-second guide craft', () => {
  it('renders heatmap risk labels in sentence case without CSS capitalization', () => {
    render(<PrGuide guide={inlineDiffGuide({
      risk_heatmap: [{ area: 'parser core', risk: 'medium risk', why: 'ordering affects every parse', files: ['src/parser.ts'] }],
    })} />);

    const chip = screen.getByText('Medium risk');
    expect(chip.className).not.toContain('capitalize');
  });

  it('does not claim citations when a ready guide only has inline diff hunks', () => {
    render(<PrGuide guide={inlineDiffGuide()} />);
    expect(screen.getByText('ready · real git diff')).toBeTruthy();
    expect(screen.queryByText('ready · real git diff + citations')).toBeNull();
  });

  it('shows a paced four-part review path sized to the guide estimate', () => {
    render(<PrGuide guide={inlineDiffGuide()} />);
    expect(screen.getByText('Suggested pace · ~45s')).toBeTruthy();
    expect(screen.getByText('Scan files and risk')).toBeTruthy();
    expect(screen.getByText('Check tests and CI')).toBeTruthy();
    expect(screen.getByText('Inspect risky hunks')).toBeTruthy();
    expect(screen.getByText('Decide')).toBeTruthy();
  });

  it('states missing summary and zero-file coverage honestly instead of rendering blank space', () => {
    render(<PrGuide guide={guideFixture({ summary: '', risk_level: 'unknown', walkthrough_steps: [] })} />);
    expect(screen.getByText(/No decision summary was included/)).toBeTruthy();
    expect(screen.getByText(/names no changed files/)).toBeTruthy();
  });

  it('caps huge diff hunks with an explicit expansion control', () => {
    const lines = Array.from({ length: 120 }, (_, index) => `+line ${index}`);
    render(<PrGuide guide={inlineDiffGuide({
      diff_hunks: [{ path: 'src/huge.ts', header: '@@ -1,1 +1,120 @@', lines }],
    })} />);

    expect(screen.queryByText(/line 119/)).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /Show 60 more lines/ }));
    expect(screen.getByText(/line 119/)).toBeTruthy();
  });

  it('never turns unreported CI counts into zeroes', () => {
    render(<PrGuide guide={inlineDiffGuide({
      verification_proof: {
        commands: [],
        ci_summary: { required_passing: 2 },
        coverage_notes: '',
        visual_evidence: [],
      },
    })} />);

    expect(screen.getByText('2 passing')).toBeTruthy();
    expect(screen.getByText('pending and failed not reported')).toBeTruthy();
    expect(screen.queryByText('0 pending')).toBeNull();
    expect(screen.queryByText('0 failed')).toBeNull();
  });

  it('does not invent a 60-second pace when the estimate is absent or invalid', () => {
    render(<PrGuide guide={guideFixture({ estimated_review_seconds: -4 })} />);

    expect(screen.getByText('review time unknown')).toBeTruthy();
    expect(screen.getByText(/No review-time estimate was included/)).toBeTruthy();
    expect(screen.queryByText(/Suggested pace/)).toBeNull();
  });

  it('parses production guide file notes into status, risk, and measured diff facts', () => {
    const normalized = normalizePrGuide(guideFixture({
      stops: [{
        id: 'stop-1',
        title: 'Inspect parser fallback',
        summary: 'Inspect the parser fallback.',
        files: [{ path: 'src/parser.ts', note: 'high risk parser core; status modified; +2/-1' }],
        excerpts: [],
        notes: [],
        questions: [],
      }],
    }));

    expect(normalized.files[0]).toMatchObject({
      path: 'src/parser.ts',
      risk: 'high',
      status: 'modified',
      additions: 2,
      deletions: 1,
    });
  });
  it('keeps ++ and -- source lines inside a hunk and still reads the next file header', () => {
    const diff = [
      'diff --git a/src/counter.ts b/src/counter.ts',
      '--- a/src/counter.ts',
      '+++ b/src/counter.ts',
      '@@ -1,3 +1,3 @@',
      ' let total = 0;',
      '---oldCounter;',
      '+++newCounter;',
      ' export { total };',
      '\\ No newline at end of file',
      '--- a/src/other.sql',
      '+++ b/src/other.sql',
      '@@ -1 +1 @@',
      '--- an old SQL comment',
      '+-- a new SQL comment',
    ].join('\n');
    const hunks = parseUnifiedDiffHunks(diff);
    expect(hunks.get('src/counter.ts')?.[0].lines).toEqual([
      { kind: 'context', text: 'let total = 0;' },
      { kind: 'remove', text: '--oldCounter;' },
      { kind: 'add', text: '++newCounter;' },
      { kind: 'context', text: 'export { total };' },
      { kind: 'meta', text: '\\ No newline at end of file' },
    ]);
    expect(hunks.get('src/other.sql')?.[0].lines).toEqual([
      { kind: 'remove', text: '-- an old SQL comment' },
      { kind: 'add', text: '-- a new SQL comment' },
    ]);
  });

  it('shows reported zero CI counts and says "no required checks" only when all three are zero', () => {
    const view = render(<PrGuide guide={inlineDiffGuide({ verification_proof: { ci_summary: { required_passing: 0 } } })} />);
    expect(screen.getByText('0 passing')).toBeTruthy();
    expect(screen.getByText('pending and failed not reported')).toBeTruthy();
    view.unmount();

    render(<PrGuide guide={inlineDiffGuide({ verification_proof: { ci_summary: { required_passing: 0, required_pending: 0, required_failed: 0 } } })} />);
    expect(screen.getByText('no required checks')).toBeTruthy();
    expect(screen.queryByText(/not reported/)).toBeNull();
  });

  it('refuses fractional, unsafe and overlong numbers as measured facts', () => {
    const normalized = normalizePrGuide(guideFixture({
      coverage: { changed_files: 2.5, covered_files: 2.5 },
      verification_proof: { ci_summary: { required_passing: 1.5, required_failed: Number.MAX_SAFE_INTEGER + 2 } },
      stops: [{
        id: 'stop-1',
        title: 'Huge note',
        summary: 'A note with an impossible count.',
        files: [{ path: 'src/a.ts', note: `status modified; +${'9'.repeat(400)}/-1` }],
        excerpts: [],
        notes: [],
        questions: [],
      }],
    }));

    expect(normalized.evidence.coverage.changedFiles).toBeNull();
    expect(normalized.evidence.coverage.coveredFiles).toBeNull();
    expect(normalized.verification.ciPassing).toBeNull();
    expect(normalized.verification.ciFailed).toBeNull();
    expect(normalized.files[0].additions).toBeNull();
    expect(normalized.files[0].deletions).toBe(1);
  });

  it('treats a zero review estimate as unknown instead of ~0s', () => {
    render(<PrGuide guide={guideFixture({ estimated_review_seconds: 0 })} />);
    expect(screen.getByText('review time unknown')).toBeTruthy();
    expect(screen.queryByText(/~0s/)).toBeNull();
  });

  it('does not let a placeholder excerpt without a line range make a guide ready', () => {
    const stop = (excerpt: Record<string, unknown>) => ({
      id: 'stop-1', title: 'Cite', summary: 'Cite one range.', files: [{ path: 'x.ts' }], excerpts: [excerpt], notes: [], questions: [],
    });
    const ready = { status: 'ready', coverage_complete: true, evidence_state: 'diff_grounded' };

    const placeholder = normalizePrGuide(guideFixture({ ...ready, stops: [stop({ path: 'x.ts' })] }));
    expect(placeholder.evidence.hasCitations).toBe(false);
    expect(placeholder.evidence.status).toBe('degraded');

    const cited = normalizePrGuide(guideFixture({ ...ready, stops: [stop({ path: 'x.ts', side: 'new', start: 3, end: 5 })] }));
    expect(cited.evidence.hasCitations).toBe(true);
    expect(cited.evidence.status).toBe('ready');

    // Only the guide engine's two diff sides count; a malformed side is not evidence.
    for (const side of ['middle', ' banana', 'both', '']) {
      const odd = normalizePrGuide(guideFixture({ ...ready, stops: [stop({ path: 'x.ts', side, start: 3, end: 5 })] }));
      expect(odd.evidence.hasCitations).toBe(false);
      expect(odd.evidence.status).toBe('degraded');
    }
    const padded = normalizePrGuide(guideFixture({ ...ready, stops: [stop({ path: 'x.ts', side: ' OLD ', start: 3, end: 5 })] }));
    expect(padded.evidence.hasCitations).toBe(true);
    expect(padded.files.find((file) => file.path === 'x.ts')?.citations[0]?.side).toBe('old');
  });
});

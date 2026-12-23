import { fireEvent, render, screen, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import type { AttentionItem, DelegatedTask, TurnCheckpoint } from '../../types/protocol';
import { parseUnifiedDiff } from './diff-parser';
import { WorkspaceInspectorPane, type WorkspaceInspectorThread } from './WorkspaceInspectorPane';

const SAMPLE_DIFF = [
  'diff --git a/src/lib/mobile.ts b/src/lib/mobile.ts',
  'new file mode 100644',
  '--- /dev/null',
  '+++ b/src/lib/mobile.ts',
  '@@ -0,0 +1,3 @@',
  '+export function mobilePlatform() {',
  '+  return "web";',
  '+}',
  'diff --git a/src/app.ts b/src/app.ts',
  'index 1111111..2222222 100644',
  '--- a/src/app.ts',
  '+++ b/src/app.ts',
  '@@ -1,3 +1,3 @@',
  ' const count = 1;',
  '---oldComment',
  '+++newComment',
  ' export { count };',
].join('\n');

const SAMPLE_THREAD: WorkspaceInspectorThread = {
  id: 'thread-1',
  agent_id: 'agent-1',
  project_id: 'proj-1',
  parent_thread_id: null,
  relationship_to_parent: 'root',
  title: 'Workspace Inspector',
  work_state: 'working',
  runtime_instructions_profile: 'orchestrator',
  permission_ceiling: 'ASK_FIRST',
  provider: 'claude',
  model: 'claude-sonnet-5-5',
  reasoning_effort: 'xhigh',
  provider_session_id: null,
  session_epoch: 1,
  repo_path: '/workspace/opensui',
  worktree_path: '/workspace/.worktrees/inspector',
  worktree_branch: 'feat/inspector',
  git_branch: 'feat/workspace-inspector',
  git_head_sha: 'abcdef1234567890fedcba',
  context_tokens_used: 12000,
  context_tokens_limit: 200000,
  last_user_activity_at: '2026-12-20T10:00:00Z',
  last_turn_activity_at: '2026-12-20T10:02:00Z',
  last_background_wakeup_at: null,
  rate_limit_reset_at: null,
  settled_at: null,
  created_at: '2026-12-20T10:00:00Z',
  updated_at: '2026-12-20T10:02:00Z',
};

const SAMPLE_CHECKPOINT: TurnCheckpoint = {
  id: 'cp-2',
  thread_id: 'thread-1',
  turn_seq: 2,
  git_checkpoint_ref: 'refs/opensui/checkpoints/thread-1/2',
  base_sha: '1111111111aaaa',
  tree_sha: '2222222222bbbb',
  changed_files: ['src/lib/mobile.ts', 'src/app.ts', 'README.md'],
  diff_stat: null,
  unified_diff: SAMPLE_DIFF,
  verify_passed: true,
  created_at: '2026-12-20T10:05:00Z',
};

const OLDER_CHECKPOINT: TurnCheckpoint = {
  id: 'cp-1',
  thread_id: 'thread-1',
  turn_seq: 1,
  git_checkpoint_ref: 'refs/opensui/checkpoints/thread-1/1',
  base_sha: '0000000000aaaa',
  tree_sha: '1111111111aaaa',
  changed_files: ['src/index.ts'],
  diff_stat: null,
  unified_diff: null,
  verify_passed: false,
  created_at: '2026-12-20T10:01:00Z',
};

const SAMPLE_TASK: DelegatedTask = {
  id: 'task-1',
  client_request_id: null,
  parent_thread_id: 'thread-1',
  child_thread_id: 'thread-child-1',
  role: 'implementation',
  title: 'Build Capacitor bridge',
  task_prompt: 'Create mobile.ts with strict types.',
  isolation: 'worktree',
  target_paths: ['src/lib/mobile.ts', 'src/lib/mobile.test.ts'],
  verify_command: 'pnpm --dir apps/web-ui test',
  max_retries: 2,
  retry_count: 0,
  output_schema: null,
  provider: 'devin',
  model: 'swe-2-1-medium',
  work_state: 'result_available',
  summary: 'Added runtime detection and URL scheme guards.',
  output_json: { passed: 12, failed: 0, log: 'vitest run passed' },
  delivered_at: '2026-12-20T10:04:00Z',
  created_at: '2026-12-20T10:00:00Z',
  updated_at: '2026-12-20T10:04:00Z',
};

const SAMPLE_ATTENTION: AttentionItem = {
  id: 'att-1',
  agent_id: 'agent-1',
  thread_id: 'thread-1',
  delegated_task_id: 'task-1',
  kind: 'DIFF_APPROVAL',
  title: 'Approve workspace diff',
  summary: 'Ready to inspect two modified files.',
  options: ['Approve', 'Request changes'],
  context: {
    command: 'pnpm typecheck',
    stdout: 'No type errors found',
  },
  resolved_at: null,
  resolution_payload: null,
  created_at: '2026-12-20T10:06:00Z',
};

describe('parseUnifiedDiff', () => {
  it('parses added/modified files and treats +++/--- inside hunk bodies as diff lines', () => {
    const parsed = parseUnifiedDiff(SAMPLE_DIFF);
    expect(parsed).toHaveLength(2);

    expect(parsed[0]).toMatchObject({
      path: 'src/lib/mobile.ts',
      oldPath: null,
      status: 'added',
      additions: 3,
      deletions: 0,
    });

    expect(parsed[1]).toMatchObject({
      path: 'src/app.ts',
      status: 'modified',
      additions: 1,
      deletions: 1,
    });
    expect(parsed[1].hunks[0].lines).toEqual([
      { kind: 'context', text: 'const count = 1;' },
      { kind: 'remove', text: '--oldComment' },
      { kind: 'add', text: '++newComment' },
      { kind: 'context', text: 'export { count };' },
    ]);
  });

  it('handles deleted and renamed files cleanly', () => {
    const diff = [
      'diff --git a/old.txt b/old.txt',
      'deleted file mode 100644',
      '--- a/old.txt',
      '+++ /dev/null',
      '@@ -1 +0,0 @@',
      '-bye',
      'diff --git a/a.ts b/b.ts',
      'rename from a.ts',
      'rename to b.ts',
    ].join('\n');
    const parsed = parseUnifiedDiff(diff);
    expect(parsed[0]).toMatchObject({ path: 'old.txt', status: 'deleted', additions: 0, deletions: 1 });
    expect(parsed[1]).toMatchObject({ path: 'b.ts', oldPath: 'a.ts', status: 'renamed' });
  });
});

describe('WorkspaceInspectorPane', () => {
  it('renders nothing when closed', () => {
    const { container } = render(
      <WorkspaceInspectorPane
        open={false}
        onClose={vi.fn()}
        thread={SAMPLE_THREAD}
        checkpoints={[SAMPLE_CHECKPOINT]}
        delegatedTasks={[SAMPLE_TASK]}
        attentionItems={[SAMPLE_ATTENTION]}
      />,
    );
    expect(container.innerHTML).toBe('');
  });

  it('renders Diff tab with per-file stats, syntax-tinted lines, collapse toggle, filter, and PR guide trigger', () => {
    const onOpenPrGuide = vi.fn();
    const onApproveAttention = vi.fn();

    render(
      <WorkspaceInspectorPane
        open
        onClose={vi.fn()}
        thread={SAMPLE_THREAD}
        checkpoints={[SAMPLE_CHECKPOINT, OLDER_CHECKPOINT]}
        delegatedTasks={[SAMPLE_TASK]}
        attentionItems={[SAMPLE_ATTENTION]}
        onOpenPrGuide={onOpenPrGuide}
        onApproveAttention={onApproveAttention}
      />,
    );

    expect(screen.getByRole('tab', { name: /Diff/i }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByText('Turn 2 checkpoint')).toBeTruthy();
    expect(screen.getByText('+4')).toBeTruthy();
    expect(screen.getAllByText('-1').length).toBeGreaterThanOrEqual(2);

    fireEvent.click(screen.getByRole('button', { name: /60s PR Guide/i }));
    expect(onOpenPrGuide).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole('button', { name: /Approve diff/i }));
    expect(onApproveAttention).toHaveBeenCalledWith(SAMPLE_ATTENTION);

    const mobileSection = document.querySelector('[data-inspector-diff-file="src/lib/mobile.ts"]') as HTMLElement;
    expect(mobileSection).toBeTruthy();
    expect(within(mobileSection).getByText('+export function mobilePlatform() {').getAttribute('data-diff-line')).toBe('add');

    fireEvent.click(screen.getByRole('button', { name: /Collapse all/i }));
    expect(within(mobileSection).queryByText('+export function mobilePlatform() {')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /Expand all/i }));
    expect(within(mobileSection).getByText('+export function mobilePlatform() {')).toBeTruthy();

    fireEvent.change(screen.getByLabelText('Filter diff files'), { target: { value: 'app.ts' } });
    expect(document.querySelector('[data-inspector-diff-file="src/lib/mobile.ts"]')).toBeNull();
    expect(document.querySelector('[data-inspector-diff-file="src/app.ts"]')).toBeTruthy();
  });

  it('falls back to diff evidence from attention item context when checkpoints have no diff', () => {
    const attentionWithDiff: AttentionItem = {
      ...SAMPLE_ATTENTION,
      context: {
        unified_diff: [
          'diff --git a/src/fallback.ts b/src/fallback.ts',
          '--- a/src/fallback.ts',
          '+++ b/src/fallback.ts',
          '@@ -1 +1 @@',
          '-oldLine',
          '+newLine',
        ].join('\n'),
      },
    };

    render(
      <WorkspaceInspectorPane
        open
        onClose={vi.fn()}
        thread={SAMPLE_THREAD}
        checkpoints={[OLDER_CHECKPOINT]}
        delegatedTasks={[]}
        attentionItems={[attentionWithDiff]}
      />,
    );

    expect(screen.getByText('Pending diff approval')).toBeTruthy();
    expect(screen.getByText('src/fallback.ts')).toBeTruthy();
    expect(screen.getByText('+newLine').getAttribute('data-diff-line')).toBe('add');
    expect(screen.getByText('-oldLine').getAttribute('data-diff-line')).toBe('remove');
  });

  it('supports accessible keyboard tab switching (ArrowRight, ArrowLeft, Home, End)', () => {
    render(
      <WorkspaceInspectorPane
        open
        onClose={vi.fn()}
        thread={SAMPLE_THREAD}
        checkpoints={[SAMPLE_CHECKPOINT]}
        delegatedTasks={[SAMPLE_TASK]}
        attentionItems={[SAMPLE_ATTENTION]}
      />,
    );

    const diffTab = screen.getByRole('tab', { name: /Diff/i });
    const filesTab = screen.getByRole('tab', { name: /Files/i });
    const checksTab = screen.getByRole('tab', { name: /Checks/i });

    diffTab.focus();
    fireEvent.keyDown(diffTab, { key: 'ArrowRight' });
    expect(filesTab.getAttribute('aria-selected')).toBe('true');

    fireEvent.keyDown(filesTab, { key: 'End' });
    expect(checksTab.getAttribute('aria-selected')).toBe('true');

    fireEvent.keyDown(checksTab, { key: 'ArrowRight' });
    expect(diffTab.getAttribute('aria-selected')).toBe('true');

    fireEvent.keyDown(diffTab, { key: 'ArrowLeft' });
    expect(checksTab.getAttribute('aria-selected')).toBe('true');

    fireEvent.keyDown(checksTab, { key: 'Home' });
    expect(diffTab.getAttribute('aria-selected')).toBe('true');
  });

  it('displays workspace metadata, extracts touched files, filters them, and shows selected file excerpts', () => {
    render(
      <WorkspaceInspectorPane
        open
        initialTab="files"
        onClose={vi.fn()}
        thread={SAMPLE_THREAD}
        checkpoints={[SAMPLE_CHECKPOINT, OLDER_CHECKPOINT]}
        delegatedTasks={[SAMPLE_TASK]}
        attentionItems={[]}
      />,
    );

    const metadata = screen.getByRole('region', { name: 'Workspace metadata' });
    expect(within(metadata).getByText('/workspace/opensui')).toBeTruthy();
    expect(within(metadata).getByText('/workspace/.worktrees/inspector')).toBeTruthy();
    expect(within(metadata).getByText('feat/workspace-inspector')).toBeTruthy();
    expect(within(metadata).getByText('abcdef1234')).toBeTruthy();

    const list = screen.getByRole('list', { name: 'Touched files' });
    expect(within(list).getByText('src/lib/mobile.ts')).toBeTruthy();
    expect(within(list).getByText('src/lib/mobile.test.ts')).toBeTruthy();
    expect(within(list).getByText('README.md')).toBeTruthy();

    fireEvent.click(within(list).getByRole('button', { name: /src\/lib\/mobile\.test\.ts/i }));
    const excerpt = screen.getByRole('region', { name: 'Selected file excerpt' });
    expect(within(excerpt).getByText(/no inline diff excerpt captured yet/i)).toBeTruthy();

    fireEvent.change(screen.getByLabelText('Search touched files'), { target: { value: 'app.ts' } });
    expect(within(list).queryByText('README.md')).toBeNull();
    expect(within(list).getByText('src/app.ts')).toBeTruthy();
    const updatedExcerpt = screen.getByRole('region', { name: 'Selected file excerpt' });
    expect(within(updatedExcerpt).getByText('+++newComment')).toBeTruthy();
  });

  it('displays delegated tasks, checkpoints timeline, attention approval, and terminal verification output', () => {
    const onApproveAttention = vi.fn();

    render(
      <WorkspaceInspectorPane
        open
        initialTab="checks"
        onClose={vi.fn()}
        thread={SAMPLE_THREAD}
        checkpoints={[OLDER_CHECKPOINT, SAMPLE_CHECKPOINT]}
        delegatedTasks={[SAMPLE_TASK]}
        attentionItems={[SAMPLE_ATTENTION]}
        onApproveAttention={onApproveAttention}
      />,
    );

    const tasksSection = screen.getByRole('region', { name: 'Delegated tasks' });
    expect(within(tasksSection).getByText('Build Capacitor bridge')).toBeTruthy();
    expect(within(tasksSection).getByText('devin')).toBeTruthy();
    expect(within(tasksSection).getByText('swe-2-1-medium')).toBeTruthy();
    expect(within(tasksSection).getByText('Result available')).toBeTruthy();
    expect(within(tasksSection).getByText('src/lib/mobile.test.ts')).toBeTruthy();

    expect(screen.getByText('Turn 2')).toBeTruthy();
    expect(screen.getByText('Turn 1')).toBeTruthy();
    expect(screen.getByText('verified')).toBeTruthy();
    expect(screen.getByText('failed')).toBeTruthy();

    const terminals = Array.from(document.querySelectorAll('pre.terminal-body')).map((el) => el.textContent ?? '');
    expect(terminals.some((text) => text.includes('vitest run passed'))).toBe(true);
    expect(terminals.some((text) => text.includes('No type errors found'))).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: 'Approve' }));
    expect(onApproveAttention).toHaveBeenCalledWith(SAMPLE_ATTENTION);
  });

  it('renders friendly Sui empty states when no diff, files, or checks exist', () => {
    render(
      <WorkspaceInspectorPane
        open
        onClose={vi.fn()}
        thread={null}
        checkpoints={[]}
        delegatedTasks={[]}
        attentionItems={[]}
      />,
    );

    expect(screen.getByText('No diff captured yet')).toBeTruthy();

    fireEvent.click(screen.getByRole('tab', { name: /Files/i }));
    expect(screen.getByText('No touched files yet')).toBeTruthy();

    fireEvent.click(screen.getByRole('tab', { name: /Checks/i }));
    expect(screen.getByText('All quiet on the water')).toBeTruthy();
  });

  it('dismisses on Escape key and mobile backdrop click', () => {
    const onClose = vi.fn();
    render(
      <WorkspaceInspectorPane
        open
        onClose={onClose}
        thread={SAMPLE_THREAD}
        checkpoints={[]}
        delegatedTasks={[]}
        attentionItems={[]}
      />,
    );

    fireEvent.keyDown(window, { key: 'Escape' });
    expect(onClose).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole('button', { name: 'Close workspace inspector backdrop' }));
    expect(onClose).toHaveBeenCalledTimes(2);
  });

  it('renders untrusted HTML payloads strictly as safe plain text without injecting elements', () => {
    const xssPayload = '<script>window.__xss=1</script><img src="x" onerror="window.__xss=2" />';
    const xssDiff = [
      'diff --git a/src/xss.ts b/src/xss.ts',
      '--- a/src/xss.ts',
      '+++ b/src/xss.ts',
      '@@ -1 +1 @@',
      `-${xssPayload}`,
      `+${xssPayload}`,
    ].join('\n');

    const { container } = render(
      <WorkspaceInspectorPane
        open
        onClose={vi.fn()}
        thread={SAMPLE_THREAD}
        checkpoints={[{ ...SAMPLE_CHECKPOINT, unified_diff: xssDiff, changed_files: ['src/xss.ts'] }]}
        delegatedTasks={[{ ...SAMPLE_TASK, summary: xssPayload, output_json: xssPayload }]}
        attentionItems={[{ ...SAMPLE_ATTENTION, summary: xssPayload, context: { output: xssPayload } }]}
      />,
    );

    expect(container.querySelector('script')).toBeNull();
    expect(container.querySelector('img')).toBeNull();
    expect(screen.getByText(`+${xssPayload}`)).toBeTruthy();

    fireEvent.click(screen.getByRole('tab', { name: /Checks/i }));
    expect(container.querySelector('script')).toBeNull();
    expect(container.querySelector('img')).toBeNull();
    const terminalTexts = Array.from(container.querySelectorAll('pre.terminal-body')).map((el) => el.textContent ?? '');
    expect(terminalTexts.filter((text) => text.includes(xssPayload)).length).toBe(2);
  });
});

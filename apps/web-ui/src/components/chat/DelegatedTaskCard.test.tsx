import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import type { DelegatedTask } from '../../types/protocol';
import { DelegatedTaskCard, sentenceLabel } from './DelegatedTaskCard';
import { agent, installFakeDaemon, message, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';

let daemon: FakeDaemon;
beforeEach(() => {
  daemon = installFakeDaemon();
});

function task(overrides: Partial<DelegatedTask> = {}): DelegatedTask {
  return {
    id: 'task_live',
    client_request_id: 'req_live',
    parent_thread_id: 'live_thread',
    child_thread_id: 'child_thread',
    role: 'implementation',
    title: 'Implement a very long authentication parity slice without clipping the worker title',
    task_prompt: 'Implement the slice and verify it.',
    isolation: 'worktree',
    target_paths: ['feature/auth/LoginScreen.kt', 'feature/auth/LoginViewModel.kt', 'feature/auth/averyverylongpaththatmustwrap/AuthRepositoryImplementation.kt'],
    verify_command: './gradlew testDebugUnitTest',
    max_retries: 3,
    retry_count: 1,
    output_schema: null,
    provider: 'claude-code',
    model: 'claude-sonnet-5-5',
    work_state: 'working',
    summary: null,
    output_json: null,
    delivered_at: null,
    created_at: '2026-11-28T10:00:00.000Z',
    updated_at: '2026-11-28T10:01:00.000Z',
    ...overrides,
  };
}

async function renderCard(item = task()) {
  const harness = renderWithWorkspace(<DelegatedTaskCard task={item} parentAgent={agent()} />);
  await harness.ready('live');
  return harness;
}

describe('delegated worker card craft', () => {
  it('uses prose for provider metadata and reserves monospace for models and paths', async () => {
    const { container } = (await renderCard()).view;
    const provider = screen.getByText('Claude Code');
    expect(provider.closest('code')).toBeNull();
    expect(container.querySelector('code.delegation-model')?.textContent).toBe('claude-sonnet-5-5');
    expect(container.querySelector('code.delegation-path')?.textContent).toBe('feature/auth/LoginScreen.kt');
    expect(screen.getByText('Working')).toBeTruthy();
    expect(screen.getByText('+1 more')).toBeTruthy();
  });

  it('expands to complete facts, wraps all target paths, and loads transcript state', async () => {
    daemon.data.messages.child_thread = [message({ id: 'child_msg', thread_id: 'child_thread', content: 'Worker evidence line' })];
    await renderCard();
    fireEvent.click(screen.getByRole('button', { name: /Show details for Implement/ }));
    expect(await screen.findByText('Worker evidence line')).toBeTruthy();
    expect(screen.getByText('feature/auth/averyverylongpaththatmustwrap/AuthRepositoryImplementation.kt')).toBeTruthy();
    const facts = screen.getByText('Target paths').closest('.delegation-paths-fact');
    expect(facts).toBeTruthy();
    expect(screen.getByText('1/3')).toBeTruthy();
    expect(screen.getByText('Rin')).toBeTruthy();
  });

  it('closes steer with Escape and returns focus to the steer button', async () => {
    await renderCard();
    const steer = screen.getByRole('button', { name: 'Steer' });
    fireEvent.click(steer);
    fireEvent.keyDown(screen.getByLabelText(/Steer note for/), { key: 'Escape' });
    await waitFor(() => expect(document.activeElement).toBe(steer));
  });

  it('formats machine labels as sentence case', () => {
    expect(sentenceLabel('rate_limit_waiting')).toBe('Rate limit waiting');
    render(<></>);
    expect(within(document.body).queryByText('rate_limit_waiting')).toBeNull();
  });
});

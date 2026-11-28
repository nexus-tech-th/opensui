import { act, fireEvent, screen } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { useWorkspace } from '../../state/workspace';
import { installFakeDaemon, renderWithWorkspace, thread, type FakeDaemon } from '../../test/fake-daemon';
import { Composer } from './Composer';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

function ConditionalComposer() {
  const { state } = useWorkspace();
  return state.activeView === 'home' ? <Composer /> : null;
}

const input = () => screen.getByLabelText('Message') as HTMLTextAreaElement;

describe('per-thread composer drafts', () => {
  it('isolates drafts by thread and preserves them across view navigation', async () => {
    daemon.data.threads.push(thread({ id: 'thread_b', title: 'Thread B' }));
    const harness = renderWithWorkspace(<ConditionalComposer />);
    await harness.ready('live');

    fireEvent.change(input(), { target: { value: 'draft for A' } });
    await act(async () => harness.value().selectThread('thread_b'));
    expect(input().value).toBe('');
    fireEvent.change(input(), { target: { value: 'draft for B' } });

    await act(async () => harness.value().selectThread('live_thread'));
    expect(input().value).toBe('draft for A');

    await act(async () => harness.value().setActiveView('quota'));
    expect(screen.queryByLabelText('Message')).toBeNull();
    await act(async () => harness.value().setActiveView('home'));
    expect(input().value).toBe('draft for A');
    await act(async () => harness.value().selectThread('thread_b'));
    expect(input().value).toBe('draft for B');
  });
});

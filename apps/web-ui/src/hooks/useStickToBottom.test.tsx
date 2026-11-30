import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { useStickToBottom } from './useStickToBottom';

describe('stick-to-bottom jump affordance state', () => {
  const geometry = { scrollHeight: 1_000, clientHeight: 400, scrollTop: 600 };
  const scrollTo = vi.fn();

  function Harness({ ids, revision = ids.join() }: { ids: string[]; revision?: string }) {
    const { ref, unseen, unseenActivity, awayFromBottom, onScroll } = useStickToBottom({ conversationKey: 'chat', messageIds: ids, revision, outgoing: 0 });
    return (
      <>
        <div data-testid="scroller" ref={(element) => {
          ref.current = element;
          if (!element) return;
          for (const key of ['scrollHeight', 'clientHeight', 'scrollTop'] as const) Object.defineProperty(element, key, { configurable: true, get: () => geometry[key] });
          element.scrollTo = scrollTo as typeof element.scrollTo;
        }} onScroll={onScroll} />
        <output>{`${awayFromBottom}:${unseen}:${unseenActivity}`}</output>
      </>
    );
  }

  it('reports that a scrolled-up reader needs a jump control even before new mail arrives', () => {
    geometry.scrollTop = 100;
    render(<Harness ids={['1']} />);
    fireEvent.scroll(screen.getByTestId('scroller'));
    expect(screen.getByRole('status').textContent).toBe('true:0:false');
  });

  it('marks same-message streaming growth as activity without inventing a message count', () => {
    geometry.scrollTop = 100;
    const view = render(<Harness ids={['1']} />);
    fireEvent.scroll(screen.getByTestId('scroller'));
    view.rerender(<Harness ids={['1']} revision="1:20" />);
    expect(screen.getByRole('status').textContent).toBe('true:0:true');
  });
});

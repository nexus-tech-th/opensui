import { fireEvent, render, screen } from '@testing-library/react';
import { useRef } from 'react';
import { describe, expect, it, vi } from 'vitest';
import { useDialogFocus } from './useDialogFocus';
import { useDismissable } from './useDismissable';

function Popover({ onDismiss }: { onDismiss: () => void }) {
  const ref = useRef<HTMLDivElement>(null);
  useDismissable(true, onDismiss, ref);
  return <div ref={ref}>popover body</div>;
}

function TopDialog() {
  const ref = useRef<HTMLDivElement>(null);
  useDialogFocus(true, () => undefined, ref);
  return <div ref={ref} role="dialog" aria-label="Top dialog"><button type="button">Inside top dialog</button></div>;
}

describe('layer-aware outside dismissal', () => {
  it('dismisses on an outside press when it is the top layer', () => {
    const onDismiss = vi.fn();
    render(<><Popover onDismiss={onDismiss} /><button type="button">Elsewhere</button></>);
    fireEvent.pointerDown(screen.getByRole('button', { name: 'Elsewhere' }));
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it('ignores presses inside a dialog opened above it', () => {
    const onDismiss = vi.fn();
    render(<><Popover onDismiss={onDismiss} /><TopDialog /></>);
    fireEvent.pointerDown(screen.getByRole('button', { name: 'Inside top dialog' }));
    expect(onDismiss).not.toHaveBeenCalled();
  });
});

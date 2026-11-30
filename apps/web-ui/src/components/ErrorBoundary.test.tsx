import { fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { ErrorBoundary } from './ErrorBoundary';

let explode = false;
function Bomb({ secret }: { secret?: string }) {
  if (explode) throw new Error(secret ? `render failed ${secret}` : 'render failed');
  return <div>panel healthy</div>;
}

describe('ErrorBoundary', () => {
  it('catches a render error, sanitizes the visible summary, and recovers only its panel', async () => {
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    explode = true;
    const secret = 'abcdef1234567890abcdef1234567890';
    render(
      <div>
        <ErrorBoundary label="Chat"><Bomb secret={secret} /></ErrorBoundary>
        <div>outside survives</div>
      </div>,
    );

    expect(screen.getByRole('alert')).toBeTruthy();
    expect(screen.getByText('outside survives')).toBeTruthy();
    expect(screen.getByText('Reload panel')).toBeTruthy();
    expect(document.body.textContent).not.toContain(secret);

    explode = false;
    fireEvent.click(screen.getByText('Reload panel'));
    expect(await screen.findByText('panel healthy')).toBeTruthy();
    consoleError.mockRestore();
  });

  it('copies a sanitized error summary when clipboard support exists', async () => {
    explode = true;
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    render(<ErrorBoundary label="Quota"><Bomb secret="abcdef1234567890abcdef1234567890" /></ErrorBoundary>);
    fireEvent.click(screen.getByText('Copy error summary'));
    expect(writeText).toHaveBeenCalledOnce();
    expect(writeText.mock.calls[0][0]).toContain('Quota');
    expect(writeText.mock.calls[0][0]).not.toContain('abcdef1234567890abcdef1234567890');
    consoleError.mockRestore();
  });

  it('sanitizes authorization/api-key labels and base64-shaped secrets', () => {
    explode = true;
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const secret = 'abcDEF123+/abcDEF123+/abcDEF123+/';
    render(<ErrorBoundary label="Chat"><Bomb secret={`authorization: Bearer ${secret}`} /></ErrorBoundary>);
    expect(document.body.textContent).not.toContain(secret);
    expect(document.body.textContent).not.toContain('Bearer abc');
    consoleError.mockRestore();
    explode = false;
  });


  it('sanitizes spaced, JSON-formatted api-key labels, and short bearer credentials', () => {
    explode = true;
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    render(<ErrorBoundary label="Chat"><Bomb secret={'"apiKey":"xy" authorization: Bearer abc'} /></ErrorBoundary>);
    expect(document.body.textContent).not.toContain('xy');
    expect(document.body.textContent).not.toContain('abc');
    expect(document.body.textContent).not.toContain('Bearer');
    consoleError.mockRestore();
    explode = false;
  });

});

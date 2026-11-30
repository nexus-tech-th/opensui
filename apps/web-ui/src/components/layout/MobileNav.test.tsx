import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { CommandPalette } from '../CommandPalette';
import { installFakeDaemon, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { MobileNav } from './MobileNav';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

describe('MobileNav', () => {
  it('moves focus into More for keyboard activation and supports menu arrow keys', async () => {
    const harness = renderWithWorkspace(<MobileNav />);
    await harness.ready('live');
    const more = screen.getByRole('button', { name: 'More' });
    more.focus();
    fireEvent.click(more);

    const menu = await screen.findByRole('menu', { name: 'More navigation' });
    const apps = within(menu).getByRole('menuitem', { name: 'Apps' });
    const quota = within(menu).getByRole('menuitem', { name: 'Quota' });
    await waitFor(() => expect(document.activeElement).toBe(apps));

    fireEvent.keyDown(menu, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(quota);
    fireEvent.keyDown(menu, { key: 'End' });
    expect(document.activeElement).toBe(within(menu).getByRole('menuitem', { name: /Search or command/ }));
    fireEvent.keyDown(menu, { key: 'Home' });
    expect(document.activeElement).toBe(apps);

    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('menu', { name: 'More navigation' })).toBeNull();
    expect(document.activeElement).toBe(more);
  });

  it('does not force a focus ring into More after a pointer activation, and the scrim swallows outside taps', async () => {
    const harness = renderWithWorkspace(<MobileNav />);
    await harness.ready('live');
    fireEvent.click(screen.getByRole('button', { name: 'More' }), { detail: 1 });

    const menu = await screen.findByRole('menu', { name: 'More navigation' });
    expect(document.activeElement).not.toBe(within(menu).getByRole('menuitem', { name: 'Apps' }));

    fireEvent.pointerDown(screen.getByTestId('mobile-more-scrim'));
    await waitFor(() => expect(screen.queryByRole('menu', { name: 'More navigation' })).toBeNull());
  });

  it('opens Search or command and returns focus to More when the palette closes', async () => {
    const harness = renderWithWorkspace(<><MobileNav /><CommandPalette /></>);
    await harness.ready('live');
    const more = screen.getByRole('button', { name: 'More' });
    fireEvent.click(more);
    fireEvent.click(await screen.findByRole('menuitem', { name: /Search or command/ }));

    expect(await screen.findByRole('dialog', { name: 'Command palette' })).toBeTruthy();
    fireEvent.keyDown(window, { key: 'Escape' });
    await waitFor(() => expect(document.activeElement).toBe(more));
  });
});

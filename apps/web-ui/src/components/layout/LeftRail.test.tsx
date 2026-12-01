import { fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { CommandPalette } from '../CommandPalette';
import { installFakeDaemon, attention, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { LeftRail, NAV_ITEMS } from './LeftRail';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

describe('LeftRail', () => {
  it('gives every destination an accessible name and tooltip, and caps large waiting badges', async () => {
    daemon.data.attention = Array.from({ length: 120 }, (_, index) => attention({ id: `attention-${index}` }));
    const harness = renderWithWorkspace(<LeftRail />);
    await harness.ready('live');

    for (const item of NAV_ITEMS) {
      const accessibleName = item.key === 'attention' ? 'Needs You (120 waiting)' : item.label;
      const button = screen.getByRole('button', { name: accessibleName });
      expect(within(button).getByText(item.label)).toBeTruthy();
    }
    const attentionButton = screen.getByRole('button', { name: 'Needs You (120 waiting)' });
    expect(within(attentionButton).getByText('99+')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Search or command' }).getAttribute('aria-keyshortcuts')).toBe('Control+K Meta+K');
    expect(screen.getByRole('button', { name: 'Switch to dark theme' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Theme and backdrop switcher' })).toBeTruthy();
  });

  it('moves keyboard focus into the appearance popover, supports radio arrow keys, and Escape returns focus', async () => {
    const harness = renderWithWorkspace(<LeftRail />);
    await harness.ready('live');
    const trigger = screen.getByRole('button', { name: 'Theme and backdrop switcher' });
    trigger.focus();
    fireEvent.click(trigger);

    const dialog = await screen.findByRole('dialog', { name: 'Theme and water backdrop' });
    const pureMist = within(dialog).getByRole('radio', { name: /Pure Mist/ });
    const obsidian = within(dialog).getByRole('radio', { name: /Obsidian Aqua/ });
    await waitFor(() => expect(document.activeElement).toBe(pureMist));
    expect(pureMist.getAttribute('aria-checked')).toBe('true');

    fireEvent.keyDown(dialog, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(obsidian);
    fireEvent.click(obsidian);
    expect(harness.value().state.theme).toBe('onsen');

    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Theme and water backdrop' })).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  it('closes the appearance popover when the command palette takes the top layer', async () => {
    const harness = renderWithWorkspace(<><LeftRail /><CommandPalette /></>);
    await harness.ready('live');
    fireEvent.click(screen.getByRole('button', { name: 'Theme and backdrop switcher' }));
    expect(await screen.findByRole('dialog', { name: 'Theme and water backdrop' })).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: 'Search or command' }));
    expect(await screen.findByRole('dialog', { name: 'Command palette' })).toBeTruthy();
    expect(screen.queryByRole('dialog', { name: 'Theme and water backdrop' })).toBeNull();
  });

  it('offers a skip-to-content link that moves focus to the main landmark', async () => {
    const harness = renderWithWorkspace(<><LeftRail /><main><button type="button">Inside content</button></main></>);
    await harness.ready('live');
    const main = document.querySelector('main');
    expect(main?.id).toBe('main-content');

    fireEvent.click(screen.getByRole('link', { name: 'Skip to content' }));
    expect(document.activeElement).toBe(main);
  });
});

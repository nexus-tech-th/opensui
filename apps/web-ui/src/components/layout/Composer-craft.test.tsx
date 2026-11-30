import { act, fireEvent, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { agent, installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { Composer } from './Composer';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

async function renderLive() {
  const harness = renderWithWorkspace(<Composer />);
  await harness.ready('live');
  return harness;
}

const input = () => screen.getByRole('textbox', { name: 'Message' }) as HTMLTextAreaElement;

describe('composer craft states', () => {
  it('uses short English placeholder copy', async () => {
    await renderLive();
    expect(input().placeholder).toBe('Message Rin, or @mention…');
    expect(input().placeholder).not.toMatch(/[\u0e00-\u0e7f]/);
  });

  it('does not send with Ctrl+Enter while IME composition is active', async () => {
    await renderLive();
    fireEvent.change(input(), { target: { value: 'ค่อยๆ ตรวจก่อน' } });
    fireEvent.keyDown(input(), { key: 'Enter', ctrlKey: true, isComposing: true });
    expect(daemon.callsTo('POST', '/api/threads/live_thread/messages')).toHaveLength(0);

    await act(async () => {
      fireEvent.keyDown(input(), { key: 'Enter', ctrlKey: true, isComposing: false });
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads/live_thread/messages')).toHaveLength(1));
  });

  it('inserts a picked mention at the remembered caret instead of always appending', async () => {
    daemon.data.agents = [agent(), agent({ id: 'second', name: 'Mei' })];
    await renderLive();
    fireEvent.change(input(), { target: { value: 'hello world' } });
    input().setSelectionRange(6, 6);
    fireEvent.select(input());

    fireEvent.click(screen.getByRole('button', { name: 'Mention a droplet' }));
    fireEvent.keyDown(screen.getByRole('listbox', { name: 'Droplet choices' }), { key: 'Enter' });
    await waitFor(() => expect(input().value).toBe('hello @Rin world'));
  });

  it('keeps long mention names inside the option and exposes the full label as a tooltip', async () => {
    const longName = 'A very very long droplet name that would otherwise overflow the mention menu';
    daemon.data.agents = [agent({ id: 'long', name: longName, role_title: 'Cross-provider verification specialist' })];
    await renderLive();
    fireEvent.click(screen.getByRole('button', { name: 'Mention a droplet' }));
    const option = screen.getByRole('option', { name: new RegExp(longName.slice(0, 24)) });
    expect(option.title).toBe(`@${longName} — Cross-provider verification specialist`);
    expect(option.querySelector('.truncate')).toBeTruthy();
    expect((option.querySelector('span') as HTMLSpanElement).style.background).not.toBe('');
  });

  it('supports arrow-key navigation and Escape in the message mode menu', async () => {
    await renderLive();
    const trigger = screen.getByRole('button', { name: 'Message mode: Queue' });
    fireEvent.click(trigger);
    const menu = screen.getByRole('menu', { name: 'Message mode' });
    expect(document.activeElement).toBe(screen.getByRole('menuitemradio', { name: /Queue/ }));

    fireEvent.keyDown(menu, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(screen.getByRole('menuitemradio', { name: /Steer/ }));
    fireEvent.keyDown(menu, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(screen.getByRole('menuitemradio', { name: /Restart/ }));
    fireEvent.keyDown(menu, { key: 'Home' });
    expect(document.activeElement).toBe(screen.getByRole('menuitemradio', { name: /Queue/ }));

    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('menu', { name: 'Message mode' })).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  it('closes the mode menu on Tab and keeps its items out of the tab order', async () => {
    await renderLive();
    fireEvent.click(screen.getByRole('button', { name: 'Message mode: Queue' }));
    const menu = screen.getByRole('menu', { name: 'Message mode' });
    for (const item of screen.getAllByRole('menuitemradio')) expect(item.tabIndex).toBe(-1);

    fireEvent.keyDown(menu, { key: 'Tab' });
    expect(screen.queryByRole('menu', { name: 'Message mode' })).toBeNull();
  });

  it('hands focus back to the row Edit button when a queued edit is closed', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<Composer />);
    await harness.ready('demo');
    fireEvent.click(await screen.findByRole('button', { name: /Queued \(1\)/ }));

    fireEvent.click(screen.getByRole('button', { name: 'Edit queued message 1' }));
    fireEvent.keyDown(screen.getByRole('textbox', { name: 'Edit queued message 1' }), { key: 'Escape' });
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Edit queued message 1' })));

    fireEvent.click(screen.getByRole('button', { name: 'Edit queued message 1' }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel edit' }));
    await waitFor(() => expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Edit queued message 1' })));
  });

  it('keeps demo queue edits local instead of resurrecting the sample on refresh', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<Composer />);
    await harness.ready('demo');
    fireEvent.click(await screen.findByRole('button', { name: /Queued \(1\)/ }));
    expect(screen.getByText(/Demo queued note/)).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Cancel queued message 1' }));
    });
    expect(screen.getByText(/Nothing is waiting in the queue/)).toBeTruthy();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    });
    expect(screen.queryByText(/Demo queued note/)).toBeNull();
    expect(screen.getByText(/Nothing is waiting in the queue/)).toBeTruthy();
  });

  it('does not claim the queue is empty while the queue load is failing', async () => {
    daemon.on('GET /api/threads/live_thread/queue', () => json({ error: 'queue store busy' }, 503));
    await renderLive();
    fireEvent.click(await screen.findByRole('button', { name: /Queue unavailable/ }));
    expect(await screen.findByText(/Queue refresh is unavailable/)).toBeTruthy();
    expect(screen.queryByText(/Nothing is waiting in the queue/)).toBeNull();
  });

  it('explains an empty Send and honestly labels demo sending', async () => {
    daemon.setOffline(true);
    const harness = renderWithWorkspace(<Composer />);
    await harness.ready('demo');
    const send = screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement;
    expect(send.disabled).toBe(true);
    expect(send.title).toBe('Write a message before sending');

    fireEvent.change(input(), { target: { value: 'hello demo' } });
    expect(send.disabled).toBe(false);
    expect(send.title).toBe('Send a demo message (Ctrl/Cmd+Enter)');
    await act(async () => {
      fireEvent.click(send);
    });
    expect(input().value).toBe('');
    const threadId = harness.value().state.selectedThreadId;
    expect(threadId ? harness.value().state.messagesByThread[threadId]?.some((item) => item.role === 'user' && item.content === 'hello demo') : false).toBe(true);
  });
});

/** What the viewer actually sees and can click, against a live (fake) daemon. */
import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import App from '../App';
import { ChatHeader } from '../components/layout/ChatHeader';
import { ChatStream } from '../components/layout/ChatStream';
import { Composer, VOICE_UNAVAILABLE } from '../components/layout/Composer';
import { Sidebar } from '../components/layout/Sidebar';
import { ConnectView, DEFAULT_DEVICE_NAME } from '../features/connect/ConnectView';
import { DropletStudio } from '../features/droplet-studio/DropletStudio';
import { MissionsView, PlaybooksView } from '../features/missions/MissionsView';
import { NeedsYouInbox } from '../features/needs-you-inbox/NeedsYouInbox';
import { QuotaDashboard } from '../features/quota-dashboard/QuotaDashboard';
import { SettingsView } from '../features/settings/SettingsView';
import { render } from '@testing-library/react';
import {
  agent,
  attention,
  installFakeDaemon,
  json,
  message,
  mission,
  renderWithWorkspace,
  text,
  thread,
  type FakeDaemon,
} from './fake-daemon';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
  daemon.establishSession();
});

async function renderLive(ui: React.ReactNode) {
  const harness = renderWithWorkspace(ui);
  await harness.ready('live');
  return harness;
}

function reviewMessage(metadata: Record<string, unknown>) {
  return message({ id: 'card', content: 'Ready for review.', metadata: { ui_card: 'review_guide', title: 'Retry diff', ...metadata } });
}

describe('in-chat review card binding', () => {
  it('offers no approval at all without an explicit id, even with an open DIFF_APPROVAL elsewhere', async () => {
    daemon.data.messages = { live_thread: [reviewMessage({})] };
    await renderLive(<ChatStream />);
    await screen.findByText('Retry diff');
    expect(screen.queryByRole('button', { name: /approve/i })).toBeNull();
    expect(screen.getByText(/Not linked to a specific approval/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: /60s review guide/ }));
    expect(screen.getByText(/No verification evidence is attached/)).toBeTruthy();
    expect(document.body.textContent).not.toMatch(/42\/42|biometric|hidden checkpoint/);
  });

  it('approves exactly the attention item named by attention_id', async () => {
    daemon.data.attention = [attention({ id: 'att_first' }), attention({ id: 'att_bound', title: 'The bound one' })];
    daemon.data.messages = { live_thread: [reviewMessage({ attention_id: 'att_bound' })] };
    daemon.on('POST /api/attention/att_bound/resolve', () => json({ resolved: true, attention_id: 'att_bound' }));
    await renderLive(<ChatStream />);
    await act(async () => {
      fireEvent.click(await screen.findByRole('button', { name: 'Approve' }));
    });
    expect(daemon.calls.filter((call) => call.path.endsWith('/resolve')).map((call) => call.path)).toEqual(['/api/attention/att_bound/resolve']);
  });

  it('approves a PR named by pr_id through the forge review endpoint', async () => {
    daemon.data.messages = { live_thread: [reviewMessage({ pr_id: 'pr_live_7' })] };
    daemon.on('POST /api/forge/prs/pr_live_7/review', () => {
      daemon.data.forgePrs = daemon.data.forgePrs.map((pr) => pr.id === 'pr_live_7'
        ? { ...pr, owner_review_decision: 'approved', owner_reviewed_head_sha: 'head-live-7', owner_reviewed_at: '2026-11-28T10:00:00.000Z' }
        : pr);
      return json({
        pr_id: 'pr_live_7',
        decision: 'approve',
        status: 'approved',
        owner_review_decision: 'approved',
        owner_reviewed_head_sha: 'head-live-7',
        owner_reviewed_at: '2026-11-28T10:00:00.000Z',
      });
    });
    await renderLive(<ChatStream />);
    await act(async () => {
      fireEvent.click(await screen.findByRole('button', { name: 'Approve PR #7' }));
    });
    expect(daemon.callsTo('POST', '/api/forge/prs/pr_live_7/review')).toHaveLength(1);
    expect(daemon.calls.filter((call) => call.path.endsWith('/resolve'))).toEqual([]);
    expect(screen.getByText('PR #7 is already approved.')).toBeTruthy();
  });

  it('does not fall back to another approval when the named one is gone', async () => {
    daemon.data.messages = { live_thread: [reviewMessage({ attention_id: 'att_vanished' })] };
    await renderLive(<ChatStream />);
    await screen.findByText('The linked request is no longer open.');
    expect(screen.queryByRole('button', { name: /approve/i })).toBeNull();
  });
});

describe('chat honesty', () => {
  it('shows the live first-run facts instead of hardcoded trust claims', async () => {
    daemon.data.messages = { live_thread: [] };
    await renderLive(<><ChatHeader /><ChatStream /></>);
    await screen.findByText('Rin is ready to chat');
    expect(screen.getByText('/home/dev/code/service-api')).toBeTruthy();
    expect(screen.getByText('Claude Code — CLI detected')).toBeTruthy();
    expect(screen.getAllByText('Host sandbox: Tier 1').length).toBeGreaterThan(0);
    expect(screen.getByText('Access: Ask first')).toBeTruthy();
    expect(document.body.textContent).not.toMatch(/sandbox-first trust enabled|Sandbox: server default/);
  });

  it('does not call a chat empty when its history failed to load', async () => {
    daemon.on('GET /api/threads/live_thread/messages', () => text('history unavailable', 500));
    await renderLive(<ChatStream />);
    await screen.findByText('Couldn’t load this chat');
    expect(screen.queryByText(/is ready to chat/)).toBeNull();
    daemon.restore('GET /api/threads/live_thread/messages');
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /retry/i }));
    });
    await screen.findByText('Hello from the daemon.');
  });

  it('never presents a system-authored user message as “You”', async () => {
    daemon.data.messages = { live_thread: [message({ role: 'user', created_by: 'routine', content: 'Wake up and check CI.' })] };
    await renderLive(<ChatStream />);
    await screen.findByText('Wake up and check CI.');
    expect(screen.queryByText('You')).toBeNull();
    expect(screen.getByText('Routine input')).toBeTruthy();
    expect(screen.queryByText(/not you/)).toBeNull();
  });

  it('shows the delegated task’s real provider and model, and steers with an inline bar', async () => {
    daemon.data.delegations = {
      live_thread: [
        {
          id: 'task_1', client_request_id: null, parent_thread_id: 'live_thread', child_thread_id: 'child_1', role: 'review',
          title: 'Ask codex nicely', task_prompt: 'x', isolation: 'worktree', target_paths: [], verify_command: null, max_retries: 1,
          retry_count: 0, output_schema: null, provider: 'gemini', model: 'gemini-2.5-pro', work_state: 'working', summary: null,
          output_json: null, delivered_at: null, created_at: '2026-11-28T10:00:00.000Z', updated_at: '2026-11-28T10:00:00.000Z',
        },
      ],
    };
    daemon.on('POST /api/threads/child_1/messages', () => json(message({ thread_id: 'child_1' })));
    window.prompt = () => {
      throw new Error('window.prompt must not be used');
    };
    await renderLive(<ChatStream />);
    await screen.findByText('Gemini CLI');
    expect(screen.getByText('gemini-2.5-pro')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Steer' }));
    fireEvent.change(screen.getByLabelText('Steer note for Ask codex nicely'), { target: { value: 'tests first' } });
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /send steer/i }));
    });
    expect(daemon.callsTo('POST', '/api/threads/child_1/messages')[0].body).toEqual({ content: 'tests first', mode: 'steer', fresh_context: false });
  });

  it('labels only the first root thread “Main chat”', async () => {
    daemon.data.threads = [
      thread(),
      thread({ id: 'second_root', title: 'Release notes', created_at: '2026-11-28T10:01:00.000Z' }),
      thread({ id: 'fork_1', title: 'Side quest', relationship_to_parent: 'fork', parent_thread_id: 'live_thread', created_at: '2026-11-28T10:02:00.000Z' }),
    ];
    await renderLive(<ChatHeader />);
    const tabs = within(screen.getByRole('tablist', { name: 'Rin threads' })).getAllByRole('tab').map((tab) => tab.textContent);
    expect(tabs).toEqual(['Main chat', 'Release notes', 'Side quest']);
  });
});

describe('composer', () => {
  it('disables the mic with an honest tooltip and never invents speech', async () => {
    await renderLive(<Composer />);
    const mic = screen.getByRole('button', { name: VOICE_UNAVAILABLE }) as HTMLButtonElement;
    expect(mic.disabled).toBe(true);
    expect(mic.parentElement?.getAttribute('title')).toBe(VOICE_UNAVAILABLE);
    fireEvent.click(mic);
    expect((screen.getByRole('textbox', { name: 'Message' }) as HTMLTextAreaElement).value).toBe('');
  });

  it('keeps Send usable while a turn is in flight and sends the chosen mode', async () => {
    daemon.on('POST /api/threads/live_thread/messages', () => new Promise<Response>(() => {}));
    await renderLive(<Composer />);
    const box = screen.getByRole('textbox', { name: 'Message' });
    const send = screen.getByRole('button', { name: 'Send message' }) as HTMLButtonElement;
    fireEvent.change(box, { target: { value: 'one' } });
    await act(async () => {
      fireEvent.click(send);
    });
    fireEvent.click(screen.getByRole('button', { name: 'Message mode: Queue' }));
    fireEvent.click(screen.getByRole('menuitemradio', { name: /steer/i }));
    fireEvent.change(box, { target: { value: 'two' } });
    expect(send.disabled).toBe(false);
    await act(async () => {
      fireEvent.keyDown(box, { key: 'Enter', ctrlKey: true });
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/threads/live_thread/messages')).toHaveLength(2));
    expect((daemon.callsTo('POST', '/api/threads/live_thread/messages')[1].body as { mode: string }).mode).toBe('steer');
    expect(screen.getByText(/2 messages in flight/)).toBeTruthy();
  });

  it('marks Restart as a fresh-session mode and keeps Send proportioned with a sm+ label', async () => {
    await renderLive(<Composer />);
    fireEvent.click(screen.getByRole('button', { name: 'Message mode: Queue' }));
    fireEvent.click(screen.getByRole('menuitemradio', { name: /Restart/ }));
    const restart = screen.getByRole('button', { name: 'Message mode: Restart' });
    expect(restart.getAttribute('data-tone')).toBe('warn');
    expect(screen.getByText('Starts a fresh provider session')).toBeTruthy();

    const send = screen.getByRole('button', { name: 'Send message' });
    expect(send.textContent).toContain('Send');
    expect(send.className).toContain('size-11');
    expect(send.className).toContain('sm:h-9');
    expect(send.className).toContain('sm:px-3.5');
  });

  it('closes the mention menu with Escape and with an outside press', async () => {
    await renderLive(<Composer />);
    const trigger = screen.getByRole('button', { name: 'Mention a droplet' });
    fireEvent.click(trigger);
    expect(screen.getByRole('listbox', { name: 'Droplet choices' })).toBeTruthy();
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('listbox', { name: 'Droplet choices' })).toBeNull();
    expect(document.activeElement).toBe(trigger);
    fireEvent.click(trigger);
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole('listbox', { name: 'Droplet choices' })).toBeNull();
  });
});

describe('Needs You', () => {
  it('renders COMMAND_APPROVAL and kinds it has never heard of', async () => {
    daemon.data.attention = [
      attention({ id: 'cmd', kind: 'COMMAND_APPROVAL', title: 'Run a force push?', summary: 'git push --force', options: ['Approve', 'Deny'] }),
      attention({ id: 'future', kind: 'SOMETHING_NEW' as never, title: 'A brand new card', options: ['OK'] }),
    ];
    await renderLive(<NeedsYouInbox />);
    expect(screen.getByText('Command approval')).toBeTruthy();
    expect(screen.getByText('something new')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Approve' }).className).not.toContain('cute-button');
  });

  it('never claims inbox zero when the inbox could not be loaded', async () => {
    daemon.data.forgePrs = [];
    daemon.on('GET /api/attention', () => text('inbox offline', 500));
    await renderLive(<NeedsYouInbox />);
    expect(screen.getByRole('alert').textContent).toContain('Couldn’t load the Needs You inbox');
    expect(screen.queryByText(/Inbox zero/)).toBeNull();
    daemon.data.attention = [];
    daemon.restore('GET /api/attention');
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: /retry/i }));
    });
    await screen.findByText(/Inbox zero/);
  });

  it('clears the password field on submit and offers no second “Provide once” button', async () => {
    daemon.data.attention = [attention({ id: 'att_secret', kind: 'SECRET_REQUEST', title: 'Token needed', options: ['Provide once', 'Skip'] })];
    daemon.on('POST /api/secrets', () => json({ secret_ref: 'sec_1', name: 'token' }, 201));
    daemon.on('POST /api/attention/att_secret/resolve', () => text('busy', 503));
    await renderLive(<NeedsYouInbox />);
    expect(screen.getAllByRole('button', { name: 'Provide once' })).toHaveLength(1);
    const input = screen.getByLabelText('Secret value for Token needed') as HTMLInputElement;
    fireEvent.change(input, { target: { value: 'raw-token-value' } });
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Provide once' }));
    });
    expect(input.value).toBe('');
    await screen.findByRole('button', { name: 'Retry resolving' });
    expect(document.body.innerHTML).not.toContain('raw-token-value');
  });
});

describe('connect & pairing', () => {
  const offer = () =>
    json({ session_id: 'sess_1', qr_uri: 'opensui://pair?session=sess_1&psk=TOPSECRETPSK', short_code: '0123-4567-89AB', sas_fingerprint: 'PRE-HANDSHAKE-VALUE', sas_verified: false, expires_at: new Date(Date.now() + 300_000).toISOString() }, 201);

  it('uses a neutral default name and never renders the pairing URI or short code', async () => {
    daemon.on('POST /api/connect/pair', offer);
    await renderLive(<ConnectView />);
    expect((screen.getByLabelText('Device name') as HTMLInputElement).value).toBe(DEFAULT_DEVICE_NAME);
    expect(DEFAULT_DEVICE_NAME).toBe('My Companion Phone');
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Pair a companion device' }));
    });
    expect(screen.queryByTestId('pairing-code')).toBeNull();
    expect(screen.queryByText(/Type this code in the companion app/)).toBeNull();
    expect(document.body.innerHTML).not.toContain('0123-4567-89AB');
    expect(screen.getByRole('img', { name: /pairing QR code/ })).toBeTruthy();
    // Text, attributes, titles: the whole serialised DOM.
    expect(document.body.innerHTML).not.toMatch(/psk=|TOPSECRETPSK|opensui:\/\//);
    expect(screen.getByText(/Waiting for your phone to connect/i)).toBeTruthy();
    expect(document.body.textContent).not.toContain('PRE-HANDSHAKE-VALUE');
    expect(screen.queryByLabelText('Code on the paired device')).toBeNull();
    expect(screen.queryByRole('button', { name: 'Complete pairing' })).toBeNull();
    expect(screen.queryByText(/Codes match/)).toBeNull();
    expect(daemon.callsTo('POST', '/api/connect/pair/complete')).toHaveLength(0);
  });

  it('renders a paired device even when the daemon sends its raw record', async () => {
    daemon.data.devices = [{ id: 'dev_raw', label: 'Pocket Phone', platform: 'android', scopes: ['full-access'], key_fingerprint: 'noise:99', trust_state: 'trusted' } as never];
    await renderLive(<ConnectView />);
    expect(screen.getByText('Pocket Phone')).toBeTruthy();
    expect(screen.getByText('full access')).toBeTruthy();
  });

  it('matches lowercase sandbox tiers from the daemon', async () => {
    await renderLive(<ConnectView />);
    const tiers = Array.from(document.querySelectorAll<HTMLElement>('[data-tier]'));
    expect(tiers.map((tier) => tier.dataset.tier)).toEqual(['tier0', 'tier1', 'tier2']);
    expect(new Set(tiers.map((tier) => tier.style.borderColor)).size).toBe(3);
    expect(screen.getByText('host: Tier 1 · Linux bubblewrap OS sandbox')).toBeTruthy();
  });
});

describe('droplet studio', () => {
  async function openStudio(subject: string | null = null) {
    const harness = await renderLive(<><DropletStudio /></>);
    await act(async () => harness.value().openStudio(subject));
    return harness;
  }
  const field = (label: string | RegExp) => screen.getByLabelText(label) as HTMLInputElement;

  it('defaults to the first installed provider — never mock — and requires role and real path', async () => {
    await openStudio();
    expect(field('Provider').value).toBe('gemini');
    expect(field('Model').value).toBe('gemini-2.5-pro');
    const options = Array.from(screen.getByLabelText('Provider').querySelectorAll('option'));
    expect(options.map((option) => option.value)).toEqual(['gemini', 'claude-code', 'codex']);
    expect(options[0].disabled).toBe(false);
    expect(options[1].disabled).toBe(false);
    expect(options[2].disabled).toBe(true);
    expect(document.body.textContent).not.toContain('Demo Droplet');
    expect((screen.getByRole('radio', { name: /Specialist/ }) as HTMLInputElement).checked).toBe(true);
    expect((screen.getByRole('radio', { name: /Orchestrator/ }) as HTMLInputElement).checked).toBe(false);
    expect(field(/Workspace path/).value).toBe('');

    const summon = screen.getByRole('button', { name: 'Summon droplet' }) as HTMLButtonElement;
    fireEvent.change(field('Name'), { target: { value: 'Nami' } });
    fireEvent.change(field('Role title'), { target: { value: 'QA' } });
    fireEvent.click(screen.getByRole('tab', { name: /^Policy & instructions/ }));
    fireEvent.change(field('Standing instructions'), { target: { value: 'Verify everything.' } });
    expect(summon.disabled).toBe(true);
    fireEvent.change(field(/Workspace path/), { target: { value: 'my-project' } });
    expect(summon.disabled).toBe(true);
    fireEvent.change(field(/Workspace path/), { target: { value: '/home/dev/code/my-project' } });
    expect(summon.disabled).toBe(false);
  });

  it('is a keyboard-friendly dialog: focus moves in, Escape and the backdrop close it', async () => {
    const harness = await openStudio();
    const dialog = screen.getByRole('dialog', { name: /3D Droplet Studio/ });
    expect(dialog.contains(document.activeElement)).toBe(true);
    await act(async () => {
      fireEvent.keyDown(document, { key: 'Escape' });
    });
    expect(harness.value().state.studioOpen).toBe(false);

    await act(async () => harness.value().openStudio(null));
    // A drag that starts inside and ends on the backdrop must not close it.
    fireEvent.mouseDown(screen.getByRole('dialog'));
    fireEvent.click(screen.getByTestId('studio-backdrop'));
    expect(harness.value().state.studioOpen).toBe(true);
    await act(async () => {
      fireEvent.mouseDown(screen.getByTestId('studio-backdrop'));
      fireEvent.click(screen.getByTestId('studio-backdrop'));
    });
    expect(harness.value().state.studioOpen).toBe(false);
  });

  it('saves only changed fields with PATCH, and previewing a pose changes nothing', async () => {
    daemon.on('PATCH /api/agents/live_agent', (call) => json(agent(call.body as object)));
    const harness = await openStudio('live_agent');
    fireEvent.change(screen.getByLabelText('Preview pose'), { target: { value: 'NEEDS_YOU' } });
    expect(harness.value().state.agents[0].status).toBe('IDLE');
    expect(field(/Workspace path/).disabled).toBe(false);
    fireEvent.click(screen.getByRole('tab', { name: 'Look' }));
    fireEvent.click(screen.getByRole('button', { name: /Cyber mercury/ }));
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Save changes' }));
    });
    const [patch] = daemon.callsTo('PATCH', '/api/agents/live_agent');
    expect(Object.keys(patch.body as object)).toEqual(['droplet_config']);
    expect(harness.value().state.studioOpen).toBe(false);
  });
});

describe('clean live mode', () => {
  const DEMO_BLEED = /Mobile Parity Team|ios-android-sync|Parity Matrix|Zero-LLM Git Watcher|27 complete|\/workspace\/opensui|you@example\.com/i;

  it('derives folders from real workspace paths, with no demo tree or pins', async () => {
    await renderLive(<Sidebar />);
    expect(screen.getByRole('button', { name: /Collapse folder code/ })).toBeTruthy();
    expect(screen.getByRole('button', { name: /^Collapse folder service-api/ })).toBeTruthy();
    expect(screen.getByText(/Pin a teammate from any row to keep it close/)).toBeTruthy();
    expect(document.body.textContent).not.toMatch(DEMO_BLEED);
  });

  it('shows warm empty states with a way to start, not sample data', async () => {
    daemon.data.agents = [];
    daemon.data.threads = [];
    daemon.data.attention = [];
    daemon.data.missions = [];
    daemon.data.forgePrs = [];
    await renderLive(<><Sidebar /><ChatStream /><MissionsView /><PlaybooksView /><QuotaDashboard /><SettingsView /></>);
    expect(screen.getByText('Start with your project')).toBeTruthy();
    expect(screen.getByText('No missions yet')).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Create your first mission' })).toBeTruthy();
    expect(screen.getByText('No playbooks yet')).toBeTruthy();
    expect(screen.getByText('No quota telemetry yet')).toBeTruthy();
    expect(document.body.textContent).not.toMatch(DEMO_BLEED);
    expect(document.body.textContent).not.toMatch(/Sign in provider \(mock\)|Tier 1\/2 \+ ASK_FIRST|fatigue guard: enabled/);
  });

  it('offers canonical mission modes with friendly labels', async () => {
    daemon.data.missions = [mission({ status: 'PAUSED' })];
    await renderLive(<MissionsView />);
    const options = Array.from(screen.getByLabelText(/^Mode/).querySelectorAll('option'));
    expect(options.map((option) => option.value)).toEqual(['GREENFIELD_BUILD', 'PARITY_SYNC', 'BACKLOG_SWEEP', 'PR_WATCH', 'DEPENDENCY_UPGRADE', 'RECURSIVE_SELF_IMPROVEMENT', 'CUSTOM']);
    expect(options.every((option) => !/_/.test(option.textContent ?? ''))).toBe(true);
    expect(screen.getByRole('button', { name: /resume/i })).toBeTruthy();
  });

  it('shows rounded quota figures and one card per pooled account', async () => {
    const limit = (account_id: string, used_pct: number) => ({
      provider_id: 'claude-code', account_id, label: account_id, used_pct, remaining_pct: 100 - used_pct,
      human_reserve_pct: 20, effective_human_reserve_pct: 20, burn_rate_pct_per_hour: 3.14159, reset_at: null, status: 'ok', active_model: 'm',
    });
    daemon.on('GET /api/quota/limits', () => json({ providers: [limit('acct-a', 12.500000001), limit('acct-b', 33.333333)], global_human_reserve_pct: 20 }));
    daemon.on('GET /api/quota/costs', () => json({ total_usd_today: 1.4199999, total_usd_month: 10, by_provider: [] }));
    await renderLive(<QuotaDashboard />);
    expect(screen.getByText('12.5% used')).toBeTruthy();
    expect(screen.getByText('33.3% used')).toBeTruthy();
    expect(screen.getAllByText('3.1%/h burn')).toHaveLength(2);
    expect(screen.getByText('$1.42')).toBeTruthy();
    expect(document.body.textContent).not.toMatch(/\d\.\d{3,}/);
    expect(daemon.calls.some((call) => call.path === '/api/router/route')).toBe(false);
  });

  it('renders the whole live app without any demo bleed', async () => {
    render(<App />);
    await screen.findByText('Hello from the daemon.');
    expect(document.body.textContent).not.toMatch(DEMO_BLEED);
  });
});

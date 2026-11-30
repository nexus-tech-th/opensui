import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { installFakeDaemon, json, provider, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import type { MemoryNoteDto, WikiPageSummaryDto } from '../../types/protocol';
import { AcpSettingsCard } from './AcpSettingsCard';
import { MemoryManagerCard } from './MemoryManagerCard';
import { MermaidDiagram, parseMermaidFlowchart } from './MermaidDiagram';
import { MissionFitCard } from './MissionFitCard';
import { SettingsView } from './SettingsView';

let daemon: FakeDaemon;
let clipboardText: string[];

async function renderLive(ui: React.ReactNode) {
  const harness = renderWithWorkspace(ui);
  await harness.ready('live');
  return harness;
}

function memoryNote(overrides: Partial<MemoryNoteDto> = {}): MemoryNoteDto {
  return {
    id: 'mem_1',
    title: 'Verify with cargo test',
    content: 'Run cargo test --workspace before declaring Rust work complete.',
    category: 'ops',
    pinned: false,
    essential: false,
    created_at: '2026-11-28T09:00:00.000Z',
    updated_at: '2026-11-28T09:30:00.000Z',
    ...overrides,
  };
}

beforeEach(() => {
  daemon = installFakeDaemon();
  clipboardText = [];
  window.history.replaceState(null, '', window.location.pathname);
  Object.defineProperty(window.navigator, 'clipboard', {
    configurable: true,
    value: { writeText: vi.fn(async (value: string) => { clipboardText.push(value); }) },
  });
});

describe('settings category tabs', () => {
  it('groups every settings panel into calm keyboard-navigable categories', async () => {
    await renderLive(<SettingsView />);

    const tablist = screen.getByRole('tablist', { name: 'Settings categories' });
    expect(screen.getByRole('tab', { name: 'Providers & Accounts' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByRole('heading', { name: 'Providers & Accounts' })).toBeTruthy();
    expect(screen.getByText('First-run mission fit')).toBeTruthy();
    expect(screen.queryByText('Daemon connection')).toBeNull();

    fireEvent.keyDown(tablist, { key: 'ArrowRight' });
    expect(screen.getByRole('tab', { name: 'General & Appearance' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByText('Daemon connection')).toBeTruthy();
    expect(screen.getByText('Appearance')).toBeTruthy();

    fireEvent.keyDown(tablist, { key: 'ArrowRight' });
    expect(screen.getByRole('tab', { name: 'Channels & Integrations' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByText('LINE OA multi-agent channels')).toBeTruthy();

    fireEvent.keyDown(tablist, { key: 'ArrowRight' });
    expect(screen.getByRole('tab', { name: 'Workspace & Memory' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByText('Git-backed memory')).toBeTruthy();
    expect(screen.getByText('Knowledge & context pack')).toBeTruthy();
    expect(screen.getByText('Living repo wiki')).toBeTruthy();

    fireEvent.keyDown(tablist, { key: 'ArrowRight' });
    expect(screen.getByRole('tab', { name: 'Security & Sandbox' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByText('Sandbox & access')).toBeTruthy();
    expect(screen.queryByText('Daemon connection')).toBeNull();

    fireEvent.keyDown(tablist, { key: 'ArrowRight' });
    expect(screen.getByRole('tab', { name: 'Providers & Accounts' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(tablist, { key: 'End' });
    expect(screen.getByRole('tab', { name: 'Security & Sandbox' }).getAttribute('aria-selected')).toBe('true');
    fireEvent.keyDown(tablist, { key: 'Home' });
    expect(screen.getByRole('tab', { name: 'Providers & Accounts' }).getAttribute('aria-selected')).toBe('true');
  });

  it('honors both legacy and canonical LINE OA channels hash deep links', async () => {
    window.history.replaceState(null, '', `${window.location.pathname}#line-oa-channels`);
    await renderLive(<SettingsView />);

    expect(screen.getByRole('tab', { name: 'Channels & Integrations' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByText('LINE OA multi-agent channels')).toBeTruthy();
    expect(screen.queryByRole('heading', { name: 'Providers & Accounts' })).toBeNull();

    fireEvent.click(screen.getByRole('tab', { name: 'Providers & Accounts' }));
    expect(window.location.hash).toBe('#/settings');

    act(() => {
      window.location.hash = '#/settings/channels/line-oa-channels';
      window.dispatchEvent(new HashChangeEvent('hashchange'));
    });
    expect(screen.getByRole('tab', { name: 'Channels & Integrations' }).getAttribute('aria-selected')).toBe('true');
    expect(screen.getByText('LINE OA multi-agent channels')).toBeTruthy();
  });
});

describe('living repo wiki viewer', () => {
  const architecture = (title = 'Architecture'): WikiPageSummaryDto => ({
    id: 'page_arch',
    repo_index_id: 'idx_fake',
    page_key: 'architecture',
    title,
    purpose: 'How requests move through the system',
    generated_at: '2026-11-28T09:45:00.000Z',
    source_count: 2,
  });

  function installWiki() {
    let pages = [architecture()];
    daemon.on('GET /api/index/wiki', () => json({ repo_index_id: 'idx_fake', pages }));
    daemon.on('GET /api/index/wiki/page_arch', () => json({
      ...architecture(),
      body_md: [
        '## Request flow',
        'Read `crates/server/src/lib.rs:12` before editing.',
        '',
        '```mermaid',
        'flowchart LR',
        '  A[API] -->|writes| B[(Database <img src=x>)]',
        '  B --> C{Verifier}',
        '```',
      ].join('\n'),
      diagram_mermaid: 'flowchart LR\n  A[API] --> B[(Database)]',
      sources: [
        { file_path: 'crates/server/src/lib.rs', start_line: 12, end_line: 20, citation_note: 'HTTP routes' },
        { file_path: 'crates/engine/src/lib.rs', symbol_id: 'Engine' },
      ],
    }));
    daemon.on('GET /api/index/wiki/page_new', () => json({
      ...architecture('Fresh architecture'),
      id: 'page_new',
      body_md: 'Fresh wiki body.',
      sources: [],
    }));
    daemon.on('POST /api/index/wiki/regenerate', () => {
      pages = [architecture(), architecture('Fresh architecture')];
      pages[1] = { ...pages[1], id: 'page_new' };
      return json({ repo_index_id: 'idx_fake', page_count: pages.length, pages });
    });
  }

  it('loads pages, renders citations and Mermaid as safe SVG, and regenerates', async () => {
    installWiki();
    await renderLive(<SettingsView />);
    fireEvent.click(screen.getByRole('tab', { name: 'Workspace & Memory' }));

    await waitFor(() => expect(daemon.callsTo('GET', '/api/index/wiki').length).toBeGreaterThan(0));
    expect(daemon.callsTo('GET', '/api/index/wiki')[0].path).toContain('repo_path=%2Fhome%2Fdev%2Fcode%2Fservice-api');
    await screen.findByText('How requests move through the system');
    await waitFor(() => expect(daemon.callsTo('GET', '/api/index/wiki/page_arch')).toHaveLength(1));

    const diagram = document.querySelector('[data-testid="mermaid-diagram"]');
    expect(diagram?.querySelector('svg[aria-label="Mermaid architecture diagram"]')).toBeTruthy();
    expect(diagram?.textContent).toContain('API');
    expect(diagram?.textContent).toContain('Database');
    expect(diagram?.querySelector('script, img, iframe, foreignObject')).toBeNull();
    expect(document.body.textContent).not.toContain('<img src=x>');

    fireEvent.click(screen.getByRole('button', { name: 'View Mermaid source' }));
    expect(screen.getByText(/flowchart LR/)).toBeTruthy();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Copy Mermaid source' }));
    });
    expect(clipboardText.some((value) => value.includes('flowchart LR'))).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: 'crates/server/src/lib.rs:12-20' }));
    await waitFor(() => expect(clipboardText).toContain('crates/server/src/lib.rs:12-20'));

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Regenerate wiki' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/index/wiki/regenerate')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/index/wiki/regenerate')[0].body).toEqual({ repo_path: '/home/dev/code/service-api' });
    await screen.findByRole('button', { name: /Fresh architecture/ });
    await waitFor(() => expect((screen.getByRole('button', { name: 'Regenerate wiki' }) as HTMLButtonElement).disabled).toBe(false));

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Scan repo index' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/index/scan')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/index/scan')[0].body).toEqual({ repo_path: '/home/dev/code/service-api' });
    expect(await screen.findByText(/12 files · 34 symbols · 8 edges/)).toBeTruthy();
  });

  it('strips quotes from backend-emitted Mermaid labels, avoids ReDoS, and handles deep chains iteratively', () => {
    const backendGraph = parseMermaidFlowchart([
      'flowchart LR',
      '  n0["crates/opensui-acp -> runtime"]',
      '  n1["crates/opensui-engine"]',
      '  n0 -->|calls| n1',
      '  n1 -- emits events --> n2["crates/opensui-server"]',
    ].join('\n'));
    expect(backendGraph).not.toBeNull();
    expect(backendGraph!.nodes.map((node) => node.label)).toEqual([
      'crates/opensui-acp -> runtime',
      'crates/opensui-engine',
      'crates/opensui-server',
    ]);
    expect(backendGraph!.edges.map((edge) => edge.label)).toEqual(['calls', 'emits events']);

    const pathological = `flowchart LR\n  A${' -- '.repeat(4000)}B`;
    const started = performance.now();
    const parsedPathological = parseMermaidFlowchart(pathological);
    expect(performance.now() - started).toBeLessThan(100);
    expect(parsedPathological).not.toBeNull();

    const deepLines = ['flowchart TB'];
    for (let i = 0; i < 199; i += 1) deepLines.push(`  n${i}["Step ${i}"] --> n${i + 1}["Step ${i + 1}"]`);
    const deepSource = deepLines.join('\n');
    const deepGraph = parseMermaidFlowchart(deepSource);
    expect(deepGraph?.nodes).toHaveLength(200);
    expect(deepGraph?.edges).toHaveLength(199);

    const { view } = renderWithWorkspace(<MermaidDiagram source={deepSource} />);
    const deepSvg = view.container.querySelector('svg[aria-label="Mermaid architecture diagram"]');
    expect(deepSvg).toBeTruthy();
    expect(Number(deepSvg?.getAttribute('width'))).toBeGreaterThan(0);
    expect(Number(deepSvg?.getAttribute('height'))).toBeGreaterThan(400);
    expect(view.container.textContent).toContain('Step 199');

    const longLabel = 'A very long architecture label that must wrap instead of overlapping neighboring nodes';
    const wrapped = renderWithWorkspace(<><MermaidDiagram source={`flowchart LR\n  A["${longLabel}"] --> B["Verifier"]`} /><MermaidDiagram source={`flowchart LR\n  A["${longLabel}"] --> B["Verifier"]`} /></>);
    expect(wrapped.view.container.querySelectorAll('tspan').length).toBeGreaterThan(4);
    const markerIds = Array.from(wrapped.view.container.querySelectorAll('marker')).map((marker) => marker.id);
    expect(new Set(markerIds).size).toBe(markerIds.length);

    const oversizedLines = ['flowchart TB'];
    for (let i = 0; i < 520; i += 1) oversizedLines.push(`  n${i} --> n${i + 1}`);
    expect(parseMermaidFlowchart(oversizedLines.join('\n'))).toBeNull();
  });
});

describe('git-backed memory manager', () => {
  function installMemory() {
    let notes = [
      memoryNote(),
      memoryNote({ id: 'mem_2', title: 'Release habit', content: 'Check CI before release notes.', category: 'release', essential: true }),
    ];
    const writeNote = (body: Partial<MemoryNoteDto>, existing?: MemoryNoteDto): MemoryNoteDto => ({
      id: existing?.id ?? `mem_${notes.length + 1}`,
      title: body.title ?? existing?.title ?? 'untitled',
      content: body.content ?? existing?.content ?? '',
      category: body.category ?? existing?.category ?? 'general',
      pinned: body.pinned ?? existing?.pinned ?? false,
      essential: body.essential ?? existing?.essential ?? false,
      created_at: existing?.created_at ?? '2026-11-28T10:00:00.000Z',
      updated_at: '2026-11-28T10:05:00.000Z',
    });
    daemon.on('GET /api/memory', (call) => {
      const params = new URL(call.path, 'http://daemon.test').searchParams;
      const q = params.get('q')?.toLowerCase();
      const category = params.get('category');
      const filtered = notes.filter((note) =>
        (!q || note.title.toLowerCase().includes(q) || note.content.toLowerCase().includes(q))
        && (!category || note.category === category));
      return json({ notes: filtered });
    });
    daemon.on('POST /api/memory', (call) => {
      const created = writeNote(call.body as Partial<MemoryNoteDto>);
      notes = [created, ...notes];
      return json(created, 201);
    });
    daemon.on('PATCH /api/memory/mem_1', (call) => {
      const updated = writeNote(call.body as Partial<MemoryNoteDto>, notes.find((note) => note.id === 'mem_1'));
      notes = notes.map((note) => (note.id === 'mem_1' ? updated : note));
      return json(updated);
    });
    daemon.on('PATCH /api/memory/mem_3', (call) => {
      const updated = writeNote(call.body as Partial<MemoryNoteDto>, notes.find((note) => note.id === 'mem_3'));
      notes = notes.map((note) => (note.id === 'mem_3' ? updated : note));
      return json(updated);
    });
    daemon.on('DELETE /api/memory/mem_1', () => {
      notes = notes.filter((note) => note.id !== 'mem_1');
      return json({ deleted: true });
    });
  }

  it('lists, searches, creates, toggles pin and essential, edits, and confirms forgetting', async () => {
    installMemory();
    await renderLive(<MemoryManagerCard />);
    await screen.findByText('Verify with cargo test');
    expect(screen.getByRole('button', { name: 'ops' })).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Pin Verify with cargo test' }));
    });
    await waitFor(() => expect(daemon.callsTo('PATCH', '/api/memory/mem_1').length).toBeGreaterThan(0));
    expect(daemon.callsTo('PATCH', '/api/memory/mem_1')[0].body).toEqual({ pinned: true });

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Make essential Verify with cargo test' }));
    });
    expect(daemon.callsTo('PATCH', '/api/memory/mem_1')[1].body).toEqual({ essential: true });

    fireEvent.change(screen.getByLabelText('Title'), { target: { value: 'UI craft rule' } });
    fireEvent.change(screen.getByLabelText('Content'), { target: { value: 'Keep the droplet warm, rounded, and honest.' } });
    fireEvent.change(screen.getByLabelText('Category'), { target: { value: 'design' } });
    fireEvent.click(screen.getByLabelText('Essential'));
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Save memory note' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/memory')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/memory')[0].body).toEqual({
      title: 'UI craft rule',
      content: 'Keep the droplet warm, rounded, and honest.',
      category: 'design',
      pinned: false,
      essential: true,
    });
    await screen.findByText('UI craft rule');

    fireEvent.change(screen.getByLabelText('Search memory'), { target: { value: 'cargo' } });
    await waitFor(() => expect(daemon.callsTo('GET', '/api/memory').some((call) => call.path.includes('q=cargo'))).toBe(true));
    await waitFor(() => expect(screen.queryByText('Release habit')).toBeNull());

    fireEvent.click(screen.getByRole('button', { name: 'ops' }));
    await waitFor(() => expect(daemon.callsTo('GET', '/api/memory').some((call) => call.path.includes('category=ops'))).toBe(true));

    fireEvent.click(screen.getByRole('button', { name: 'Edit Verify with cargo test' }));
    fireEvent.change(screen.getAllByLabelText('Content')[0], { target: { value: 'Run cargo test and clippy before completion.' } });
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Save memory' }));
    });
    expect(daemon.callsTo('PATCH', '/api/memory/mem_1').at(-1)?.body).toMatchObject({ content: 'Run cargo test and clippy before completion.' });

    fireEvent.click(screen.getByRole('button', { name: 'Forget Verify with cargo test' }));
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Confirm forget' }));
    });
    await waitFor(() => expect(daemon.callsTo('DELETE', '/api/memory/mem_1')).toHaveLength(1));
  });
});

describe('ACP registry and first-run mission fit', () => {
  it('shows catalog readiness, real flattened installed agents, and the auto-update numeric summary', async () => {
    await renderLive(<><MissionFitCard /><AcpSettingsCard /></>);
    await screen.findByText('First-run mission fit');
    expect(screen.getByText(/CLI detected does not prove sign-in/)).toBeTruthy();
    expect(screen.getByText('catalog agents').parentElement?.textContent).toContain('2');
    expect(screen.getByText('installed agents').parentElement?.textContent).toContain('1');
    expect(screen.getByText('last sync').parentElement?.textContent).not.toContain('not reported');
    expect(screen.getByText('acp:claude-code')).toBeTruthy();
    expect(screen.getByText('v1.0.0')).toBeTruthy();
    expect(screen.getByText('checksum verified')).toBeTruthy();
    expect(screen.getByText('previous v0.9.8')).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Check & Auto-Update Installed' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/acp/registry/auto-update')).toHaveLength(1));
    const summary = await screen.findByRole('status', { name: 'ACP auto-update summary' });
    expect(within(summary).getByText('checked').parentElement?.textContent).toContain('2');
    expect(within(summary).getByText('updated').parentElement?.textContent).toContain('1');
    expect(within(summary).getByText('skipped').parentElement?.textContent).toContain('1');
    expect(within(summary).getByText('failed').parentElement?.textContent).toContain('0');
    expect(within(summary).getByText('updated_agents')).toBeTruthy();
    expect(within(summary).getByText('claude-code')).toBeTruthy();
    expect(within(summary).getByText('failed_agents')).toBeTruthy();

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Sync Registry' }));
    });
    await waitFor(() => expect(daemon.callsTo('POST', '/api/acp/registry/sync')).toHaveLength(1));
  });

  it('gives one honest setup step when no provider CLI is detected', async () => {
    daemon.data.providers = [provider({ binary_available: false })];
    daemon.data.agents = [];
    daemon.data.threads = [];
    await renderLive(<MissionFitCard />);
    expect(screen.getByText(/1 step: install a provider CLI/)).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Summon first droplet' })).toBeNull();
  });
});

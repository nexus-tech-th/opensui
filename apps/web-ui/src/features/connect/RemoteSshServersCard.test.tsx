import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  installOpensuiOverSsh,
  isTauriRuntime,
  listSshHosts,
  listSshTunnels,
  probeSshHost,
  startSshTunnel,
  stopSshTunnel,
  TAURI_EVENT_SSH_INSTALL_LOG,
  useTauriEvent,
  type SshHostEntry,
  type SshHostProbeResult,
  type SshInstallResult,
  type SshTunnelInfo,
} from '../../lib/tauri';
import { RemoteSshServersCard, SSH_SERVER_INSTALL_COMMAND } from './RemoteSshServersCard';

vi.mock('../../lib/tauri', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../../lib/tauri')>();
  return {
    ...actual,
    isTauriRuntime: vi.fn(() => false),
    listSshHosts: vi.fn(),
    probeSshHost: vi.fn(),
    installOpensuiOverSsh: vi.fn(),
    startSshTunnel: vi.fn(),
    stopSshTunnel: vi.fn(),
    listSshTunnels: vi.fn(),
    useTauriEvent: vi.fn(),
  };
});

const configHost: SshHostEntry = {
  alias: 'builder',
  hostname: 'build.example.com',
  user: 'deploy',
  port: 2222,
  identity_file: '/home/alice/.ssh/id_ed25519',
  proxy_jump: 'bastion',
  source_file: '/home/alice/.ssh/config',
};

const reachableProbe: SshHostProbeResult = {
  target: 'builder',
  reachable: true,
  os: 'Linux',
  arch: 'x86_64',
  has_systemd: true,
  opensui_installed: true,
  opensui_version: '0.1.0',
  daemon_running: true,
  recommended_mode: 'server',
  error: null,
  hint: null,
};

const tunnelInfo: SshTunnelInfo = {
  target: 'builder',
  local_port: 4510,
  remote_port: 4310,
  local_url: 'http://127.0.0.1:4510',
  pid: 991,
  active: true,
};

let installLogHandler: ((payload: unknown) => void) | null;
let clipboardText: string[];

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
}

async function hostCard(target = 'builder'): Promise<HTMLElement> {
  const heading = await screen.findByText(target);
  const card = heading.closest('article');
  expect(card).not.toBeNull();
  return card as HTMLElement;
}

function renderDesktop(hosts: SshHostEntry[] = [configHost], tunnels: SshTunnelInfo[] = []) {
  vi.mocked(isTauriRuntime).mockReturnValue(true);
  vi.mocked(listSshHosts).mockResolvedValue(hosts);
  vi.mocked(listSshTunnels).mockResolvedValue(tunnels);
  return render(<RemoteSshServersCard />);
}

beforeEach(() => {
  installLogHandler = null;
  clipboardText = [];

  vi.mocked(isTauriRuntime).mockReset();
  vi.mocked(listSshHosts).mockReset();
  vi.mocked(probeSshHost).mockReset();
  vi.mocked(installOpensuiOverSsh).mockReset();
  vi.mocked(startSshTunnel).mockReset();
  vi.mocked(stopSshTunnel).mockReset();
  vi.mocked(listSshTunnels).mockReset();
  vi.mocked(useTauriEvent).mockReset();

  vi.mocked(isTauriRuntime).mockReturnValue(false);
  vi.mocked(listSshHosts).mockResolvedValue([]);
  vi.mocked(probeSshHost).mockResolvedValue(reachableProbe);
  vi.mocked(installOpensuiOverSsh).mockResolvedValue({ target: 'builder', success: true, exit_code: 0, service_enabled: true, log_lines: [], error: null });
  vi.mocked(startSshTunnel).mockResolvedValue(tunnelInfo);
  vi.mocked(stopSshTunnel).mockResolvedValue(true);
  vi.mocked(listSshTunnels).mockResolvedValue([]);
  vi.mocked(useTauriEvent).mockImplementation((event, handler) => {
    if (event === TAURI_EVENT_SSH_INSTALL_LOG) installLogHandler = handler;
  });

  Object.defineProperty(window.navigator, 'clipboard', {
    configurable: true,
    value: { writeText: vi.fn(async (value: string) => { clipboardText.push(value); }) },
  });
});

describe('RemoteSshServersCard browser fallback', () => {
  it('shows the copyable headless-server one-liner and never calls desktop SSH IPC', async () => {
    render(<RemoteSshServersCard />);

    expect(screen.getByText('Remote SSH servers')).toBeTruthy();
    expect(screen.getByText(/macOS \(\.dmg\) and Linux/)).toBeTruthy();
    expect(screen.getByTestId('browser-install-command').textContent).toBe(SSH_SERVER_INSTALL_COMMAND);
    expect(screen.getByTestId('browser-install-command').textContent).toBe(
      'curl -fsSL https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh | sh -s -- --mode server --service',
    );

    fireEvent.click(screen.getByRole('button', { name: 'Copy install command' }));
    await waitFor(() => expect(clipboardText).toContain(SSH_SERVER_INSTALL_COMMAND));

    expect(vi.mocked(listSshHosts)).not.toHaveBeenCalled();
    expect(vi.mocked(listSshTunnels)).not.toHaveBeenCalled();
    expect(vi.mocked(probeSshHost)).not.toHaveBeenCalled();
    expect(vi.mocked(installOpensuiOverSsh)).not.toHaveBeenCalled();
    expect(vi.mocked(startSshTunnel)).not.toHaveBeenCalled();
    expect(vi.mocked(stopSshTunnel)).not.toHaveBeenCalled();
  });
});

describe('RemoteSshServersCard desktop mode', () => {
  it('loads ssh config hosts without exposing key paths and probes one server', async () => {
    vi.mocked(probeSshHost).mockResolvedValue(reachableProbe);
    renderDesktop();
    const card = await hostCard();

    await waitFor(() => expect(vi.mocked(listSshHosts)).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(vi.mocked(listSshTunnels)).toHaveBeenCalledTimes(1));
    expect(within(card).getByText('deploy@build.example.com:2222')).toBeTruthy();
    expect(within(card).getByText(/ProxyJump bastion/)).toBeTruthy();
    expect(within(card).getByText('key id_ed25519')).toBeTruthy();
    expect(document.body.innerHTML).not.toContain('/home/alice/.ssh/id_ed25519');

    fireEvent.click(within(card).getByRole('button', { name: 'Check server' }));
    await waitFor(() => expect(vi.mocked(probeSshHost)).toHaveBeenCalledWith('builder'));
    expect(await within(card).findByText('Linux x86_64 • systemd')).toBeTruthy();
    expect(within(card).getByText('installed v0.1.0 (running)')).toBeTruthy();
    expect(within(card).getByText('mode: server')).toBeTruthy();
  });


  it('shows the backend actionable hint when SSH access is not ready', async () => {
    vi.mocked(probeSshHost).mockResolvedValue({
      ...reachableProbe,
      reachable: false,
      os: null,
      arch: null,
      has_systemd: false,
      opensui_installed: false,
      opensui_version: null,
      daemon_running: false,
      error: 'Permission denied (publickey)',
      hint: 'Add the key to ssh-agent or choose an IdentityFile in ~/.ssh/config, then check again.',
    });
    renderDesktop();
    const card = await hostCard();

    fireEvent.click(within(card).getByRole('button', { name: 'Check server' }));
    expect(await within(card).findByText('needs SSH access')).toBeTruthy();
    expect(within(card).getByText(/Add the key to ssh-agent/)).toBeTruthy();
  });

  it('runs a readiness-sequenced one-click install with collapsed advanced toggles, live log events, and a completion status', async () => {
    const install = deferred<SshInstallResult>();
    vi.mocked(installOpensuiOverSsh).mockReturnValue(install.promise);
    vi.mocked(probeSshHost).mockResolvedValue({ ...reachableProbe, opensui_installed: false, opensui_version: null, daemon_running: false });
    renderDesktop();
    const card = await hostCard();

    expect(within(card).queryByRole('button', { name: 'Install OpenSUI' })).toBeNull();
    fireEvent.click(within(card).getByRole('button', { name: 'Check server' }));
    await within(card).findByText('not installed yet');
    fireEvent.click(within(card).getByText('Advanced install options'));
    const systemdToggle = within(card).getByLabelText('Install systemd service');
    expect((systemdToggle as HTMLInputElement).checked).toBe(true);
    fireEvent.click(within(card).getByLabelText('Dry run'));
    fireEvent.click(within(card).getByRole('button', { name: 'Install OpenSUI' }));

    await waitFor(() => expect(vi.mocked(installOpensuiOverSsh)).toHaveBeenCalledWith({
      target: 'builder',
      install_service: true,
      version: null,
      from_source: false,
      dry_run: true,
    }));
    expect(installLogHandler).not.toBeNull();
    expect(within(card).getByText('Installing…')).toBeTruthy();

    act(() => {
      installLogHandler?.({ target: 'builder', stream: 'stdout', line: 'downloading OpenSUI server' });
      installLogHandler?.({ target: 'builder', stream: 'stderr', line: 'warning: first run' });
    });
    expect(within(card).getByText(/downloading OpenSUI server/)).toBeTruthy();
    expect(within(card).getByText(/warning: first run/)).toBeTruthy();

    await act(async () => {
      install.resolve({
        target: 'builder',
        success: true,
        exit_code: 0,
        service_enabled: true,
        log_lines: ['downloading OpenSUI server', 'installation complete'],
        error: null,
      });
      await install.promise;
    });

    expect(await within(card).findByText('Install complete')).toBeTruthy();
    expect(within(card).getByText('service enabled')).toBeTruthy();
    expect(within(card).getByText(/installation complete/)).toBeTruthy();
    expect(within(card).getByRole('log', { name: 'Install log for builder' })).toBeTruthy();
  });


  it('keeps only the newest 200 live install log lines', async () => {
    const install = deferred<SshInstallResult>();
    vi.mocked(installOpensuiOverSsh).mockReturnValue(install.promise);
    vi.mocked(probeSshHost).mockResolvedValue({ ...reachableProbe, opensui_installed: false, opensui_version: null, daemon_running: false });
    renderDesktop();
    const card = await hostCard();

    fireEvent.click(within(card).getByRole('button', { name: 'Check server' }));
    await within(card).findByText('not installed yet');
    fireEvent.click(within(card).getByRole('button', { name: 'Install OpenSUI' }));
    await waitFor(() => expect(vi.mocked(installOpensuiOverSsh)).toHaveBeenCalled());
    act(() => {
      for (let index = 0; index < 205; index += 1) {
        installLogHandler?.({ target: 'builder', stream: 'stdout', line: `line-${index}` });
      }
    });

    const log = within(card).getByRole('log', { name: 'Install log for builder' });
    expect(log.children).toHaveLength(200);
    const lines = Array.from(log.children, (child) => child.textContent);
    expect(lines).not.toContain('stdoutline-0');
    expect(lines).not.toContain('stdoutline-4');
    expect(lines).toContain('stdoutline-5');
    expect(lines).toContain('stdoutline-204');

    await act(async () => {
      install.resolve({ target: 'builder', success: true, exit_code: 0, service_enabled: true, log_lines: [], error: null });
      await install.promise;
    });
    expect(within(card).getByRole('log', { name: 'Install log for builder' }).children).toHaveLength(200);
  });

  it('starts a tunnel, copies and opens the loopback URL, then stops it', async () => {
    renderDesktop();
    const card = await hostCard();

    fireEvent.click(within(card).getByRole('button', { name: 'Check server' }));
    await within(card).findByText('installed v0.1.0 (running)');
    fireEvent.click(within(card).getByRole('button', { name: 'Connect tunnel' }));
    await waitFor(() => expect(vi.mocked(startSshTunnel)).toHaveBeenCalledWith({ target: 'builder' }));
    expect(await within(card).findByText('http://127.0.0.1:4510')).toBeTruthy();
    expect(within(card).getByText('local port 4510 forwards to remote port 4310')).toBeTruthy();

    fireEvent.click(within(card).getByRole('button', { name: 'Copy URL' }));
    await waitFor(() => expect(clipboardText).toContain('http://127.0.0.1:4510'));
    expect(within(card).getByRole('link', { name: 'Open' }).getAttribute('href')).toBe('http://127.0.0.1:4510');

    fireEvent.click(within(card).getByRole('button', { name: 'Disconnect' }));
    await waitFor(() => expect(vi.mocked(stopSshTunnel)).toHaveBeenCalledWith('builder'));
    await waitFor(() => expect(within(card).queryByText('http://127.0.0.1:4510')).toBeNull());
  });

  it('never lets stale refresh responses overwrite newer tunnel start or stop actions', async () => {
    const startTunnelResult = deferred<SshTunnelInfo>();
    const stopTunnelResult = deferred<boolean>();
    const refreshAfterStart = deferred<SshTunnelInfo[]>();
    const refreshAfterStop = deferred<SshTunnelInfo[]>();
    vi.mocked(isTauriRuntime).mockReturnValue(true);
    vi.mocked(listSshHosts).mockResolvedValue([configHost]);
    vi.mocked(listSshTunnels)
      .mockResolvedValueOnce([])
      .mockReturnValueOnce(refreshAfterStart.promise)
      .mockReturnValueOnce(refreshAfterStop.promise)
      .mockResolvedValue([]);
    vi.mocked(startSshTunnel).mockReturnValue(startTunnelResult.promise);
    vi.mocked(stopSshTunnel).mockReturnValue(stopTunnelResult.promise);
    render(<RemoteSshServersCard />);
    const card = await hostCard();
    await waitFor(() => expect(vi.mocked(listSshTunnels)).toHaveBeenCalledTimes(1));

    fireEvent.click(within(card).getByRole('button', { name: 'Check server' }));
    await within(card).findByText('installed v0.1.0 (running)');
    fireEvent.click(within(card).getByRole('button', { name: 'Connect tunnel' }));
    await waitFor(() => expect(vi.mocked(startSshTunnel)).toHaveBeenCalledWith({ target: 'builder' }));
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    await waitFor(() => expect(vi.mocked(listSshTunnels)).toHaveBeenCalledTimes(2));

    await act(async () => {
      startTunnelResult.resolve(tunnelInfo);
      await startTunnelResult.promise;
    });
    expect(await within(card).findByText('http://127.0.0.1:4510')).toBeTruthy();
    await act(async () => {
      refreshAfterStart.resolve([]);
      await refreshAfterStart.promise;
    });
    expect(within(card).getByText('http://127.0.0.1:4510')).toBeTruthy();

    fireEvent.click(within(card).getByRole('button', { name: 'Disconnect' }));
    await waitFor(() => expect(vi.mocked(stopSshTunnel)).toHaveBeenCalledWith('builder'));
    fireEvent.click(screen.getByRole('button', { name: 'Refresh' }));
    await waitFor(() => expect(vi.mocked(listSshTunnels)).toHaveBeenCalledTimes(3));

    await act(async () => {
      stopTunnelResult.resolve(true);
      await stopTunnelResult.promise;
    });
    await waitFor(() => expect(within(card).queryByText('http://127.0.0.1:4510')).toBeNull());
    await act(async () => {
      refreshAfterStop.resolve([tunnelInfo]);
      await refreshAfterStop.promise;
    });
    expect(within(card).queryByText('http://127.0.0.1:4510')).toBeNull();
  });

  it('rejects unsafe custom targets and adds a valid user@hostname target', async () => {
    renderDesktop([]);
    await screen.findByText('No SSH hosts yet');
    const input = screen.getByLabelText('Custom host');
    const addButton = screen.getByRole('button', { name: 'Add custom host' });

    fireEvent.click(addButton);
    expect(await screen.findByText('Enter a host like user@example.com.')).toBeTruthy();

    fireEvent.change(input, { target: { value: 'bad host' } });
    fireEvent.click(addButton);
    expect(await screen.findByText(/Spaces are not supported/)).toBeTruthy();

    fireEvent.change(input, { target: { value: '-unsafe-option' } });
    fireEvent.click(addButton);
    expect(await screen.findByText(/Targets cannot start with '-'/)).toBeTruthy();
    expect(screen.queryByLabelText('SSH host -unsafe-option')).toBeNull();

    fireEvent.change(input, { target: { value: 'host;rm-rf' } });
    fireEvent.click(addButton);
    expect(await screen.findByText(/letters, digits/)).toBeTruthy();
    expect(screen.queryByLabelText('SSH host host;rm-rf')).toBeNull();

    fireEvent.change(input, { target: { value: 'ops@example.net' } });
    fireEvent.click(addButton);
    expect(await screen.findByRole('heading', { name: 'ops@example.net' })).toBeTruthy();
    expect(screen.queryByText(/Targets cannot start/)).toBeNull();
  });

  it('edits a custom host target and discards stale host state', async () => {
    renderDesktop([]);
    await screen.findByText('No SSH hosts yet');
    fireEvent.change(screen.getByLabelText('Custom host'), { target: { value: 'ops@example.net' } });
    fireEvent.click(screen.getByRole('button', { name: 'Add custom host' }));
    const card = await hostCard('ops@example.net');

    fireEvent.click(within(card).getByRole('button', { name: 'Edit host' }));
    fireEvent.change(screen.getByLabelText('Edit custom host'), { target: { value: 'deploy@example.net' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save host' }));
    expect(await screen.findByRole('heading', { name: 'deploy@example.net' })).toBeTruthy();
    expect(screen.queryByRole('heading', { name: 'ops@example.net' })).toBeNull();
  });

  it('turns host-key failures into explicit verification guidance without weakening strict checking', async () => {
    renderDesktop();
    vi.mocked(probeSshHost).mockResolvedValue({
      ...reachableProbe,
      reachable: false,
      opensui_installed: false,
      daemon_running: false,
      error: 'Host key verification failed',
      hint: 'The host key is absent from known_hosts. Verify the fingerprint in a terminal before connecting.',
    });
    const card = await hostCard();
    fireEvent.click(within(card).getByRole('button', { name: 'Check server' }));

    expect(await within(card).findByText('Verify the host key before connecting')).toBeTruthy();
    expect(within(card).getByText(/never trusts a new or changed key silently/)).toBeTruthy();
    expect(within(card).getByText('ssh builder')).toBeTruthy();
    expect(within(card).getByRole('button', { name: 'Copy ssh command' })).toBeTruthy();
    expect(document.body.textContent).not.toContain('accept-new');
  });
});

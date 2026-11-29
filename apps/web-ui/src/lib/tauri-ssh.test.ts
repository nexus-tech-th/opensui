import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  installOpensuiOverSsh,
  listSshHosts,
  listSshTunnels,
  probeSshHost,
  startSshTunnel,
  stopSshTunnel,
  TAURI_EVENT_SSH_INSTALL_LOG,
  type SshTunnelInfo,
} from './tauri';

const invoke = vi.hoisted(() => vi.fn());
vi.mock('@tauri-apps/api/core', () => ({ invoke }));

beforeEach(() => {
  invoke.mockReset();
});

describe('SSH deployment Tauri bridge', () => {
  it('uses the exact desktop command names, nested install request, and camelCase tunnel args', async () => {
    invoke.mockResolvedValueOnce([]);
    await expect(listSshHosts()).resolves.toEqual([]);
    expect(invoke).toHaveBeenLastCalledWith('list_ssh_hosts', undefined);

    invoke.mockResolvedValueOnce({ target: 'builder', reachable: true });
    await probeSshHost('builder');
    expect(invoke).toHaveBeenLastCalledWith('probe_ssh_host', { target: 'builder' });

    const installRequest = { target: 'builder', install_service: true, version: null, from_source: false, dry_run: true };
    invoke.mockResolvedValueOnce({ target: 'builder', success: true, service_enabled: false, log_lines: [] });
    await installOpensuiOverSsh(installRequest);
    expect(invoke).toHaveBeenLastCalledWith('install_opensui_over_ssh', { request: installRequest });

    const tunnelInfo: SshTunnelInfo = { target: 'builder', local_port: 4510, remote_port: 4310, local_url: 'http://127.0.0.1:4510', pid: 991, active: true };
    expect(Object.keys(tunnelInfo).sort()).toEqual(['active', 'local_port', 'local_url', 'pid', 'remote_port', 'target']);
    invoke.mockResolvedValueOnce(tunnelInfo);
    await expect(startSshTunnel({ target: 'builder', localPort: 4510, remotePort: 4310 })).resolves.toEqual(tunnelInfo);
    expect(invoke).toHaveBeenLastCalledWith('start_ssh_tunnel', { target: 'builder', localPort: 4510, remotePort: 4310 });

    invoke.mockResolvedValueOnce(true);
    await expect(stopSshTunnel('builder')).resolves.toBe(true);
    expect(invoke).toHaveBeenLastCalledWith('stop_ssh_tunnel', { target: 'builder' });

    invoke.mockResolvedValueOnce([]);
    await expect(listSshTunnels()).resolves.toEqual([]);
    expect(invoke).toHaveBeenLastCalledWith('list_ssh_tunnels', undefined);
  });

  it('exposes the exact live installer log event name', () => {
    expect(TAURI_EVENT_SSH_INSTALL_LOG).toBe('opensui:ssh-install-log');
  });
});

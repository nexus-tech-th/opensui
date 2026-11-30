/**
 * Thin, lazily-loaded bridge to the Tauri v2 shell. The `@tauri-apps/api` modules are only
 * imported when we are actually running inside the desktop app, so the PWA never pays for them.
 */
import { useEffect, useRef } from 'react';

export const TAURI_EVENT_OPEN_NEEDS_YOU = 'opensui://open-needs-you';
export const TAURI_EVENT_OPEN_ROUTE = 'opensui://open-route';
export const TAURI_EVENT_AGENTS_PAUSED = 'opensui://agents-paused';
export const TAURI_EVENT_SSH_INSTALL_LOG = 'opensui:ssh-install-log';

export interface SshHostEntry {
  alias: string;
  hostname?: string | null;
  user?: string | null;
  port?: number | null;
  identity_file?: string | null;
  proxy_jump?: string | null;
  source_file: string;
}

export interface SshHostProbeResult {
  target: string;
  reachable: boolean;
  os?: string | null;
  arch?: string | null;
  has_systemd: boolean;
  opensui_installed: boolean;
  opensui_version?: string | null;
  daemon_running: boolean;
  recommended_mode: string;
  error?: string | null;
  hint?: string | null;
}

export interface SshInstallRequest {
  target: string;
  install_service: boolean;
  version?: string | null;
  from_source: boolean;
  dry_run: boolean;
}

export interface SshInstallResult {
  target: string;
  success: boolean;
  exit_code?: number | null;
  service_enabled: boolean;
  log_lines: string[];
  error?: string | null;
}

export interface SshInstallLogEvent {
  target: string;
  stream: 'stdout' | 'stderr';
  line: string;
}

export interface SshTunnelInfo {
  target: string;
  local_port: number;
  remote_port: number;
  local_url: string;
  pid: number;
  active: boolean;
}

export interface SshTunnelRequest {
  target: string;
  localPort?: number | null;
  remotePort?: number | null;
}

export function isTauriRuntime(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

export async function invokeTauri<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import('@tauri-apps/api/core');
  return invoke<T>(command, args);
}

function loopbackHostname(hostname: string): boolean {
  const host = hostname.trim().toLowerCase().replace(/^\[|\]$/g, '');
  if (host === 'localhost' || host === '::1') return true;
  const ipv4 = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(host);
  if (!ipv4) return false;
  const octets = ipv4.slice(1).map((part) => Number(part));
  return octets.every((part) => part >= 0 && part <= 255) && octets[0] === 127;
}

/** True only for HTTPS URLs and loopback HTTP development/tunnel URLs. */
export function isExternalUrlAllowed(value: string): boolean {
  try {
    const parsed = new URL(value);
    if (parsed.protocol === 'https:') return true;
    return parsed.protocol === 'http:' && loopbackHostname(parsed.hostname);
  } catch {
    return false;
  }
}

/**
 * Opens a user-requested external page outside the webview. The daemon-owned callback or
 * provider page can be sensitive, so non-HTTPS remote URLs are rejected before either bridge.
 */
export async function openExternalUrl(url: string): Promise<void> {
  const target = url.trim();
  if (!target || !isExternalUrlAllowed(target)) {
    throw new Error('Only HTTPS URLs and loopback HTTP URLs can be opened externally');
  }
  if (isTauriRuntime()) {
    const openedByDesktop = await invokeTauri<void>('open_external_url', { url: target }).then(() => true).catch(() => false);
    if (openedByDesktop) return;
  }
  window.open(target, '_blank', 'noopener,noreferrer');
}

export async function listSshHosts(): Promise<SshHostEntry[]> {
  return invokeTauri<SshHostEntry[]>('list_ssh_hosts');
}

export async function probeSshHost(target: string): Promise<SshHostProbeResult> {
  return invokeTauri<SshHostProbeResult>('probe_ssh_host', { target });
}

export async function installOpensuiOverSsh(request: SshInstallRequest): Promise<SshInstallResult> {
  return invokeTauri<SshInstallResult>('install_opensui_over_ssh', { request });
}

export async function startSshTunnel(request: SshTunnelRequest): Promise<SshTunnelInfo> {
  return invokeTauri<SshTunnelInfo>('start_ssh_tunnel', { ...request });
}

export async function stopSshTunnel(target: string): Promise<boolean> {
  return invokeTauri<boolean>('stop_ssh_tunnel', { target });
}

export async function listSshTunnels(): Promise<SshTunnelInfo[]> {
  return invokeTauri<SshTunnelInfo[]>('list_ssh_tunnels');
}

export async function listenTauri(event: string, handler: (payload: unknown) => void): Promise<() => void> {
  const { listen } = await import('@tauri-apps/api/event');
  return listen(event, (message) => handler(message.payload));
}

/** Needs `core:window:allow-start-dragging` in the desktop capability file. */
export async function startWindowDrag(): Promise<void> {
  const { getCurrentWindow } = await import('@tauri-apps/api/window');
  await getCurrentWindow().startDragging();
}

export function useTauriEvent(event: string, handler: (payload: unknown) => void): void {
  const handlerRef = useRef(handler);
  handlerRef.current = handler;

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    listenTauri(event, (payload) => handlerRef.current(payload))
      .then((stop) => {
        if (disposed) stop();
        else unlisten = stop;
      })
      .catch((error: unknown) => {
        console.warn(`OpenSUI could not subscribe to ${event}`, error);
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [event]);
}

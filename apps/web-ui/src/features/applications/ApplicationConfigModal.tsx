import { useEffect, useMemo, useRef, useState, type FormEvent, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { ExternalLink, FlaskConical, KeyRound, Loader2, LockKeyhole, ShieldCheck, X } from 'lucide-react';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { useDropletOccluder } from '../../components/sui-droplet-3d';
import { isExplicitlyLocked } from '../../lib/runtime-config';
import { openExternalUrl } from '../../lib/tauri';
import { cx } from '../../lib/utils';
import { applicationWiringChanged } from '../../lib/wire';
import { ApiError } from '../../lib/api';
import { useWorkspace } from '../../state/workspace';
import type {
  Agent,
  ApplicationAgentAccessMode,
  ApplicationAuthKind,
  ApplicationCatalogEntry,
  ApplicationCredentialField,
  ApplicationTransport,
  ApplicationToolSummary,
  CreateApplicationRequest,
  InstalledApplication,
  UpdateApplicationRequest,
} from '../../types/protocol';
import { applicationError } from './useApplicationsData';
import { copyText } from '../../lib/clipboard';

export type ApplicationEditorTarget =
  | { mode: 'install'; entry: ApplicationCatalogEntry }
  | { mode: 'custom' }
  | { mode: 'edit'; application: InstalledApplication; initialSection?: 'connection' | 'access' };

interface ApplicationConfigModalProps {
  target: ApplicationEditorTarget;
  catalog: ApplicationCatalogEntry[];
  agents: Agent[];
  onClose: () => void;
  reload: () => Promise<boolean>;
  createApplication: (body: CreateApplicationRequest) => Promise<InstalledApplication>;
  updateApplication: (appId: string, body: UpdateApplicationRequest) => Promise<InstalledApplication>;
  probeApplication: (application: InstalledApplication) => Promise<{ application: InstalledApplication; tools: ApplicationToolSummary[]; summary: string }>;
}

function stdioModalAvailability(entry: ApplicationCatalogEntry): { label: string; tone: 'good' | 'warn' | 'bad' | 'accent' } {
  const availability = entry.stdio_availability;
  if (!availability) return { label: 'Daemon check unavailable', tone: 'accent' };
  if (availability.status === 'available') return { label: 'Ready on daemon', tone: 'good' };
  if (availability.status === 'missing_runtime') return { label: 'Daemon runtime missing', tone: 'warn' };
  if (availability.status === 'unsupported_platform') return { label: 'Unsupported daemon OS', tone: 'bad' };
  return { label: 'Provisioning required', tone: 'warn' };
}

function parseArgs(value: string): string[] {
  return value.split('\n').map((line) => line.trim()).filter(Boolean);
}

function createClientRequestId(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') return crypto.randomUUID();
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, (character) => {
    const random = Math.floor(Math.random() * 16);
    const value = character === 'x' ? random : (random & 0x3) | 0x8;
    return value.toString(16);
  });
}

function hasStoredPrefix(application: InstalledApplication, key: string): boolean {
  return Object.prototype.hasOwnProperty.call(application.header_prefixes, key);
}

function authorizationDefaultPrefix(key: string): string {
  return key.toLowerCase() === 'authorization' ? 'Bearer ' : '';
}

function httpPrefixForField(field: ApplicationCredentialField): string {
  return field.header_prefix ?? authorizationDefaultPrefix(field.key);
}

function fieldsForTransport(fields: ApplicationCredentialField[], transport: ApplicationTransport, editing: InstalledApplication | null): ApplicationCredentialField[] {
  return fields.map((field) => {
    const storedPrefix = editing && transport === 'http' && hasStoredPrefix(editing, field.key)
      ? editing.header_prefixes[field.key]
      : null;
    return {
      ...field,
      target: transport === 'http' ? 'header' : 'env',
      header_prefix: transport === 'http' ? storedPrefix ?? httpPrefixForField(field) : null,
    };
  });
}

function synthesizedFields(application: InstalledApplication, transport: ApplicationTransport, entry: ApplicationCatalogEntry | null): ApplicationCredentialField[] {
  return application.credential_keys.map((key) => {
    const catalogField = entry?.credential_fields.find((field) => field.key.toLowerCase() === key.toLowerCase());
    const inheritedPrefix = hasStoredPrefix(application, key)
      ? application.header_prefixes[key]
      : catalogField?.header_prefix ?? authorizationDefaultPrefix(key);
    return {
      key,
      label: catalogField?.label ?? key.replaceAll('_', ' '),
      target: transport === 'http' ? 'header' : 'env',
      header_prefix: transport === 'http' ? inheritedPrefix : null,
      placeholder: 'Enter a new value to rotate',
      required: false,
      help: catalogField?.help ?? null,
    };
  });
}

function accessCountLabel(mode: ApplicationAgentAccessMode, ids: string[]): string {
  return mode === 'all_agents' ? 'All droplets' : `${ids.length} droplets`;
}

function discoveredToolSummary(tools: ApplicationToolSummary[]): string {
  const names = tools.map((tool) => tool.name);
  if (!names.length) return '';
  const shown = names.slice(0, 5).join(', ');
  return names.length > 5 ? `${shown}, +${names.length - 5} more` : shown;
}

export function ApplicationConfigModal({
  target,
  catalog,
  agents,
  onClose,
  reload,
  createApplication,
  updateApplication,
  probeApplication,
}: ApplicationConfigModalProps) {
  const { notify, state } = useWorkspace();
  const [editing, setEditing] = useState(target.mode === 'edit' ? target.application : null);
  const installEntry = target.mode === 'install' ? target.entry : null;
  const entry = installEntry ?? (editing?.slug ? catalog.find((item) => item.slug === editing.slug) ?? null : null);
  const [name, setName] = useState(editing?.name ?? installEntry?.name ?? '');
  const [tagline, setTagline] = useState(editing?.tagline ?? installEntry?.tagline ?? '');
  const [category, setCategory] = useState(editing?.category ?? installEntry?.category ?? 'Custom');
  const [transport, setTransport] = useState<ApplicationTransport>(editing?.transport ?? installEntry?.transport ?? 'http');
  const [allowStdioNetwork, setAllowStdioNetwork] = useState(editing?.allow_stdio_network ?? false);
  const [url, setUrl] = useState(editing?.url ?? installEntry?.default_url ?? '');
  const [command, setCommand] = useState(editing?.command ?? installEntry?.default_command ?? '');
  const [argsText, setArgsText] = useState((editing?.args ?? installEntry?.default_args ?? []).join('\n'));
  const [authKind, setAuthKind] = useState<ApplicationAuthKind>(editing?.auth_kind ?? installEntry?.auth_kind ?? 'none');
  const [enabled, setEnabled] = useState(editing?.enabled ?? true);
  const [accessMode, setAccessMode] = useState<ApplicationAgentAccessMode>(editing?.agent_access_mode ?? 'all_agents');
  const [selectedAgentIds, setSelectedAgentIds] = useState<string[]>(editing?.agent_access_mode === 'selected_agents' ? editing.allowed_agent_ids : []);
  const [clearStoredKeys, setClearStoredKeys] = useState(false);
  const [customCredentialKey, setCustomCredentialKey] = useState(transport === 'http' ? 'Authorization' : 'API_KEY');
  const [customHeaderPrefix, setCustomHeaderPrefix] = useState('Bearer ');
  const [busy, setBusy] = useState<'save' | 'test' | 'reload' | null>(null);
  const [conflict, setConflict] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [probeSummary, setProbeSummary] = useState<string | null>(null);
  const credentialRefs = useRef<Record<string, HTMLInputElement | null>>({});
  const clientRequestIdRef = useRef<string | null>(null);
  if (!clientRequestIdRef.current) clientRequestIdRef.current = createClientRequestId();
  const dialogRef = useRef<HTMLDivElement>(null);
  const overlayRef = useRef<HTMLDivElement>(null);
  const editorIsCurrent = () => dialogRef.current && (state.connectionMode !== 'live' || !isExplicitlyLocked());
  const closeRef = useRef<HTMLButtonElement>(null);
  const accessSectionRef = useRef<HTMLElement>(null);
  const accessScrollDoneRef = useRef(false);
  const showAccessFirst = target.mode === 'edit' && target.initialSection === 'access';
  useDialogFocus(true, onClose, dialogRef, closeRef);
  useDropletOccluder(overlayRef, true);

  useEffect(() => {
    if (!showAccessFirst || accessScrollDoneRef.current) return;
    accessScrollDoneRef.current = true;
    accessSectionRef.current?.scrollIntoView?.({ block: 'start' });
  }, [showAccessFirst]);

  const credentialFields = useMemo<ApplicationCredentialField[]>(() => {
    if (authKind !== 'api_key' && authKind !== 'oauth_link') return [];
    if (entry?.credential_fields.length) return fieldsForTransport(entry.credential_fields, transport, editing);
    if (editing?.credential_keys.length) return synthesizedFields(editing, transport, entry);
    const key = customCredentialKey.trim() || (transport === 'http' ? 'Authorization' : 'API_KEY');
    return [{
      key,
      label: 'Secret value',
      target: transport === 'http' ? 'header' : 'env',
      header_prefix: transport === 'http' ? customHeaderPrefix : null,
      placeholder: 'Paste the secret once',
      required: true,
      help: 'Only the key name is visible after saving.',
    }];
  }, [authKind, customCredentialKey, customHeaderPrefix, editing, entry, transport]);

  const headerPrefixes: Record<string, string> = {};
  for (const field of credentialFields) {
    if (field.target !== 'header') continue;
    const prefix = field.header_prefix ?? '';
    headerPrefixes[field.key] = /^authorization$/i.test(field.key) && /^(basic|bearer)$/i.test(prefix)
      ? `${prefix} ` : prefix;
  }
  const wiring = {
    transport,
    ...(transport === 'stdio' ? { allow_stdio_network: allowStdioNetwork } : {}),
    url: transport === 'http' ? url.trim() : null,
    command: transport === 'stdio' ? command.trim() : null,
    args: transport === 'stdio' ? parseArgs(argsText) : [],
    auth_kind: authKind,
    header_prefixes: headerPrefixes,
  };
  const wiringChanged = editing && applicationWiringChanged(editing, wiring);
  const credentialChangeNotice = 'The connection or authentication settings changed. Clear the stored keys or enter replacement values for every credential field before saving.';

  const replacementCredentialsComplete = () => credentialFields.length > 0 && credentialFields.every((field) => Boolean(credentialRefs.current[field.key]?.value));

  const toggleAgent = (agentId: string) => {
    setSelectedAgentIds((current) => current.includes(agentId) ? current.filter((id) => id !== agentId) : [...current, agentId]);
  };

  const chooseAccessMode = (mode: ApplicationAgentAccessMode) => {
    if (mode === 'selected_agents' && accessMode === 'all_agents') setSelectedAgentIds([]);
    setAccessMode(mode);
  };

  const accessModeKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (!['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'].includes(event.key)) return;
    event.preventDefault();
    const next = accessMode === 'all_agents' ? 'selected_agents' : 'all_agents';
    chooseAccessMode(next);
    event.currentTarget.querySelector<HTMLElement>(`[data-access-mode="${next}"]`)?.focus();
  };

  const validate = (): string | null => {
    if (!name.trim()) return 'Name the application first.';
    if (transport === 'http' && !url.trim()) return 'An HTTP MCP app needs a server URL.';
    if (transport === 'stdio' && !command.trim()) return 'A local stdio MCP app needs a command.';
    if (editing?.has_credentials && wiringChanged && !clearStoredKeys && !replacementCredentialsComplete()) {
      return credentialChangeNotice;
    }
    if (!editing && authKind === 'api_key' && credentialFields.length === 0) return 'This app needs one credential field.';
    return null;
  };

  const collectCredentials = () => {
    const credentials: Record<string, string> = {};
    for (const field of credentialFields) {
      const input = credentialRefs.current[field.key];
      const value = input?.value ?? '';
      if (input) input.value = '';
      if (value) credentials[field.key] = value;
    }
    return credentials;
  };

  // Keep the displayed settings and their revision together. A probe can return
  // a newer operator edit if the application changed while discovery was running.
  const showSavedSettings = (app: InstalledApplication) => {
    setName(app.name);
    setTagline(app.tagline);
    setCategory(app.category);
    setTransport(app.transport);
    setUrl(app.url ?? '');
    setCommand(app.command ?? '');
    setArgsText(app.args.join('\n'));
    setAllowStdioNetwork(app.allow_stdio_network ?? false);
    setAuthKind(app.auth_kind);
    setEnabled(app.enabled);
    setAccessMode(app.agent_access_mode);
    setSelectedAgentIds([...app.allowed_agent_ids]);
    setClearStoredKeys(false);
    setEditing(app);
  };

  const save = async (event: FormEvent | null, probeAfter: boolean) => {
    event?.preventDefault();
    if (conflict) return;
    const validationError = validate();
    if (validationError) {
      setError(validationError);
      return;
    }
    const credentials = collectCredentials();
    const shared = {
      name: name.trim(),
      tagline: tagline.trim() || entry?.tagline || 'Custom MCP application',
      category: category.trim() || entry?.category || 'Custom',
      ...wiring,
      enabled,
      agent_access_mode: accessMode,
      allowed_agent_ids: accessMode === 'selected_agents' ? selectedAgentIds : [],
    };
    setBusy(probeAfter ? 'test' : 'save');
    setError(null);
    setProbeSummary(null);
    try {
      let saved: InstalledApplication;
      if (editing) {
        const body: UpdateApplicationRequest = {
          ...shared,
          base_revision: editing.updated_at,
          ...(clearStoredKeys ? { clear_credentials: true } : Object.keys(credentials).length ? { credentials } : {}),
        };
        saved = await updateApplication(editing.id, body);
      } else {
        const body: CreateApplicationRequest = {
          slug: installEntry?.slug ?? null,
          client_request_id: clientRequestIdRef.current ?? undefined,
          ...shared,
          ...(Object.keys(credentials).length ? { credentials } : {}),
        };
        saved = await createApplication(body);
      }
      if (!editorIsCurrent()) return;
      let tested = false;
      if (probeAfter) {
        showSavedSettings(saved);
        try {
          const probe = await probeApplication(saved);
          if (!editorIsCurrent()) return;
          showSavedSettings(probe.application);
          tested = true;
          const toolSummary = discoveredToolSummary(probe.tools);
          setProbeSummary(`${probe.summary}${toolSummary ? ` Discovered tools: ${toolSummary}` : ''}`);
        } catch (probeError) {
          if (!editorIsCurrent()) return;
          setProbeSummary(`Saved, but the connection test failed: ${applicationError(probeError, 'probe failed')}`);
        }
      }
      notify(`${saved.name} saved${tested ? ' and tested' : ''}.`, 'success');
      if (!probeAfter) onClose();
    } catch (saveError) {
      if (!editorIsCurrent()) return;
      if (editing && saveError instanceof ApiError && (saveError.status === 409 || saveError.status === 428)) {
        setConflict(true);
        setError('Another change was saved first. Reload the directory, then reopen this application to review its current settings.');
      } else {
        setError(applicationError(saveError, 'The application could not be saved.'));
      }
    } finally {
      setBusy(null);
    }
  };

  const copyProvisioningCommand = async (command: string) => {
    if (await copyText(command)) {
      notify('Provisioning command copied.', 'success');
    } else {
      notify('Copy failed — select the provisioning command manually.', 'error');
    }
  };

  const title = editing ? `Configure ${editing.name}` : installEntry ? `Install ${installEntry.name}` : 'Add custom app';
  const storedCredential = editing?.has_credentials;

  const modal = (
    <div ref={overlayRef} data-theme={state.theme} className="fixed inset-0 z-[56] flex items-end justify-center bg-slate-950/45 p-3 backdrop-blur-[3px] sm:items-center" role="presentation" onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
      <div ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="application-editor-title" tabIndex={-1} className="card studio-dialog flex max-h-[calc(100dvh-1.5rem)] w-full max-w-2xl flex-col overflow-hidden p-0 shadow-pop sm:max-h-[92vh]">
        <div className="flex items-start justify-between gap-3 border-b border-line px-4 py-3">
          <div className="min-w-0">
            <h2 id="application-editor-title" className="section-title flex items-start gap-2"><ShieldCheck className="mt-0.5 size-4 shrink-0 text-accent" /> <span className="min-w-0 break-words tracking-normal [word-spacing:0.12em]">{title}</span></h2>
            <p className="hint mt-0.5">Connection metadata is editable; secret values are write-only and brokered by the Vault.</p>
          </div>
          <button ref={closeRef} type="button" onClick={onClose} className="ghost-button size-11 md:size-9" aria-label="Close application editor"><X className="size-4" /></button>
        </div>
        <form onSubmit={(event) => void save(event, false)} className="flex min-h-0 flex-1 flex-col overflow-hidden">
          <div className="grid min-h-0 flex-1 gap-4 overflow-y-auto p-4">
          {entry && (
            <div className="inset flex items-center gap-3 p-3">
              <span className="grid size-11 shrink-0 place-items-center rounded-2xl text-2xl shadow-inner" style={{ background: `${entry.icon_color}22` }} aria-hidden>{entry.icon_emoji}</span>
              <div className="min-w-0">
                <div className="text-[13px] font-semibold break-words text-ink">{entry.name} <span className="font-normal text-ink-3">by {entry.creator_name}</span></div>
                <div className="mt-0.5 text-xs leading-relaxed break-words text-ink-2">{entry.description}</div>
              </div>
            </div>
          )}

          <section className="grid gap-3" aria-label="Application connection">
            <div className="grid gap-3 sm:grid-cols-2">
              <label className="field-label">Name
                <input value={name} onChange={(event) => setName(event.target.value)} className="field" required maxLength={80} />
              </label>
              <label className="field-label">Category
                <input value={category} onChange={(event) => setCategory(event.target.value)} className="field" maxLength={60} />
              </label>
            </div>
            <label className="field-label">Tagline
              <textarea value={tagline} onChange={(event) => setTagline(event.target.value)} className="field min-h-16 resize-none" maxLength={120} placeholder="What can droplets do with it?" rows={2} />
            </label>
            <div className="grid gap-3 sm:grid-cols-2">
              <label className="field-label">Transport
                <select value={transport} disabled={Boolean(installEntry)} onChange={(event) => {
                  const next = event.target.value as ApplicationTransport;
                  setTransport(next);
                  setAllowStdioNetwork(false);
                  setCustomCredentialKey(next === 'http' ? 'Authorization' : 'API_KEY');
                }} className="field">
                  <option value="http">HTTP MCP</option>
                  <option value="stdio">Local stdio</option>
                </select>
              </label>
              <label className="field-label">Authentication
                <select value={authKind} disabled={Boolean(installEntry)} onChange={(event) => setAuthKind(event.target.value as ApplicationAuthKind)} className="field">
                  <option value="none">Open / no credentials</option>
                  <option value="api_key">API key in Vault</option>
                  <option value="oauth_link">OAuth / browser link</option>
                  <option value="local">Local app trust</option>
                </select>
              </label>
            </div>
            {installEntry && <p className="hint -mt-1">Catalog apps keep their reviewed transport and authentication method fixed.</p>}
            {transport === 'http' ? (
              <label className="field-label">MCP server URL
                <input value={url} onChange={(event) => setUrl(event.target.value)} className="field font-mono" inputMode="url" placeholder="https://mcp.example.com/mcp" required />
              </label>
            ) : (
              <div className="grid gap-3 sm:grid-cols-2">
                <label className="field-label sm:col-span-2">Command
                  <textarea value={command} onChange={(event) => { setCommand(event.target.value); setAllowStdioNetwork(false); }} className="field min-h-20 resize-none font-mono break-all" placeholder="/usr/local/bin/mcp-server" required rows={command.length > 60 ? 5 : 2} />
                </label>
                <label className="field-label">Arguments · one per line
                  <textarea value={argsText} onChange={(event) => { setArgsText(event.target.value); setAllowStdioNetwork(false); }} className="field min-h-20 font-mono" />
                </label>
                <label className="flex min-h-11 items-start gap-2">
                  <input type="checkbox" checked={allowStdioNetwork} onChange={(event) => setAllowStdioNetwork(event.target.checked)} aria-describedby="stdio-network-help" className="mt-1 size-4 shrink-0 accent-[var(--accent)]" />
                  <span>Allow this command to use the daemon host's network
                    <span id="stdio-network-help" className="hint block">The process can reach local services and send its Vault credentials to any destination. Leave this off for offline tools.</span>
                  </span>
                </label>
              </div>
            )}
          </section>

          {transport === 'stdio' && entry?.stdio_provisioning && (
            <section className="inset grid gap-2.5 p-3" aria-label="Provisioned stdio runtime">
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="chip" data-tone={stdioModalAvailability(entry).tone}>{stdioModalAvailability(entry).label}</span>
                <span className="chip">npm {entry.stdio_provisioning.npm_package}@{entry.stdio_provisioning.npm_version}</span>
                <span className="chip">Node {entry.stdio_provisioning.minimum_node_version}+</span>
              </div>
              <p className="text-[13px] leading-relaxed text-ink-2">
                This local stdio server runs on the <strong>OpenSUI daemon host</strong>, which may be a remote Linux machine rather than this browser or phone. The daemon needs Linux user namespaces, Bubblewrap, and <code>prlimit</code>. Its pinned npm tree must be provisioned once as a read-only versioned artifact; OpenSUI never runs <code>npx -y</code> or resolves dependencies during probes or tool calls.
              </p>
              {entry.stdio_availability?.detail && <p className="rounded-xl bg-warn-soft px-3 py-2 text-[12.5px] text-warn">{entry.stdio_availability.detail}</p>}
              <div className="grid gap-1 rounded-xl bg-sunken px-3 py-2">
                <span className="text-[11px] font-semibold text-ink-3">Run once on the daemon host</span>
                <div className="flex flex-wrap items-center gap-2">
                  <code className="min-w-0 flex-1 font-mono text-[12px] break-all text-ink">{entry.stdio_provisioning.provision_command}</code>
                  <button type="button" onClick={() => void copyProvisioningCommand(entry.stdio_provisioning!.provision_command)} className="ghost-button min-h-11 px-2 text-xs md:min-h-8">Copy</button>
                </div>
                <span className="break-all font-mono text-[11px] text-ink-3">{entry.stdio_provisioning.executable_path}</span>
              </div>
            </section>
          )}

          <section className="inset grid gap-3 p-3" aria-label="Vault credentials">
            <div className="flex items-start gap-2">
              <LockKeyhole className="mt-0.5 size-4 shrink-0 text-accent" />
              <div>
                <h3 className="text-[13px] font-semibold text-ink">Vault-backed credentials</h3>
                <p className="hint mt-0.5">The browser sends each key once to the OpenSUI daemon for Vault storage. The daemon injects it only when the configured MCP server is used; the form clears secret values on save.</p>
              </div>
            </div>
            {authKind === 'oauth_link' && (
              <div className="flex flex-wrap items-center gap-2 rounded-xl bg-accent-soft px-3 py-2 text-[13px] text-accent">
                <span className="min-w-0 flex-1">Provider setup is external. Open the provider documentation to configure access, then store an operator-supplied bearer credential when that provider offers one. OpenSUI does not start an OAuth sign-in automatically.</span>
                {(entry?.docs_url ?? entry?.website_url) && (
                  <button type="button" onClick={() => void openExternalUrl(entry?.docs_url ?? entry?.website_url ?? '').catch(() => notify('OpenSUI only opens secure provider documentation links externally.', 'error'))} className="outline-button min-h-11 px-2.5 text-xs md:min-h-8">
                    <ExternalLink className="size-3.5" /> Provider setup docs
                  </button>
                )}
              </div>
            )}
            {storedCredential && <div className="chip w-fit" data-tone="good"><KeyRound className="size-3" /> Stored in Vault (enter a new value to rotate)</div>}
            {storedCredential && wiringChanged && (
              <div className="rounded-xl bg-warn-soft px-3 py-2 text-[13px] text-warn">
                {credentialChangeNotice}
              </div>
            )}
            {authKind === 'api_key' || credentialFields.length > 0 ? (
              <>
                {!entry && !editing?.credential_keys.length && (
                  <div className="grid gap-3 sm:grid-cols-2">
                    <label className="field-label">Credential key
                      <input value={customCredentialKey} onChange={(event) => setCustomCredentialKey(event.target.value)} className="field font-mono" placeholder="Authorization or API_KEY" />
                    </label>
                    {transport === 'http' && (
                      <label className="field-label">Header prefix
                        <input value={customHeaderPrefix} onChange={(event) => setCustomHeaderPrefix(event.target.value)} className="field" placeholder="Leave empty for a raw API key" />
                      </label>
                    )}
                  </div>
                )}
                {credentialFields.map((field) => (
                  <label key={field.key} className="field-label">{field.label}{field.required && !storedCredential ? <span className="text-bad"> *</span> : null}
                    <input
                      ref={(node) => { credentialRefs.current[field.key] = node; }}
                      type="password"
                      autoComplete="off"
                      className="field font-mono"
                      placeholder={storedCredential ? 'Enter new value to rotate' : field.placeholder}
                      disabled={clearStoredKeys}
                      aria-describedby={`credential-help-${field.key}`}
                    />
                    <span id={`credential-help-${field.key}`} className="hint">{field.target === 'header' ? `HTTP header · ${field.header_prefix || 'raw value'}` : 'stdio environment'} · write-only{field.help ? ` · ${field.help}` : ''}</span>
                  </label>
                ))}
              </>
            ) : <div className="text-[13px] text-ink-3">No static secret fields are needed for this authentication kind.</div>}
            {storedCredential && (
              <label className="flex min-h-11 items-center gap-2 text-[13px] text-ink-2">
                <input type="checkbox" checked={clearStoredKeys} onChange={(event) => setClearStoredKeys(event.target.checked)} className="size-4 accent-[var(--accent)]" />
                Clear stored keys
              </label>
            )}
          </section>

          <section className="grid gap-2" aria-label="Droplet access" ref={accessSectionRef}>
            <div>
              <h3 className="text-[13px] font-semibold text-ink">Droplet access</h3>
              <p className="hint mt-0.5">Children can never widen this scope. Selected droplets receive brokered tools without seeing credentials.</p>
            </div>
            <div role="radiogroup" aria-label="Droplet access mode" className="segmented w-fit max-w-full" onKeyDown={accessModeKeyDown}>
              {(['all_agents', 'selected_agents'] as const).map((mode) => (
                <button key={mode} type="button" role="radio" data-access-mode={mode} aria-checked={accessMode === mode} tabIndex={accessMode === mode ? 0 : -1} onClick={() => chooseAccessMode(mode)} className={cx('min-h-11 md:min-h-8', accessMode === mode && 'bg-surface text-ink shadow-sm')}>
                  {mode === 'all_agents' ? 'All droplets' : 'Selected droplets'}
                </button>
              ))}
            </div>
            {accessMode === 'selected_agents' && (
              <div className="grid max-h-64 gap-1 overflow-y-auto rounded-xl border border-line p-2 sm:grid-cols-2">
                {agents.map((agent) => (
                  <label key={agent.id} className="flex min-h-11 items-center gap-2 rounded-lg px-2 text-[13px] text-ink-2 hover:bg-hover">
                    <input type="checkbox" checked={selectedAgentIds.includes(agent.id)} onChange={() => toggleAgent(agent.id)} className="size-4 accent-[var(--accent)]" />
                    <span className="min-w-0 flex-1 leading-snug break-words">{agent.name} <span className="text-ink-3">· {agent.role_title}</span></span>
                  </label>
                ))}
                {agents.length === 0 && <div className="p-2 text-[13px] text-ink-3">No droplets are loaded yet.</div>}
              </div>
            )}
            <div className="hint">Effective scope: {accessCountLabel(accessMode, selectedAgentIds)}{accessMode === 'selected_agents' && selectedAgentIds.length === 0 ? ' — all droplets denied' : ''}</div>
          </section>

          <label className="flex min-h-11 items-center gap-2 text-[13px] text-ink-2">
            <input type="checkbox" checked={enabled} onChange={(event) => setEnabled(event.target.checked)} className="size-4 accent-[var(--accent)]" />
            Enabled for brokered droplet use
          </label>
          {error && <div role="alert" className="rounded-xl bg-bad-soft px-3 py-2 text-[13px] break-words text-bad">{error}</div>}
          {probeSummary && <div role="status" className="rounded-xl bg-accent-soft px-3 py-2 text-[13px] break-words text-accent">{probeSummary}</div>}
          </div>
          <footer className="flex shrink-0 flex-wrap justify-end gap-2 border-t border-line bg-surface px-4 py-3">
            <button type="button" onClick={onClose} className="ghost-button min-h-11 px-3 max-sm:hidden">Cancel</button>
            {conflict && <button type="button" disabled={busy !== null} className="cute-button min-h-11 px-4 max-sm:w-full" onClick={async () => {
              setBusy('reload');
              const refreshed = await reload();
              if (!editorIsCurrent()) return;
              setBusy(null);
              if (refreshed) onClose();
              else setError('The directory could not be refreshed. Retry when the daemon is available.');
            }}>Reload directory</button>}
            <button type="button" disabled={busy !== null || conflict} onClick={() => void save(null, true)} className="outline-button min-h-11 px-3 max-sm:flex-1">
              {busy === 'test' ? <Loader2 className="size-3.5 animate-spin" /> : <FlaskConical className="size-3.5" />} Save and test
            </button>
            <button type="submit" disabled={busy !== null || conflict} className={cx('cute-button min-h-11 px-4 max-sm:flex-1', busy === 'save' && 'opacity-80')}>
              {busy === 'save' ? <Loader2 className="size-3.5 animate-spin" /> : <ShieldCheck className="size-3.5" />} {editing ? 'Save changes' : installEntry ? 'Install app' : 'Add app'}
            </button>
          </footer>
        </form>
      </div>
    </div>
  );

  if (typeof document === 'undefined') return null;
  return createPortal(modal, document.body);
}

import { useCallback, useEffect, useMemo, useRef, useState, type FormEvent, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from 'react';
import { CheckCircle2, CircleAlert, CloudCog, FlaskConical, KeyRound, Loader2, LogIn, LogOut, MoreHorizontal, Package2, Plus, RefreshCw, Settings2, Trash2, X } from 'lucide-react';
import { useDialogFocus } from '../../hooks/useDialogFocus';
import { useDismissable } from '../../hooks/useDismissable';
import { useDropletOccluder } from '../../components/sui-droplet-3d';
import { api } from '../../lib/api';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { CreateProviderInstanceRequest, ProviderCatalogEntry, ProviderInstance, UpdateProviderInstanceRequest } from '../../types/protocol';
import { useProviderInstances } from '../providers/useProviderInstances';
import { AcpRegistryManager } from './AcpRegistryManager';
import { ProviderLoginModal } from './ProviderLoginModal';

const REASONING_EFFORTS = ['low', 'medium', 'high', 'xhigh', 'max'] as const;
const BUILTIN_ORDER = ['claude-code', 'codex', 'devin', 'gemini', 'opencode', 'open-code', 'ollama', 'local'];

type ProvidersHubTab = 'accounts' | 'registry';

const PROVIDER_TABS: Array<{ key: ProvidersHubTab; label: string }> = [
  { key: 'accounts', label: 'Connected accounts & providers' },
  { key: 'registry', label: 'ACP agent registry' },
];

type EditorTarget =
  | { mode: 'create'; entry: ProviderCatalogEntry | null }
  | { mode: 'edit'; instance: ProviderInstance; entry: ProviderCatalogEntry | null };

function errorMessage(error: unknown, fallback: string): string {
  return error instanceof Error && error.message ? error.message : fallback;
}

function providerKey(value: string): string {
  return value.toLowerCase().replaceAll('_', '-');
}

function isBuiltInQuickProvider(entry: ProviderCatalogEntry): boolean {
  const key = providerKey(entry.provider_id);
  return BUILTIN_ORDER.includes(key) || ['cli', 'builtin', 'local_endpoint'].includes(entry.category);
}

function binaryLabel(instance: ProviderInstance, entry?: ProviderCatalogEntry | null): { label: string; tone?: 'good' | 'warn' | 'accent' } {
  if (instance.auth_method === 'local_endpoint' || instance.base_url) return { label: 'Endpoint', tone: 'accent' };
  return { label: entry?.binary_available ? 'CLI ready' : 'Not installed', tone: entry?.binary_available ? 'good' : 'warn' };
}

function authLabel(instance: ProviderInstance): { label: string; tone?: 'good' | 'warn' | 'bad' | 'accent' } {
  if (instance.auth_state === 'signed_in') return { label: instance.account_label ? `Signed in · ${instance.account_label}` : 'Signed in', tone: 'good' };
  if (instance.has_api_key) return { label: 'Vault API key', tone: 'good' };
  if (instance.auth_state === 'pending') return { label: 'Sign-in pending', tone: 'accent' };
  if (instance.auth_state === 'expired') return { label: 'Expired', tone: 'warn' };
  if (instance.auth_state === 'error') return { label: 'Error', tone: 'bad' };
  return { label: 'Sign-in required', tone: 'warn' };
}

function compactBody<T extends object>(body: T): T {
  const record = body as Record<string, unknown>;
  for (const key of Object.keys(record)) {
    if (record[key] === undefined || record[key] === '') delete record[key];
  }
  return body;
}

function ProviderEditor({ target, catalog, onClose, onSaved }: {
  target: EditorTarget;
  catalog: ProviderCatalogEntry[];
  onClose: () => void;
  onSaved: (instance: ProviderInstance) => void;
}) {
  const { state, notify } = useWorkspace();
  const editing = target.mode === 'edit' ? target.instance : null;
  const initialEntry = target.entry ?? catalog[0] ?? null;
  const [providerId, setProviderId] = useState(editing?.provider_id ?? initialEntry?.provider_id ?? '');
  const entry = catalog.find((item) => item.provider_id === providerId) ?? (target.mode === 'edit' ? target.entry : null) ?? null;
  const [displayName, setDisplayName] = useState(editing?.display_name ?? initialEntry?.display_name ?? '');
  const [baseUrl, setBaseUrl] = useState(editing?.base_url ?? initialEntry?.default_base_url ?? '');
  const [defaultModel, setDefaultModel] = useState(editing?.default_model ?? initialEntry?.models[0] ?? '');
  const [effort, setEffort] = useState(editing?.default_reasoning_effort ?? 'high');
  const [enabled, setEnabled] = useState(editing?.enabled ?? true);
  const [isDefault, setIsDefault] = useState(editing?.is_default ?? false);
  const [busy, setBusy] = useState<'save' | 'probe' | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [probeSummary, setProbeSummary] = useState<string | null>(null);
  const keyRef = useRef<HTMLInputElement>(null);
  const dialogRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  useDialogFocus(true, onClose, dialogRef, closeRef);

  const acpAgents = (state.acpRegistry?.agents ?? []).filter((agent) => agent.installed && !agent.disabled);
  const endpoint = entry?.supports_base_url || /ollama|local|openai|custom/i.test(providerId) || Boolean(baseUrl);
  const models = entry?.models ?? [];

  const save = async (event: FormEvent, probeAfter = false) => {
    event.preventDefault();
    const key = keyRef.current?.value ?? '';
    if (keyRef.current) keyRef.current.value = '';
    setBusy(probeAfter ? 'probe' : 'save');
    setError(null);
    setProbeSummary(null);
    try {
      const shared = {
        display_name: displayName.trim() || entry?.display_name || providerId,
        base_url: endpoint ? baseUrl.trim() || null : null,
        default_model: defaultModel.trim() || null,
        default_reasoning_effort: effort,
        enabled,
        is_default: isDefault,
        ...(key ? { api_key: key } : {}),
      };
      let saved: ProviderInstance;
      if (editing) {
        const body = compactBody({ ...shared } as UpdateProviderInstanceRequest);
        saved = (await api.updateProviderInstance(editing.id, body)).instance;
      } else {
        const body = compactBody({
          provider_id: providerId,
          auth_method: entry?.default_auth_method ?? (endpoint ? 'local_endpoint' : 'cli_hosted'),
          ...shared,
        } as CreateProviderInstanceRequest);
        saved = (await api.createProviderInstance(body as CreateProviderInstanceRequest)).instance;
      }
      let probeCompleted = false;
      if (probeAfter) {
        try {
          const probe = await api.probeProviderInstance(saved.id);
          saved = probe.instance;
          probeCompleted = true;
          setProbeSummary(`${probe.summary}${probe.discovered_models.length ? ` · models: ${probe.discovered_models.join(', ')}` : ''}`);
        } catch (probeError) {
          notify(`${saved.display_name} saved, but probing failed: ${errorMessage(probeError, 'probe failed')}`, 'error');
        }
      }
      onSaved(saved);
      notify(`${saved.display_name} saved${probeCompleted ? ' and probed' : ''}.`, 'success');
      // Keep the dialog open after "Save & discover models" so the user can inspect the discovered models summary.
      if (!probeAfter) onClose();
    } catch (saveError) {
      setError(errorMessage(saveError, 'Provider account could not be saved.'));
    } finally {
      setBusy(null);
    }
  };

  const probeExisting = async () => {
    if (!editing) return;
    setBusy('probe');
    setError(null);
    try {
      const probe = await api.probeProviderInstance(editing.id);
      onSaved(probe.instance);
      setProbeSummary(`${probe.summary}${probe.discovered_models.length ? ` · models: ${probe.discovered_models.join(', ')}` : ''}`);
    } catch (probeError) {
      setError(errorMessage(probeError, 'Provider probe failed.'));
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="fixed inset-0 z-[74] flex items-center justify-center bg-slate-950/45 p-3 backdrop-blur-[3px]" role="presentation" onMouseDown={(event) => event.target === event.currentTarget && onClose()}>
      <div ref={dialogRef} role="dialog" aria-modal="true" aria-labelledby="provider-editor-title" tabIndex={-1} className="card max-h-[92vh] w-full max-w-xl overflow-y-auto p-0 shadow-pop">
        <div className="flex items-start justify-between gap-3 border-b border-line px-4 py-3">
          <div className="min-w-0">
            <h2 id="provider-editor-title" className="section-title flex items-center gap-2"><Settings2 className="size-4 shrink-0 text-accent" /> {editing ? <span className="min-w-0 break-words [overflow-wrap:anywhere]">Configure {editing.display_name}</span> : 'Add provider'}</h2>
            <p className="hint mt-0.5">Built-in CLI, local OpenAI-compatible endpoint, or an installed ACP agent.</p>
          </div>
          <button ref={closeRef} type="button" onClick={onClose} className="ghost-button size-9" aria-label="Close provider editor"><X className="size-4" /></button>
        </div>
        <form onSubmit={(event) => void save(event)} className="grid gap-3 p-4">
          {!editing && (
            <label className="field-label">Provider type
              <select value={providerId} onChange={(event) => {
                const next = catalog.find((item) => item.provider_id === event.target.value) ?? null;
                setProviderId(event.target.value);
                setDisplayName(next?.display_name ?? event.target.value);
                setBaseUrl(next?.default_base_url ?? '');
                setDefaultModel(next?.models[0] ?? '');
              }} className="field pointer-coarse:h-11">
                {catalog.map((item) => <option key={item.provider_id} value={item.provider_id}>{item.display_name}{item.category === 'local_endpoint' ? ' — local/custom endpoint' : ''}</option>)}
                {acpAgents.map((agent) => {
                  const id = agent.provider_id || `acp:${agent.id}`;
                  return <option key={id} value={id}>{agent.name} — installed ACP agent</option>;
                })}
                {!providerId && <option value="">Choose a provider</option>}
              </select>
            </label>
          )}
          <div className="grid gap-3 sm:grid-cols-2">
            <label className="field-label">Display name
              <input value={displayName} onChange={(event) => setDisplayName(event.target.value)} className="field pointer-coarse:h-11" placeholder={entry?.display_name ?? 'Provider account'} />
            </label>
            <label className="field-label">Default effort
              <select value={effort} onChange={(event) => setEffort(event.target.value)} className="field pointer-coarse:h-11">
                {REASONING_EFFORTS.map((item) => <option key={item} value={item}>{item}</option>)}
              </select>
            </label>
          </div>
          {endpoint && (
            <label className="field-label">Base URL <span className="font-normal text-ink-3">OpenAI-compatible endpoint</span>
              <input value={baseUrl} onChange={(event) => setBaseUrl(event.target.value)} spellCheck={false} placeholder="http://127.0.0.1:11434/v1" className="field font-mono text-[12.5px] pointer-coarse:h-11" />
            </label>
          )}
          <label className="field-label">Default model
            {models.length > 0 ? (
              <select value={defaultModel} onChange={(event) => setDefaultModel(event.target.value)} className="field pointer-coarse:h-11">
                {defaultModel && !models.includes(defaultModel) && <option value={defaultModel}>{defaultModel} (current)</option>}
                {models.map((model) => <option key={model} value={model}>{model}</option>)}
              </select>
            ) : (
              <input value={defaultModel} onChange={(event) => setDefaultModel(event.target.value)} spellCheck={false} placeholder="model id" className="field font-mono pointer-coarse:h-11" />
            )}
          </label>
          <label className="field-label">
            <span className="flex items-center gap-1.5"><KeyRound className="size-3.5 text-accent" /> API key <span className="font-normal text-ink-3">optional, write-only vault</span></span>
            <input ref={keyRef} type="password" autoComplete="off" spellCheck={false} placeholder={editing?.has_api_key ? 'Stored — paste only to rotate' : 'Paste once, never shown again'} className="field font-mono pointer-coarse:h-11" />
          </label>
          <div className="flex flex-wrap gap-3">
            <label className="flex min-h-11 items-center gap-2 text-[13px] font-medium text-ink-2"><input type="checkbox" checked={enabled} onChange={(event) => setEnabled(event.target.checked)} className="size-4 accent-[var(--accent-bright)]" /> Enabled</label>
            <label className="flex min-h-11 items-center gap-2 text-[13px] font-medium text-ink-2"><input type="checkbox" checked={isDefault} onChange={(event) => setIsDefault(event.target.checked)} className="size-4 accent-[var(--accent-bright)]" /> Default account for provider</label>
          </div>
          {error && <div role="alert" className="rounded-xl bg-bad-soft px-3 py-2 text-[13px] break-words text-bad">{error}</div>}
          {probeSummary && <div role="status" className="rounded-xl bg-good-soft px-3 py-2 text-[13px] break-words text-good">{probeSummary}</div>}
          <div className="flex flex-wrap justify-end gap-2 border-t border-line pt-3">
            {editing && <button type="button" onClick={() => void probeExisting()} disabled={busy !== null} className="outline-button min-h-11 px-3"><FlaskConical className={cx('size-4', busy === 'probe' && 'animate-pulse')} /> Test /models</button>}
            {!editing && endpoint && <button type="button" onClick={(event) => void save(event, true)} disabled={busy !== null || !providerId} className="outline-button min-h-11 px-3"><FlaskConical className="size-4" /> Save & discover models</button>}
            <button type="button" onClick={onClose} className="outline-button min-h-11 px-3">Cancel</button>
            <button type="submit" disabled={busy !== null || !providerId} className="cute-button min-h-11 px-4">{busy ? 'Working…' : editing ? 'Save provider' : 'Add provider'}</button>
          </div>
        </form>
      </div>
    </div>
  );
}

type ProviderPrimaryAction = 'sign-in' | 're-auth' | 'retest' | 'continue-sign-in' | 'configure';

function primaryActionFor(instance: ProviderInstance): ProviderPrimaryAction {
  if (instance.auth_state === 'expired') return 're-auth';
  if (instance.auth_state === 'error') return 'retest';
  if (instance.auth_state === 'pending') return 'continue-sign-in';
  if (instance.auth_state === 'signed_in') return 'configure';
  return 'sign-in';
}

function primaryActionMeta(action: ProviderPrimaryAction): { label: string; icon: ReactNode } {
  if (action === 're-auth') return { label: 'Re-auth', icon: <LogIn className="size-3.5" /> };
  if (action === 'retest') return { label: 'Retest', icon: <FlaskConical className="size-3.5" /> };
  if (action === 'continue-sign-in') return { label: 'Continue sign-in', icon: <LogIn className="size-3.5" /> };
  if (action === 'configure') return { label: 'Configure', icon: <Settings2 className="size-3.5" /> };
  return { label: 'Sign in', icon: <LogIn className="size-3.5" /> };
}

function ProviderMenuItem({ label, detail, icon, onClick, disabled, danger = false }: {
  label: string;
  detail?: string;
  icon?: ReactNode;
  onClick: () => void;
  disabled?: boolean;
  danger?: boolean;
}) {
  return (
    <button
      type="button"
      role="menuitem"
      onClick={onClick}
      disabled={disabled}
      className={cx(
        'ghost-button h-auto min-h-11 w-full items-start justify-start gap-2 px-2.5 py-2 text-left text-[13px] md:min-h-9',
        danger ? 'text-bad hover:bg-bad-soft!' : 'text-ink',
      )}
    >
      {icon}
      <span className="min-w-0 flex-1">
        <span className="block truncate">{label}</span>
        {detail && <span className="block truncate text-[11px] font-normal text-ink-3">{detail}</span>}
      </span>
    </button>
  );
}

function ProviderActionsMenu({ instance, primaryAction, busyAction, onSignIn, onConfigure, onProbe, onLogout, onRemove }: {
  instance: ProviderInstance;
  primaryAction: ProviderPrimaryAction;
  busyAction: string | null;
  onSignIn: () => void;
  onConfigure: () => void;
  onProbe: () => void;
  onLogout: () => void;
  onRemove: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const close = useCallback(() => {
    setOpen(false);
    setConfirmRemove(false);
  }, []);
  useDismissable(open, close, panelRef, triggerRef);
  useDropletOccluder(panelRef, open);

  useEffect(() => {
    if (!open) return;
    panelRef.current?.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)')?.focus();
  }, [open]);

  const busy = busyAction !== null;
  const probing = busyAction === `probe:${instance.id}`;
  const removing = busyAction === `remove:${instance.id}`;
  const signingOut = busyAction === `logout:${instance.id}`;
  const canSignOut = instance.auth_state === 'signed_in' || instance.has_api_key;
  const signInLabel = canSignOut ? 'Re-auth' : 'Sign in';
  const signActionIsPrimary = primaryAction === 'sign-in' || primaryAction === 're-auth' || primaryAction === 'continue-sign-in';

  const choose = (action: () => void) => {
    close();
    action();
    triggerRef.current?.focus();
  };

  const menuKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const keys = ['ArrowDown', 'ArrowUp', 'Home', 'End'];
    if (!keys.includes(event.key)) return;
    event.preventDefault();
    const items = Array.from(panelRef.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)') ?? []);
    if (items.length === 0) return;
    const current = items.indexOf(document.activeElement as HTMLElement);
    const next = event.key === 'Home'
      ? 0
      : event.key === 'End'
        ? items.length - 1
        : (current + (event.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length;
    items[next]?.focus();
  };

  return (
    <div className="relative shrink-0">
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((value) => !value)}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`More actions for ${instance.display_name}`}
        title="More actions"
        className="ghost-button size-11 md:size-9"
      >
        <MoreHorizontal className="size-4" />
      </button>
      {open && (
        <div ref={panelRef} role="menu" aria-label={`Actions for ${instance.display_name}`} onKeyDown={menuKeyDown} className="popover-panel absolute top-full right-0 z-50 mt-1.5 w-60 p-1.5">
          {!signActionIsPrimary && (
            <ProviderMenuItem
              label={signInLabel}
              detail={instance.enabled ? 'Open the provider sign-in flow' : 'Enable this account before signing in'}
              icon={<LogIn className="mt-0.5 size-4 shrink-0 text-ink-3" />}
              disabled={!instance.enabled}
              onClick={() => choose(onSignIn)}
            />
          )}
          {primaryAction !== 'configure' && (
            <ProviderMenuItem
              label="Configure / API key"
              detail="Endpoint, model, vault key, default flags"
              icon={<KeyRound className="mt-0.5 size-4 shrink-0 text-ink-3" />}
              onClick={() => choose(onConfigure)}
            />
          )}
          {primaryAction !== 'retest' && (
            <ProviderMenuItem
              label={probing ? 'Testing connection…' : 'Test connection'}
              detail="Probe the provider without exposing secrets"
              icon={probing ? <Loader2 className="mt-0.5 size-4 shrink-0 animate-spin text-accent" /> : <FlaskConical className="mt-0.5 size-4 shrink-0 text-ink-3" />}
              disabled={busy}
              onClick={() => choose(onProbe)}
            />
          )}
          {canSignOut && (
            <ProviderMenuItem
              label={signingOut ? 'Signing out…' : 'Sign out'}
              detail="Vault keys stay hidden and are never exported"
              icon={<LogOut className="mt-0.5 size-4 shrink-0 text-ink-3" />}
              disabled={busy}
              onClick={() => choose(onLogout)}
            />
          )}
          <div role="separator" className="mx-1.5 my-1 border-t border-line" />
          <ProviderMenuItem
            label={removing ? 'Removing…' : confirmRemove ? 'Confirm remove' : 'Remove…'}
            detail={confirmRemove ? 'Second explicit click deletes this account' : 'Requires a second confirmation click'}
            icon={<Trash2 className="mt-0.5 size-4 shrink-0 text-bad" />}
            disabled={busy}
            danger
            onClick={() => {
              if (!confirmRemove) {
                setConfirmRemove(true);
                return;
              }
              choose(onRemove);
            }}
          />
        </div>
      )}
    </div>
  );
}

function ProviderInstanceRow({ instance, entry, busyAction, onSignIn, onConfigure, onProbe, onLogout, onRemove }: {
  instance: ProviderInstance;
  entry: ProviderCatalogEntry | undefined;
  busyAction: string | null;
  onSignIn: () => void;
  onConfigure: () => void;
  onProbe: () => void;
  onLogout: () => void;
  onRemove: () => void;
}) {
  const binary = binaryLabel(instance, entry);
  const auth = authLabel(instance);
  const primaryAction = primaryActionFor(instance);
  const primary = primaryActionMeta(primaryAction);
  const busy = busyAction !== null;
  const probing = busyAction === `probe:${instance.id}`;

  const runPrimary = () => {
    if (primaryAction === 'configure') onConfigure();
    else if (primaryAction === 'retest') onProbe();
    else onSignIn();
  };

  return (
    <li data-provider-instance={instance.id} className="card min-w-0 p-3 shadow-none">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="min-w-0 break-words text-[14px] font-semibold text-ink [overflow-wrap:anywhere]">{instance.display_name}</span>
            {instance.is_default && <span className="chip" data-tone="accent">default</span>}
            {!instance.enabled && <span className="chip">disabled</span>}
          </div>
          <div className="mt-1 flex flex-wrap gap-x-2 gap-y-1 text-[11.5px] text-ink-3">
            <span className="font-mono break-all">{instance.provider_id}</span>
            {instance.base_url && <span className="max-w-full font-mono break-all">{instance.base_url}</span>}
            {instance.default_model && <span className="break-words">model {instance.default_model}</span>}
            {instance.default_reasoning_effort && <span className="break-words">effort {instance.default_reasoning_effort}</span>}
            {instance.last_checked_at && <span>checked {timeAgo(instance.last_checked_at)}</span>}
          </div>
          <div className="mt-2 flex flex-wrap gap-1.5">
            <span className="chip whitespace-normal" data-tone={binary.tone}>{binary.label}</span>
            <span className="chip whitespace-normal [overflow-wrap:anywhere]" data-tone={auth.tone}>{auth.tone === 'good' && <CheckCircle2 className="size-3 shrink-0" />}{auth.label}</span>
          </div>
          {instance.last_error && <p className="mt-2 rounded-lg bg-bad-soft px-2.5 py-1.5 text-xs break-words text-bad [overflow-wrap:anywhere]">{instance.last_error}</p>}
        </div>
        <div className="flex shrink-0 content-start items-start justify-end gap-1.5 max-sm:w-full">
          <button
            type="button"
            onClick={runPrimary}
            disabled={(primaryAction !== 'configure' && primaryAction !== 'retest' && !instance.enabled) || (primaryAction === 'retest' && busy)}
            className={cx(
              primaryAction === 'configure' ? 'outline-button' : 'cute-button',
              'min-h-11 px-3 text-xs max-sm:flex-1 md:min-h-9',
            )}
          >
            {primaryAction === 'retest' && probing ? <Loader2 className="size-3.5 animate-spin" /> : primary.icon}
            {primaryAction === 'retest' && probing ? 'Retesting…' : primary.label}
          </button>
          <ProviderActionsMenu
            instance={instance}
            primaryAction={primaryAction}
            busyAction={busyAction}
            onSignIn={onSignIn}
            onConfigure={onConfigure}
            onProbe={onProbe}
            onLogout={onLogout}
            onRemove={onRemove}
          />
        </div>
      </div>
    </li>
  );
}

export function ProvidersHubCard() {
  const { state, notify, loadAcpRegistry } = useWorkspace();
  const live = state.connectionMode === 'live';
  const providers = useProviderInstances(true);
  const [tab, setTab] = useState<ProvidersHubTab>('accounts');
  const [loginInstance, setLoginInstance] = useState<ProviderInstance | null>(null);
  const [editor, setEditor] = useState<EditorTarget | null>(null);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const providerTabRefs = useRef<Array<HTMLButtonElement | null>>([]);

  useEffect(() => {
    if (live && !state.acpRegistry) void loadAcpRegistry();
  }, [live, loadAcpRegistry, state.acpRegistry]);

  const entriesById = useMemo(() => new Map(providers.catalog.map((entry) => [entry.provider_id, entry])), [providers.catalog]);
  const configuredIds = new Set(providers.instances.map((instance) => instance.provider_id));
  const quickRank = (entry: ProviderCatalogEntry) => {
    const index = BUILTIN_ORDER.indexOf(providerKey(entry.provider_id));
    return index === -1 ? BUILTIN_ORDER.length : index;
  };
  const quickEntries = providers.unsupported ? [] : providers.catalog
    .filter((entry) => isBuiltInQuickProvider(entry) && !configuredIds.has(entry.provider_id))
    .sort((a, b) => quickRank(a) - quickRank(b) || a.display_name.localeCompare(b.display_name));
  const offlineReason = 'Offline demo: provider setup is read-only until the daemon connection is live.';
  const addProviderBlockReason = !live
    ? offlineReason
    : providers.unsupported
      ? 'This daemon does not expose provider accounts yet. Upgrade the daemon to add one here.'
      : providers.catalog.length === 0
        ? 'No provider types have been reported by the daemon yet.'
        : null;

  const selectProviderTab = (next: ProvidersHubTab, focus = false) => {
    setTab(next);
    if (focus) {
      const index = PROVIDER_TABS.findIndex((item) => item.key === next);
      providerTabRefs.current[index]?.focus();
    }
  };

  const onProviderTabKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const keys = ['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End'];
    if (!keys.includes(event.key)) return;
    event.preventDefault();
    const currentIndex = PROVIDER_TABS.findIndex((item) => item.key === tab);
    const nextIndex = event.key === 'Home'
      ? 0
      : event.key === 'End'
        ? PROVIDER_TABS.length - 1
        : (currentIndex + (event.key === 'ArrowRight' || event.key === 'ArrowDown' ? 1 : -1) + PROVIDER_TABS.length) % PROVIDER_TABS.length;
    selectProviderTab(PROVIDER_TABS[nextIndex].key, true);
  };

  const refreshProviders = () => {
    if (!live) {
      notify(offlineReason, 'info');
      return;
    }
    if (!providers.loading) void providers.reload();
  };

  const openCreateEditor = (entry: ProviderCatalogEntry | null) => {
    if (addProviderBlockReason) {
      notify(addProviderBlockReason, 'info');
      return;
    }
    setEditor({ mode: 'create', entry });
  };

  const refreshAfterInstance = useCallback((_instance: ProviderInstance) => {
    void providers.reload();
  }, [providers.reload]);

  const runProbe = async (instance: ProviderInstance) => {
    setBusyAction(`probe:${instance.id}`);
    try {
      const probe = await api.probeProviderInstance(instance.id);
      notify(probe.summary, 'success');
      await providers.reload();
    } catch (error) {
      notify(errorMessage(error, `Unable to probe ${instance.display_name}`), 'error');
    } finally {
      setBusyAction(null);
    }
  };

  const runLogout = async (instance: ProviderInstance) => {
    setBusyAction(`logout:${instance.id}`);
    try {
      await api.logoutProviderInstance(instance.id);
      notify(`${instance.display_name} signed out. Vault keys are not shown or exported.`, 'success');
      await providers.reload();
    } catch (error) {
      notify(errorMessage(error, `Unable to sign out ${instance.display_name}`), 'error');
    } finally {
      setBusyAction(null);
    }
  };

  const runRemove = async (instance: ProviderInstance) => {
    setBusyAction(`remove:${instance.id}`);
    try {
      await api.deleteProviderInstance(instance.id);
      notify(`${instance.display_name} removed.`, 'success');
      await providers.reload();
    } catch (error) {
      notify(errorMessage(error, `Unable to remove ${instance.display_name}`), 'error');
    } finally {
      setBusyAction(null);
    }
  };

  return (
    <section className="card min-w-0 p-4 md:col-span-2" aria-labelledby="providers-hub-title">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1 basis-56">
          <h2 id="providers-hub-title" className="section-title flex items-center gap-2"><CloudCog className="size-4 shrink-0 text-accent" /> Providers & accounts</h2>
          <div className="hint mt-0.5">T3-Code-style sign-in, endpoint discovery, vault keys, and the official ACP agent registry.</div>
        </div>
        <div className="flex shrink-0 flex-wrap items-center justify-end gap-2">
          {!live && <span className="chip" data-tone="accent">demo read-only</span>}
          {providers.unsupported && <span className="chip" data-tone="warn">daemon upgrade needed</span>}
          <button type="button" onClick={refreshProviders} aria-disabled={!live || providers.loading} className="ghost-button h-8 px-2.5 text-xs">
            <RefreshCw className={cx('size-3.5', providers.loading && 'animate-spin')} /> Refresh
          </button>
        </div>
      </div>

      <div className="mt-4 grid grid-cols-1 gap-1 rounded-xl bg-sunken p-1 sm:grid-cols-2" role="tablist" aria-label="Provider settings tabs" onKeyDown={onProviderTabKeyDown}>
        {PROVIDER_TABS.map((item, index) => {
          const selected = tab === item.key;
          return (
            <button
              key={item.key}
              ref={(node) => { providerTabRefs.current[index] = node; }}
              type="button"
              role="tab"
              id={`providers-tab-${item.key}`}
              aria-selected={selected}
              aria-controls={`providers-panel-${item.key}`}
              tabIndex={selected ? 0 : -1}
              onClick={() => selectProviderTab(item.key)}
              className={cx(
                'min-h-11 min-w-0 rounded-[10px] px-3 py-1.5 text-center text-[13px] leading-tight font-semibold whitespace-normal transition-colors',
                selected ? 'bg-surface text-ink shadow-sm' : 'text-ink-2 hover:bg-hover hover:text-ink',
              )}
            >
              {item.label}
            </button>
          );
        })}
      </div>

      {tab === 'registry' ? (
        <div role="tabpanel" id="providers-panel-registry" aria-labelledby="providers-tab-registry" className="mt-4 min-w-0">
          <AcpRegistryManager />
        </div>
      ) : (
        <div role="tabpanel" id="providers-panel-accounts" aria-labelledby="providers-tab-accounts" className="mt-4 grid min-w-0 gap-4">
          {!live && (
            <div id="providers-offline-note" className="inset flex items-start gap-2 border-dashed p-3 text-[13px] text-ink-2">
              <CircleAlert className="mt-0.5 size-4 shrink-0 text-accent" />
              <span>Offline demo: provider setup is read-only. Start <code className="md-inline-code">opensui serve</code> and refresh to connect real accounts.</span>
            </div>
          )}
          {providers.loading && (
            <div className="inset flex items-center gap-2 p-3 text-[13px] text-ink-2" role="status">
              <Loader2 className="size-4 shrink-0 animate-spin text-accent" /> Loading provider accounts…
            </div>
          )}
          {providers.error && <div role="alert" className="rounded-xl bg-bad-soft px-3 py-2 text-[13px] break-words text-bad">{providers.error}</div>}
          {providers.unsupported && live && (
            <div className="inset flex items-start gap-2 p-3 text-[13px] text-ink-2">
              <CircleAlert className="mt-0.5 size-4 shrink-0 text-warn" />
              This daemon does not expose the provider instances API yet. Legacy detected CLIs are shown below; upgrade the daemon for in-app sign-in.
            </div>
          )}

          {providers.unsupported && live && (
            <div className="min-w-0">
              <div className="eyebrow mb-2">Legacy detected CLIs</div>
              <div className="grid gap-2 sm:grid-cols-2 xl:grid-cols-3">
                {state.providers.filter((provider) => provider.provider_id !== 'mock').map((provider) => (
                  <div key={provider.provider_id} className="inset min-w-0 p-3">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="min-w-0 break-words text-[13px] font-semibold text-ink">{provider.display_name}</span>
                      <span className="chip whitespace-normal" data-tone={provider.binary_available ? 'good' : 'warn'}>{provider.binary_available ? 'CLI ready' : 'Not installed'}</span>
                    </div>
                    <p className="hint mt-1 text-ink-2">Detected by the legacy provider probe. Upgrade the daemon to manage sign-in from this page.</p>
                  </div>
                ))}
              </div>
            </div>
          )}

          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="eyebrow">Connected accounts</div>
            <button
              type="button"
              onClick={() => openCreateEditor(providers.catalog[0] ?? null)}
              aria-disabled={Boolean(addProviderBlockReason)}
              aria-describedby={!live ? 'providers-offline-note' : undefined}
              title={addProviderBlockReason ?? 'Add provider'}
              className={cx(addProviderBlockReason ? 'outline-button border-dashed text-ink-2' : 'cute-button', 'h-9 px-3')}
            >
              <Plus className="size-4" /> Add provider
            </button>
          </div>

          {providers.instances.length === 0 && !providers.loading && (
            <div className="inset p-4 text-center text-[13px] text-ink-2">
              <span className="mx-auto block max-w-md break-words">
                {live
                  ? 'No provider accounts configured yet. Pick a quick setup card below or add a custom endpoint.'
                  : 'No real provider accounts are connected in this offline demo. When the daemon is live, quick setup cards and custom endpoints are available here.'}
              </span>
            </div>
          )}

          <ul className="grid min-w-0 gap-2">
            {providers.instances.map((instance) => (
              <ProviderInstanceRow
                key={instance.id}
                instance={instance}
                entry={entriesById.get(instance.provider_id)}
                busyAction={busyAction}
                onSignIn={() => setLoginInstance(instance)}
                onConfigure={() => setEditor({ mode: 'edit', instance, entry: entriesById.get(instance.provider_id) ?? null })}
                onProbe={() => void runProbe(instance)}
                onLogout={() => void runLogout(instance)}
                onRemove={() => void runRemove(instance)}
              />
            ))}
          </ul>

          {quickEntries.length > 0 && (
            <div className="min-w-0">
              <div className="eyebrow mb-2">Quick setup</div>
              <div className="grid gap-2 sm:grid-cols-2 xl:grid-cols-3">
                {quickEntries.map((entry) => (
                  <button
                    key={entry.provider_id}
                    type="button"
                    onClick={() => openCreateEditor(entry)}
                    aria-disabled={Boolean(addProviderBlockReason)}
                    aria-describedby={!live ? 'providers-offline-note' : undefined}
                    title={addProviderBlockReason ?? `Set up ${entry.display_name}`}
                    className={cx(
                      'card group min-w-0 p-3 text-left shadow-none',
                      addProviderBlockReason ? 'border-dashed bg-sunken' : 'transition-transform hover:-translate-y-0.5',
                    )}
                  >
                    <span className="flex min-w-0 items-start gap-2">
                      <span className="grid size-9 shrink-0 place-items-center rounded-xl bg-accent-soft text-accent"><Package2 className="size-4" /></span>
                      <span className="min-w-0 flex-1">
                        <span className="block break-words text-[13px] font-semibold text-ink [overflow-wrap:anywhere]">{entry.display_name}</span>
                        <span className="mt-0.5 block break-words text-[11.5px] leading-snug text-ink-2">{entry.description}</span>
                      </span>
                    </span>
                    <span className="mt-2 flex flex-wrap gap-1.5">
                      <span className="chip whitespace-normal" data-tone={entry.binary_available ? 'good' : entry.default_auth_method === 'local_endpoint' ? 'accent' : 'warn'}>{entry.default_auth_method === 'local_endpoint' ? 'Endpoint' : entry.binary_available ? 'CLI ready' : 'Not installed'}</span>
                      <span className="chip whitespace-normal" data-tone={live ? undefined : 'accent'}>{live ? '1-click setup' : 'demo read-only'}</span>
                    </span>
                  </button>
                ))}
              </div>
            </div>
          )}
        </div>
      )}

      {loginInstance && <ProviderLoginModal instance={loginInstance} onClose={() => setLoginInstance(null)} onInstance={refreshAfterInstance} />}
      {editor && <ProviderEditor target={editor} catalog={providers.catalog} onClose={() => setEditor(null)} onSaved={refreshAfterInstance} />}
    </section>
  );
}

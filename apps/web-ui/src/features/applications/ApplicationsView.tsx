import { useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from 'react';
import { Blocks, Check, ChevronDown, CircleAlert, Copy, ExternalLink, FlaskConical, KeyRound, LayoutGrid, Loader2, MoreHorizontal, Plus, RefreshCw, Search, Settings2, ShieldCheck, Trash2 } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { useDropletOccluder } from '../../components/sui-droplet-3d';
import { EmptyState } from '../../components/ui/EmptyState';
import { Page, PageHeader, Stat } from '../../components/ui/primitives';
import { isExplicitlyLocked } from '../../lib/runtime-config';
import { openExternalUrl } from '../../lib/tauri';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { ApplicationCatalogEntry, ApplicationStatus, InstalledApplication } from '../../types/protocol';
import { ApplicationConfigModal, type ApplicationEditorTarget } from './ApplicationConfigModal';
import { ApplicationToolPermissions } from './ApplicationToolPermissions';
import { applicationError, useApplicationsData, type ApplicationsData } from './useApplicationsData';

const CATEGORY_FILTERS = [
  { value: 'all', label: 'All' },
  { value: 'coding', label: 'Coding' },
  { value: 'productivity', label: 'Productivity' },
  { value: 'design', label: 'Design' },
  { value: 'data_analytics', label: 'Data and analytics' },
  { value: 'research', label: 'Research' },
  { value: 'documents', label: 'Documents' },
  { value: 'automation', label: 'Automation' },
] as const;

type ApplicationTab = 'installed' | 'directory';
type PrimaryAction = 'credentials' | 'test' | 'configure' | 'enable';

function editorKey(target: ApplicationEditorTarget): string {
  if (target.mode === 'install') return `install:${target.entry.slug}`;
  if (target.mode === 'custom') return 'custom';
  return `edit:${target.application.id}:${target.initialSection ?? 'connection'}`;
}

function statusMeta(status: ApplicationStatus): { label: string; tone?: 'good' | 'warn' | 'bad' | 'accent' } {
  if (status === 'connected') return { label: 'Connected', tone: 'good' };
  if (status === 'needs_credentials') return { label: 'Needs credentials', tone: 'warn' };
  if (status === 'disabled') return { label: 'Disabled' };
  if (status === 'error') return { label: 'Error', tone: 'bad' };
  return { label: 'Not tested', tone: 'accent' };
}

function authKindLabel(entry: ApplicationCatalogEntry): string {
  if (entry.auth_kind === 'api_key') return 'API key';
  if (entry.auth_kind === 'oauth_link') return 'OAuth link';
  if (entry.auth_kind === 'local') return 'Local CLI';
  return 'Open';
}

function categoryLabel(category: string): string {
  const known = CATEGORY_FILTERS.find((item) => item.value === category);
  if (known) return known.label;
  const readable = category.replaceAll('_', ' ').trim();
  return readable ? readable.charAt(0).toUpperCase() + readable.slice(1) : 'Uncategorized';
}

function primaryActionFor(application: InstalledApplication): PrimaryAction {
  if (!application.enabled || application.status === 'disabled') return 'enable';
  if (application.status === 'needs_credentials') return 'credentials';
  if (application.status === 'not_tested' || application.status === 'error') return 'test';
  return 'configure';
}

function primaryMeta(action: PrimaryAction): { label: string; icon: ReactNode } {
  if (action === 'credentials') return { label: 'Add credentials', icon: <KeyRound className="size-3.5" /> };
  if (action === 'test') return { label: 'Test and discover', icon: <FlaskConical className="size-3.5" /> };
  if (action === 'enable') return { label: 'Enable', icon: <Check className="size-3.5" /> };
  return { label: 'Configure', icon: <Settings2 className="size-3.5" /> };
}

function MenuItem({ label, detail, icon, onClick, disabled, danger = false }: {
  label: string;
  detail?: string;
  icon?: ReactNode;
  onClick: () => void;
  disabled?: boolean;
  danger?: boolean;
}) {
  return (
    <button type="button" role="menuitem" onClick={onClick} disabled={disabled} className={cx('ghost-button h-auto min-h-11 w-full items-start justify-start gap-2 px-2.5 py-2 text-left text-[13px] md:min-h-9', danger ? 'text-bad hover:bg-bad-soft!' : 'text-ink')}>
      {icon}
      <span className="min-w-0 flex-1">
        <span className="block leading-snug [overflow-wrap:anywhere]">{label}</span>
        {detail && <span className="block whitespace-normal text-[11px] leading-snug font-normal text-ink-3 [overflow-wrap:anywhere]">{detail}</span>}
      </span>
    </button>
  );
}

function ApplicationActionsMenu({ application, primaryAction, busyAction, onProbe, onConfigure, onAccess, onToggleEnabled, onRemove }: {
  application: InstalledApplication;
  primaryAction: PrimaryAction;
  busyAction: string | null;
  onProbe: () => void;
  onConfigure: () => void;
  onAccess: () => void;
  onToggleEnabled: () => void;
  onRemove: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const close = () => {
    setOpen(false);
    setConfirmRemove(false);
  };
  useDismissable(open, close, panelRef, triggerRef);
  useDropletOccluder(panelRef, open);

  useEffect(() => {
    if (open) panelRef.current?.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)')?.focus();
  }, [open]);

  const choose = (action: () => void) => {
    close();
    action();
    triggerRef.current?.focus();
  };
  const busy = busyAction !== null;
  const probing = busyAction === `probe:${application.id}`;
  const removing = busyAction === `remove:${application.id}`;
  const keyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
    event.preventDefault();
    const items = Array.from(panelRef.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)') ?? []);
    if (!items.length) return;
    const current = items.indexOf(document.activeElement as HTMLElement);
    const next = event.key === 'Home' ? 0 : event.key === 'End' ? items.length - 1 : (current + (event.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length;
    items[next]?.focus();
  };

  return (
    <div className="relative shrink-0">
      <button ref={triggerRef} type="button" onClick={() => setOpen((value) => !value)} aria-haspopup="menu" aria-expanded={open} aria-label={`More actions for ${application.name}`} title="More actions" className="ghost-button size-11 md:size-9">
        <MoreHorizontal className="size-4" />
      </button>
      {open && (
        <div ref={panelRef} role="menu" aria-label={`Actions for ${application.name}`} onKeyDown={keyDown} className="popover-panel absolute top-full right-0 z-50 mt-1.5 max-h-[calc(100dvh-6rem)] w-64 overflow-y-auto p-1.5 max-md:fixed max-md:top-auto max-md:right-3 max-md:bottom-[calc(4rem+env(safe-area-inset-bottom))] max-md:left-3 max-md:mt-0 max-md:w-auto">
          {primaryAction !== 'test' && <MenuItem label={probing ? 'Testing and discovering…' : 'Test and discover'} detail={application.enabled ? 'Probe through the Vault-brokered MCP gateway' : 'Enable this app before testing'} icon={probing ? <Loader2 className="mt-0.5 size-4 shrink-0 animate-spin text-accent" /> : <FlaskConical className="mt-0.5 size-4 shrink-0 text-ink-3" />} disabled={busy || !application.enabled} onClick={() => choose(onProbe)} />}
          {primaryAction !== 'configure' && primaryAction !== 'credentials' && <MenuItem label="Configure" detail="Endpoint, transport, and write-only credentials" icon={<KeyRound className="mt-0.5 size-4 shrink-0 text-ink-3" />} onClick={() => choose(onConfigure)} />}
          <MenuItem label="Droplet access" detail="Choose which droplets may use these tools" icon={<ShieldCheck className="mt-0.5 size-4 shrink-0 text-ink-3" />} onClick={() => choose(onAccess)} />
          {primaryAction !== 'enable' && <MenuItem label={application.enabled ? 'Disable' : 'Enable'} detail={application.enabled ? 'Pause tool access without deleting keys' : 'Resume brokered tool access'} icon={<Check className="mt-0.5 size-4 shrink-0 text-ink-3" />} disabled={busy} onClick={() => choose(onToggleEnabled)} />}
          <div role="separator" className="mx-1.5 my-1 border-t border-line" />
          <MenuItem label={removing ? 'Removing…' : confirmRemove ? 'Confirm remove' : 'Remove…'} detail={confirmRemove ? 'Second explicit click deletes this app' : 'Requires a second confirmation click'} icon={<Trash2 className="mt-0.5 size-4 shrink-0 text-bad" />} disabled={busy} danger onClick={() => {
            if (!confirmRemove) {
              setConfirmRemove(true);
              return;
            }
            choose(onRemove);
          }} />
        </div>
      )}
    </div>
  );
}

function InstalledApplicationCard({ application, entry, busyAction, loadAgentTools, saveAgentTools, reloadApplications, onProbe, onConfigure, onAccess, onToggleEnabled, onRemove }: {
  application: InstalledApplication;
  entry: ApplicationCatalogEntry | undefined;
  busyAction: string | null;
  loadAgentTools: ApplicationsData['getApplicationAgentTools'];
  saveAgentTools: ApplicationsData['putApplicationAgentTools'];
  reloadApplications: ApplicationsData['reload'];
  onProbe: () => void;
  onConfigure: () => void;
  onAccess: () => void;
  onToggleEnabled: () => void;
  onRemove: () => void;
}) {
  const status = statusMeta(application.status);
  const action = primaryActionFor(application);
  const primary = primaryMeta(action);
  const probing = busyAction === `probe:${application.id}`;
  const enabling = busyAction === `toggle:${application.id}`;
  const [toolsOpen, setToolsOpen] = useState(false);
  const [toolsLoadedOnce, setToolsLoadedOnce] = useState(false);
  const iconColor = entry?.icon_color ?? '#38bdf8';
  const icon = entry?.icon_emoji ?? '🧩';
  const commandText = application.command ? [application.command, ...application.args].join(' ') : null;
  const hasToolsPanel = application.discovered_tools.length > 0 || application.last_probed_at !== null;
  const primaryBusy = (action === 'test' && probing) || (action === 'enable' && enabling);
  const primaryDisabled = action === 'test' ? probing || !application.enabled : action === 'enable' ? enabling : false;
  const runPrimary = () => {
    if (action === 'test') onProbe();
    else if (action === 'enable') onToggleEnabled();
    else onConfigure();
  };

  return (
    <li data-application-id={application.id} className="card p-3 shadow-none">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1 basis-64">
          <div className="flex items-start gap-3">
            <span className="grid size-11 shrink-0 place-items-center rounded-2xl border border-line text-2xl shadow-inner" style={{ background: `${iconColor}22` }} aria-hidden>{icon}</span>
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="min-w-0 text-[14px] font-semibold break-words text-ink">{application.name}</span>
                <span className="chip" data-tone="accent">{application.transport === 'http' ? 'HTTP MCP' : 'Local stdio'}</span>
                <span className="chip" data-tone={status.tone}>{status.label}</span>
              </div>
              <p className="mt-0.5 text-[12.5px] break-words text-ink-2">{application.tagline}</p>
              <div className="mt-1 flex flex-wrap gap-x-2 gap-y-1 text-[11.5px] text-ink-3">
                {application.url && <span className="max-w-full truncate font-mono" title={application.url}>{application.url}</span>}
                {commandText && <span className="max-w-full truncate font-mono" title={commandText}>{commandText}</span>}
                {application.last_probed_at && <span>tested {timeAgo(application.last_probed_at)}</span>}
              </div>
              <div className="mt-2 flex flex-wrap gap-1.5">
                {application.has_credentials && <span className="chip" data-tone="good"><KeyRound className="size-3" /> Vault key stored</span>}
                <span className="chip" data-tone="iris">{application.agent_access_mode === 'all_agents' ? 'All droplets' : `${application.allowed_agent_ids.length} droplets`}</span>
                <span className="chip" data-tone={application.discovered_tools.length ? 'good' : undefined}>{application.discovered_tools.length} tools</span>
              </div>
            </div>
          </div>
        </div>
        <div className="flex shrink-0 content-start items-start justify-end gap-1.5 max-lg:w-full">
          <button type="button" onClick={runPrimary} disabled={primaryDisabled} className={cx(action === 'configure' ? 'outline-button' : 'cute-button', 'min-h-11 px-3 text-xs max-lg:flex-1 md:min-h-9')}>
            {primaryBusy ? <Loader2 className="size-3.5 animate-spin" /> : primary.icon}
            {action === 'test' && probing ? 'Testing…' : action === 'enable' && enabling ? 'Enabling…' : primary.label}
          </button>
          <ApplicationActionsMenu application={application} primaryAction={action} busyAction={busyAction} onProbe={onProbe} onConfigure={onConfigure} onAccess={onAccess} onToggleEnabled={onToggleEnabled} onRemove={onRemove} />
        </div>
      </div>
      {application.last_error && (
        <p role="alert" className="mt-3 flex items-start gap-2 rounded-lg bg-bad-soft px-2.5 py-1.5 text-xs break-words text-bad">
          <CircleAlert className="mt-0.5 size-3.5 shrink-0" aria-hidden />
          <span className="min-w-0 flex-1">{application.last_error}</span>
        </p>
      )}
      {hasToolsPanel && (
        <details open={toolsOpen} className="mt-3 rounded-xl border border-line bg-sunken/60 px-3 py-1.5">
          <summary onClick={(event) => {
            event.preventDefault();
            const next = !toolsOpen;
            setToolsOpen(next);
            if (next) setToolsLoadedOnce(true);
          }} className="flex min-h-11 cursor-pointer list-none items-center gap-1.5 text-[12.5px] font-semibold text-ink-2 md:min-h-8">
            <ChevronDown className={cx('size-3.5 transition-transform', toolsOpen && 'rotate-180')} /> Discovered tools{' '}({application.discovered_tools.length})
          </summary>
          {toolsLoadedOnce && <ApplicationToolPermissions application={application} loadAgentTools={loadAgentTools} saveAgentTools={saveAgentTools} reloadApplications={reloadApplications} />}
        </details>
      )}
    </li>
  );
}

function StarterPrompts({ entry, onCopy }: { entry: ApplicationCatalogEntry; onCopy: (prompt: string, id: string) => void }) {
  const [expanded, setExpanded] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const prompts = expanded ? entry.prompts : entry.prompts.slice(0, 1);
  if (!entry.prompts.length) return null;
  return (
    <div className="mt-3">
      <button type="button" onClick={() => setExpanded((value) => !value)} aria-expanded={expanded} className="ghost-button min-h-11 px-1 text-xs md:min-h-8">
        <ChevronDown className={cx('size-3.5 transition-transform', expanded && 'rotate-180')} /> {expanded ? 'Hide starter prompts' : `${entry.prompts.length} starter prompts`}
      </button>
      <div className="mt-1 flex flex-wrap gap-1.5">
        {prompts.map((prompt) => (
          <button key={prompt.id} type="button" onClick={() => {
            onCopy(prompt.text, prompt.id);
            setCopiedId(prompt.id);
            window.setTimeout(() => setCopiedId((current) => current === prompt.id ? null : current), 1_600);
          }} className="chip-button max-w-full items-start justify-start py-1.5 text-left whitespace-normal" aria-label={`Copy starter prompt: ${prompt.text}`} title={prompt.text}>
            {copiedId === prompt.id ? <Check className="mt-0.5 size-3 shrink-0 text-good" /> : <Copy className="mt-0.5 size-3 shrink-0" />}
            <span className="min-w-0 break-words">{prompt.text}</span>
          </button>
        ))}
      </div>
    </div>
  );
}

function stdioAvailabilityMeta(entry: ApplicationCatalogEntry): { label: string; tone?: 'good' | 'warn' | 'bad' | 'accent'; detail: string } {
  const availability = entry.stdio_availability;
  if (!entry.stdio_provisioning) return { label: 'Custom stdio', detail: 'Runs on the OpenSUI daemon host.' };
  if (!availability) return { label: 'Daemon host check unavailable', tone: 'accent', detail: 'Provisioned runtime required on the daemon host.' };
  if (availability.status === 'available') return { label: 'Ready on daemon', tone: 'good', detail: availability.detail };
  if (availability.status === 'missing_provisioning') return { label: 'Provisioning required', tone: 'warn', detail: availability.detail };
  if (availability.status === 'missing_runtime') return { label: 'Daemon runtime missing', tone: 'warn', detail: availability.detail };
  return { label: 'Unsupported daemon OS', tone: 'bad', detail: availability.detail };
}

function CatalogCard({ entry, installed, onInstall, onCopy, onOpenDocs }: {
  entry: ApplicationCatalogEntry;
  installed: boolean;
  onInstall: () => void;
  onCopy: (prompt: string, id: string) => void;
  onOpenDocs: (url: string) => void;
}) {
  return (
    <article className="card flex h-full flex-col p-3.5 shadow-none" data-catalog-slug={entry.slug}>
      <div className="flex items-start gap-3">
        <span className="grid size-11 shrink-0 place-items-center rounded-2xl border border-line text-2xl shadow-inner" style={{ background: `${entry.icon_color}22` }} aria-hidden>{entry.icon_emoji}</span>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <h3 className="min-w-0 text-[14px] font-semibold break-words text-ink">{entry.name}</h3>
            <span className="chip" data-tone="accent">{authKindLabel(entry)}</span>
          </div>
          <div className="mt-0.5 text-[11.5px] break-words text-ink-3">by {entry.creator_name} · {categoryLabel(entry.category)}</div>
        </div>
      </div>
      <p className="mt-2.5 text-[12.5px] leading-relaxed break-words text-ink-2">{entry.tagline}</p>
      {entry.transport === 'stdio' && entry.stdio_provisioning && (() => {
        const availability = stdioAvailabilityMeta(entry);
        return (
          <div className="mt-2 rounded-xl border border-line bg-sunken/60 px-2.5 py-2" title={availability.detail}>
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="chip" data-tone={availability.tone}>{availability.label}</span>
              <span className="chip">Linux daemon host</span>
            </div>
            <p className="mt-1 text-[11.5px] leading-relaxed text-ink-3">Runs where the daemon runs — not in this browser. Requires provisioned Node runtime, Bubblewrap, user namespaces, and prlimit; never downloads with npx at probe time.</p>
          </div>
        );
      })()}
      <StarterPrompts entry={entry} onCopy={onCopy} />
      <div className="mt-auto flex flex-wrap items-center gap-1.5 pt-3">
        {installed ? <span className="chip min-h-8" data-tone="good"><Check className="size-3" /> Installed</span> : (
          <button type="button" onClick={onInstall} className="cute-button min-h-11 px-3 text-xs md:min-h-9"><Plus className="size-3.5" /> Install</button>
        )}
        {(entry.docs_url ?? entry.website_url) && (
          <button type="button" onClick={() => onOpenDocs(entry.docs_url ?? entry.website_url ?? '')} className="ghost-button min-h-11 px-2 text-xs md:min-h-9" aria-label={`Open ${entry.name} documentation`}>
            <ExternalLink className="size-3.5" /> Docs
          </button>
        )}
      </div>
    </article>
  );
}

export function ApplicationsView() {
  const { state } = useWorkspace();
  return <ApplicationsPanel key={state.connectionMode} />;
}

function ApplicationsPanel() {
  const { state, notify } = useWorkspace();
  const applicationsData = useApplicationsData();
  const { applications, catalog, loading, error, unsupported } = applicationsData;
  const [tab, setTab] = useState<ApplicationTab>('installed');
  const [query, setQuery] = useState('');
  const [category, setCategory] = useState<(typeof CATEGORY_FILTERS)[number]['value']>('all');
  const [editor, setEditor] = useState<ApplicationEditorTarget | null>(null);
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const defaultTabChosen = useRef(false);
  const active = useRef(true);
  const canNotify = () => active.current && (state.connectionMode !== 'live' || !isExplicitlyLocked());

  useEffect(() => {
    active.current = true;
    return () => { active.current = false; };
  }, []);

  useEffect(() => {
    if (defaultTabChosen.current || loading) return;
    if (applications.length === 0 && catalog.length === 0 && !unsupported && !error) return;
    defaultTabChosen.current = true;
    setTab(applications.length > 0 ? 'installed' : 'directory');
  }, [applications.length, catalog.length, error, loading, unsupported]);

  const entriesBySlug = useMemo(() => new Map(catalog.map((entry) => [entry.slug, entry])), [catalog]);
  const installedSlugs = useMemo(() => new Set(applications.map((application) => application.slug).filter(Boolean)), [applications]);
  const connected = applications.filter((application) => application.status === 'connected').length;
  const toolCount = applications.reduce((sum, application) => sum + application.discovered_tools.length, 0);
  const visibleCatalog = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return catalog.filter((entry) => {
      const matchesCategory = category === 'all' || entry.category === category;
      const text = `${entry.name} ${entry.creator_name} ${entry.tagline} ${entry.description} ${entry.category}`.toLowerCase();
      return matchesCategory && (!needle || text.includes(needle));
    });
  }, [catalog, category, query]);

  const run = async (key: string, success: string, task: () => Promise<unknown>) => {
    setBusyAction(key);
    try {
      await task();
      if (canNotify()) notify(success, 'success');
    } catch (taskError) {
      if (canNotify()) notify(applicationError(taskError, 'The application action failed.'), 'error');
    } finally {
      setBusyAction(null);
    }
  };

  const probe = async (application: InstalledApplication) => {
    setBusyAction(`probe:${application.id}`);
    try {
      const reply = await applicationsData.probeApplication(application);
      if (canNotify()) notify(reply.summary, 'success');
    } catch (probeError) {
      if (canNotify()) notify(applicationError(probeError, `Unable to test ${application.name}.`), 'error');
    } finally {
      setBusyAction(null);
    }
  };
  const toggleEnabled = (application: InstalledApplication) => run(`toggle:${application.id}`, `${application.name} ${application.enabled ? 'disabled' : 'enabled'}.`, () => applicationsData.updateApplication(application.id, { base_revision: application.updated_at, enabled: !application.enabled }));
  const remove = (application: InstalledApplication) => run(`remove:${application.id}`, `${application.name} removed.`, () => applicationsData.deleteApplication(application.id));
  const copyPrompt = async (prompt: string) => {
    try {
      await navigator.clipboard.writeText(prompt);
      notify('Starter prompt copied.', 'success');
    } catch {
      notify('Copy failed — select the prompt text manually.', 'error');
    }
  };
  const openDocs = (url: string) => {
    void openExternalUrl(url).catch(() => notify('OpenSUI only opens secure HTTPS documentation links externally.', 'error'));
  };
  const tabKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
    event.preventDefault();
    const next = tab === 'installed' ? 'directory' : 'installed';
    setTab(next);
    window.setTimeout(() => document.getElementById(`applications-tab-${next}`)?.focus(), 0);
  };

  return (
    <Page width="max-w-[1180px]">
      <PageHeader
        title="Applications"
        subtitle="Connect droplets to real-world tools through OpenSUI's audited, Vault-backed MCP gateway. Keys are brokered at the boundary and never enter agent subprocesses."
        actions={(
          <>
            <div className="max-sm:grid max-sm:w-full max-sm:grid-cols-3 max-sm:gap-1.5 sm:contents">
              <Stat value={applications.length} label="installed" />
              <Stat value={connected} label="connected" tone="good" />
              <Stat value={toolCount} label="tools" tone="accent" />
            </div>
            <button type="button" onClick={() => setEditor({ mode: 'custom' })} className="cute-button min-h-11 px-3.5 max-sm:w-full"><Plus className="size-4" /> Custom app</button>
          </>
        )}
      />

      {unsupported && <div role="alert" className="panel-error flex items-start gap-2 px-3 py-2 text-[13px] text-ink"><CircleAlert className="mt-0.5 size-4 shrink-0 text-warn" /> This daemon does not expose the Applications API yet. Update opensui-server to use the hub.</div>}
      {error && <div role="alert" className="rounded-xl bg-bad-soft px-3 py-2 text-[13px] text-bad">{error}</div>}

      <div className="flex max-w-full gap-1 overflow-x-auto rounded-xl bg-sunken p-1" role="tablist" aria-label="Application sections" onKeyDown={tabKeyDown}>
        <button id="applications-tab-installed" type="button" role="tab" aria-selected={tab === 'installed'} aria-controls="applications-panel-installed" tabIndex={tab === 'installed' ? 0 : -1} onClick={() => setTab('installed')} className={cx('min-h-11 flex-1 rounded-[10px] px-3 text-[13px] font-semibold whitespace-nowrap md:min-h-10', tab === 'installed' ? 'bg-surface text-ink shadow-sm' : 'text-ink-3 hover:text-ink')}>Installed apps ({applications.length})</button>
        <button id="applications-tab-directory" type="button" role="tab" aria-selected={tab === 'directory'} aria-controls="applications-panel-directory" tabIndex={tab === 'directory' ? 0 : -1} onClick={() => setTab('directory')} className={cx('min-h-11 flex-1 rounded-[10px] px-3 text-[13px] font-semibold whitespace-nowrap md:min-h-10', tab === 'directory' ? 'bg-surface text-ink shadow-sm' : 'text-ink-3 hover:text-ink')}>App directory ({catalog.length})</button>
      </div>

      {tab === 'installed' ? (
        <section id="applications-panel-installed" role="tabpanel" aria-labelledby="applications-tab-installed" className="grid gap-3">
          <div className="flex items-center justify-between gap-2">
            <div className="hint">The primary action follows each app's status; everything else stays in the menu.</div>
            <button type="button" onClick={() => void applicationsData.reload()} disabled={loading} className="ghost-button min-h-11 px-2.5 text-xs md:min-h-9"><RefreshCw className={cx('size-3.5', loading && 'animate-spin')} /> Refresh</button>
          </div>
          {loading && applications.length === 0 ? (
            <div role="status" className="card flex min-h-24 items-center justify-center gap-2 p-4 text-[13px] text-ink-2">
              <Loader2 className="size-4 animate-spin text-accent" /> Loading applications…
            </div>
          ) : applications.length === 0 ? (
            unsupported ? null : (
              <EmptyState title="No applications installed yet" mascot="curious" action={<button type="button" onClick={() => setTab('directory')} className="cute-button min-h-11 px-4"><LayoutGrid className="size-4" /> Browse app directory</button>}>
                Give your droplets hands in Linear, Notion, Sentry, design tools, research sources, and document spaces — without handing them raw keys.
              </EmptyState>
            )
          ) : (
            <ul className="grid gap-3">
              {applications.map((application) => (
                <InstalledApplicationCard
                  key={application.id}
                  application={application}
                  entry={application.slug ? entriesBySlug.get(application.slug) : undefined}
                  busyAction={busyAction}
                  loadAgentTools={applicationsData.getApplicationAgentTools}
                  saveAgentTools={applicationsData.putApplicationAgentTools}
                  reloadApplications={applicationsData.reload}
                  onProbe={() => void probe(application)}
                  onConfigure={() => setEditor({ mode: 'edit', application })}
                  onAccess={() => setEditor({ mode: 'edit', application, initialSection: 'access' })}
                  onToggleEnabled={() => void toggleEnabled(application)}
                  onRemove={() => void remove(application)}
                />
              ))}
            </ul>
          )}
        </section>
      ) : (
        <section id="applications-panel-directory" role="tabpanel" aria-labelledby="applications-tab-directory" className="grid gap-3">
          <div className="grid gap-2">
            <label className="field-label max-w-xl">Search the directory
              <span className="relative block">
                <Search className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-ink-3" />
                <input value={query} onChange={(event) => setQuery(event.target.value)} className="field pl-9" placeholder="Search Linear, Notion, research, docs…" disabled={unsupported} />
              </span>
            </label>
            <div className="tab-strip flex max-w-full gap-1.5 overflow-x-auto pb-1" role="group" aria-label="Application categories">
              {CATEGORY_FILTERS.map((item) => (
                <button key={item.value} type="button" aria-pressed={category === item.value} onClick={() => setCategory(item.value)} disabled={unsupported} className="chip-button shrink-0">{item.label}</button>
              ))}
            </div>
          </div>
          {unsupported ? (
            <div className="inset p-4 text-center text-[13px] text-ink-2">The app directory will appear here after the daemon is updated.</div>
          ) : loading && catalog.length === 0 ? (
            <div role="status" className="card flex min-h-24 items-center justify-center gap-2 p-4 text-[13px] text-ink-2">
              <Loader2 className="size-4 animate-spin text-accent" /> Loading the app directory…
            </div>
          ) : visibleCatalog.length === 0 ? (
            <div className="inset p-4 text-center text-[13px] text-ink-2">No apps match that ripple. Try another search or category.</div>
          ) : (
            <div className="grid gap-3 lg:grid-cols-2 xl:grid-cols-3">
              {visibleCatalog.map((entry) => (
                <CatalogCard key={entry.slug} entry={entry} installed={installedSlugs.has(entry.slug)} onInstall={() => setEditor({ mode: 'install', entry })} onCopy={(prompt) => void copyPrompt(prompt)} onOpenDocs={openDocs} />
              ))}
            </div>
          )}
        </section>
      )}

      {editor && (
        <ApplicationConfigModal
          key={editorKey(editor)}
          target={editor}
          catalog={catalog}
          agents={state.agents}
          onClose={() => setEditor(null)}
          reload={applicationsData.reload}
          createApplication={applicationsData.createApplication}
          updateApplication={applicationsData.updateApplication}
          probeApplication={applicationsData.probeApplication}
        />
      )}
    </Page>
  );
}

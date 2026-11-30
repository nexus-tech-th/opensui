import { useEffect, useRef, useState } from 'react';
import { CircleAlert, Loader2 } from 'lucide-react';
import { ApiError } from '../../lib/api';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { InstalledApplication } from '../../types/protocol';
import { applicationError, type ApplicationsData } from './useApplicationsData';

interface ApplicationToolPermissionsProps {
  application: InstalledApplication;
  loadAgentTools: ApplicationsData['getApplicationAgentTools'];
  saveAgentTools: ApplicationsData['putApplicationAgentTools'];
  reloadApplications: ApplicationsData['reload'];
}

type LoadState = 'loading' | 'ready' | 'error' | 'conflict';

const READ_LIKE_TOOL = /(^|[_-])(search|get|list|read|fetch|query|find|lookup)([_-]|$)/;

function sortedExactTools(tools: string[]): string[] {
  return [...new Set(tools)].sort();
}

function sameTools(left: string[], right: string[]): boolean {
  return left.length === right.length && left.every((tool, index) => tool === right[index]);
}

function impactLabel(toolName: string): string {
  return READ_LIKE_TOOL.test(toolName.toLowerCase()) ? 'Read-like action' : 'May affect external services';
}

export function ApplicationToolPermissions({ application, loadAgentTools, saveAgentTools, reloadApplications }: ApplicationToolPermissionsProps) {
  const { notify } = useWorkspace();
  const [loadState, setLoadState] = useState<LoadState>('loading');
  const [serverTools, setServerTools] = useState<string[]>([]);
  const [selectedTools, setSelectedTools] = useState<string[]>([]);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [reloadNonce, setReloadNonce] = useState(0);
  const requestRef = useRef(0);
  const loadedRevision = useRef(application.updated_at);

  useEffect(() => {
    const request = ++requestRef.current;
    setLoadState('loading');
    setLoadError(null);
    setSaveError(null);
    setSaving(false);
    setServerTools([]);
    setSelectedTools([]);
    loadAgentTools(application.id)
      .then((reply) => {
        if (request !== requestRef.current) return;
        const tools = sortedExactTools(reply.tools);
        loadedRevision.current = application.updated_at;
        setServerTools(tools);
        setSelectedTools(tools);
        setLoadState('ready');
      })
      .catch((error) => {
        if (request !== requestRef.current) return;
        setLoadError(applicationError(error, 'Unable to load tool permissions.'));
        setLoadState('error');
      });
    return () => {
      requestRef.current += 1;
    };
  }, [application.id, application.updated_at, loadAgentTools, reloadNonce]);

  const discoveredByName = new Map(application.discovered_tools.map((tool) => [tool.name, tool]));
  const rowNames = sortedExactTools([...discoveredByName.keys(), ...serverTools]);
  const dirty = loadState === 'ready' && !sameTools(selectedTools, serverTools);
  const grantedCount = serverTools.filter((name) => discoveredByName.has(name)).length;
  const hasUnavailableSelection = selectedTools.some((name) => !discoveredByName.has(name));

  const toggleTool = (toolName: string) => {
    setSaveError(null);
    setSelectedTools((current) => current.includes(toolName)
      ? current.filter((tool) => tool !== toolName)
      : sortedExactTools([...current, toolName]));
  };

  const save = async () => {
    if (!dirty || saving || hasUnavailableSelection) return;
    const request = requestRef.current;
    setSaving(true);
    setSaveError(null);
    try {
      const reply = await saveAgentTools(application.id, selectedTools, {
        application_revision: loadedRevision.current,
        tools: serverTools,
      });
      if (request !== requestRef.current) return;
      const tools = sortedExactTools(reply.tools);
      setServerTools(tools);
      setSelectedTools(tools);
      notify(`Tool permissions saved for ${application.name}.`, 'success');
    } catch (error) {
      if (request !== requestRef.current) return;
      if (error instanceof ApiError && error.status === 409) {
        setLoadError('The application or its permissions changed. Reload to review the current tool grants.');
        setLoadState('conflict');
        return;
      }
      setSaveError(applicationError(error, 'Unable to save tool permissions.'));
    } finally {
      if (request === requestRef.current) setSaving(false);
    }
  };

  const reloadPermissions = async () => {
    const request = requestRef.current;
    if (loadState === 'conflict' && !(await reloadApplications())) return;
    if (request === requestRef.current) setReloadNonce((value) => value + 1);
  };

  return (
    <div className="grid gap-2 pb-2" data-tool-permissions={application.id}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h4 className="text-[12.5px] font-semibold text-ink">Tools droplets may use</h4>
        {loadState === 'ready' && <span className="hint" aria-live="polite">{grantedCount} of {discoveredByName.size} discovered tools allowed.</span>}
      </div>
      <p className="hint">
        Exact tool names only. Grants compose with per-droplet application access and Rust permission ceilings; they never widen either. MCP annotations are untrusted, so impact labels are conservative name-based hints.
      </p>
      {loadState === 'loading' && (
        <div role="status" className="flex min-h-11 items-center gap-2 rounded-xl border border-line bg-surface px-3 py-2 text-[13px] text-ink-2">
          <Loader2 className="size-3.5 animate-spin text-accent" /> Loading tool permissions…
        </div>
      )}
      {(loadState === 'error' || loadState === 'conflict') && (
        <div role="alert" className="flex flex-wrap items-center gap-2 rounded-xl bg-bad-soft px-3 py-2 text-[13px] text-bad">
          <CircleAlert className="size-4 shrink-0" />
          <span className="min-w-0 flex-1">{loadError}</span>
          <button type="button" onClick={() => void reloadPermissions()} className="outline-button min-h-11 px-2.5 text-xs md:min-h-8">
            {loadState === 'conflict' ? 'Reload permissions' : 'Retry load'}
          </button>
        </div>
      )}
      {loadState === 'ready' && (
        <>
          {serverTools.length === 0 && (
            <div className="rounded-xl border border-line bg-sunken/70 px-3 py-2 text-[12.5px] text-ink-2">
              No tools currently allowed — the engine default is deny all.
            </div>
          )}
          {rowNames.length > 0 ? (
            <ul className="grid max-h-96 gap-1.5 overflow-y-auto pr-0.5">
              {rowNames.map((toolName) => {
                const discovered = discoveredByName.get(toolName);
                const externalImpact = impactLabel(toolName) !== 'Read-like action';
                const checked = selectedTools.includes(toolName);
                return (
                  <li key={toolName} className="rounded-lg bg-surface px-2.5 py-2">
                    <label className="flex min-h-11 items-start gap-2 text-[13px] text-ink-2">
                      <input
                        type="checkbox"
                        checked={checked}
                        disabled={saving}
                        onChange={() => toggleTool(toolName)}
                        aria-label={`Allow ${toolName}`}
                        className="mt-1 size-4 shrink-0 accent-[var(--accent)]"
                      />
                      <span className="min-w-0 flex-1">
                        <span className="flex flex-wrap items-center gap-1.5">
                          <span className="min-w-0 font-mono text-[12px] font-semibold break-all text-ink">{toolName}</span>
                          <span className="chip" data-tone={externalImpact ? 'warn' : undefined}>{impactLabel(toolName)}</span>
                          {!discovered && <span className="chip" data-tone="bad">Not in current discovery</span>}
                        </span>
                        <span className="mt-0.5 block text-[11.5px] break-words text-ink-3">
                          {discovered?.description ?? 'This grant is not present in the latest discovery result. Revoke it or test the connection again.'}
                        </span>
                      </span>
                    </label>
                  </li>
                );
              })}
            </ul>
          ) : (
            <div className="rounded-xl border border-line bg-surface px-3 py-2 text-[13px] text-ink-3">No discovered tool names are available yet.</div>
          )}
          {saveError && (
            <div role="alert" className="rounded-xl bg-bad-soft px-3 py-2 text-[13px] text-bad">{saveError}</div>
          )}
          <div className="flex flex-wrap items-center justify-end gap-2">
            {dirty && <span className="hint mr-auto">{hasUnavailableSelection ? 'Uncheck unavailable tools before saving.' : 'Unsaved permission changes'}</span>}
            <button type="button" onClick={() => void save()} disabled={!dirty || saving || hasUnavailableSelection} className={cx('outline-button min-h-11 px-3 text-xs md:min-h-8', dirty && 'border-accent-line text-accent')}>
              {saving ? <Loader2 className="size-3.5 animate-spin" /> : null}
              {saving ? 'Saving…' : saveError ? 'Retry save' : 'Save tool permissions'}
            </button>
          </div>
        </>
      )}
    </div>
  );
}

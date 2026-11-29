import { useState } from 'react';
import { CirclePlay, Settings2 } from 'lucide-react';
import type { Tone } from '../../lib/status';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { PlaybookRunResponseDto, PlaybookSummaryDto, RunPlaybookRequest } from '../../types/protocol';
import { compactJson, humanizeWireStatus, isRecord, readString } from './mission-dag-utils';

function runTone(status: string): Tone {
  const normalized = status.toUpperCase();
  if (normalized.includes('COMPLETE') || normalized.includes('SUCCESS')) return 'good';
  if (normalized.includes('FAIL') || normalized.includes('ERROR')) return 'bad';
  if (normalized.includes('WAIT') || normalized.includes('HUMAN')) return 'warn';
  return 'accent';
}

function runErrorMessage(result: PlaybookRunResponseDto): string | null {
  const direct = readString(result, 'error') ?? readString(result, 'error_message') ?? readString(result, 'message');
  if (direct) return direct;
  if (isRecord(result.outputs)) {
    const nested = readString(result.outputs, 'error') ?? readString(result.outputs, 'error_message') ?? readString(result.outputs, 'message');
    if (nested) return nested;
  }
  return result.status.toUpperCase().includes('FAIL') ? 'The playbook reported failure without an error message.' : null;
}

function NodeList({ title, nodes, tone }: { title: string; nodes: string[]; tone: Tone }) {
  return (
    <div>
      <div className="eyebrow">{title}</div>
      {nodes.length > 0 ? (
        <div className="mt-1 flex flex-wrap gap-1.5">
          {nodes.map((node) => <span key={node} className="chip font-mono text-[10.5px]!" data-tone={tone}>{node}</span>)}
        </div>
      ) : (
        <div className="mt-1 text-xs text-ink-3">None reported.</div>
      )}
    </div>
  );
}

function RunReport({ result }: { result: PlaybookRunResponseDto }) {
  const error = runErrorMessage(result);
  const missionId = readString(result, 'mission_id')
    ?? readString(result, 'created_mission_id')
    ?? (isRecord(result.outputs) ? readString(result.outputs, 'mission_id') ?? readString(result.outputs, 'created_mission_id') : null);
  return (
    <div className="inset mt-3 p-3" aria-live="polite" aria-label="Playbook run result">
      <div className="flex flex-wrap items-center gap-1.5">
        <span className="chip" data-tone={runTone(result.status)}>run {humanizeWireStatus(result.status)}</span>
        <span className="chip font-mono text-[10.5px]!" title={result.run_id}>run {result.run_id}</span>
        {missionId && <span className="chip font-mono text-[10.5px]!" data-tone="accent" title={missionId}>mission {missionId}</span>}
      </div>
      {error && <p role="alert" className="mt-2 text-xs font-medium text-bad">{error}</p>}
      <div className="mt-3 grid gap-3 sm:grid-cols-2">
        <NodeList title="executed nodes" nodes={result.executed_nodes ?? []} tone="good" />
        <NodeList title="waiting for human" nodes={result.waiting_human_nodes ?? []} tone="warn" />
      </div>
      {result.outputs != null && (
        <div className="mt-3">
          <div className="eyebrow">outputs</div>
          <pre className="terminal-body mt-1 max-h-48 overflow-auto text-[11px]">{compactJson(result.outputs)}</pre>
        </div>
      )}
      {result.checkpoint != null && (
        <div className="mt-3">
          <div className="eyebrow">checkpoint</div>
          <pre className="terminal-body mt-1 max-h-36 overflow-auto text-[11px]">{compactJson(result.checkpoint)}</pre>
        </div>
      )}
    </div>
  );
}

/** Real live-daemon playbook execution with optional inputs; never a demo simulation. */
export function PlaybookRunner({ playbook }: { playbook: PlaybookSummaryDto }) {
  const { state, runPlaybook } = useWorkspace();
  const [open, setOpen] = useState(false);
  const [repoPath, setRepoPath] = useState('');
  const [inputsText, setInputsText] = useState('');
  const [busy, setBusy] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [result, setResult] = useState<PlaybookRunResponseDto | null>(null);
  const live = state.connectionMode === 'live';

  if (!playbook.is_valid) {
    return (
      <div className="mt-3 flex flex-wrap items-center gap-2">
        <button type="button" disabled className="outline-button h-9 px-3">
          <CirclePlay className="size-4" />
          Run Playbook
        </button>
        <span className="hint">Needs valid PIR graph before the daemon can run it.</span>
      </div>
    );
  }

  const run = async () => {
    setLocalError(null);
    let inputs: Record<string, unknown> | undefined;
    if (inputsText.trim()) {
      try {
        const parsed: unknown = JSON.parse(inputsText);
        if (!isRecord(parsed)) {
          setLocalError('JSON inputs must be an object, for example {"pr_number": 42}.');
          return;
        }
        inputs = parsed;
      } catch (error) {
        setLocalError(`JSON inputs are invalid: ${error instanceof Error ? error.message : 'parse error'}`);
        return;
      }
    }

    const payload: RunPlaybookRequest = {};
    if (repoPath.trim()) payload.repo_path = repoPath.trim();
    if (inputs) payload.inputs = inputs;

    setBusy(true);
    try {
      const response = await runPlaybook(playbook.id, payload);
      if (response) setResult(response);
      else setLocalError('The daemon did not return a playbook run result.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="mt-3 border-t border-line pt-3">
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" onClick={() => void run()} disabled={!live || busy} className="cute-button h-9 px-3">
          <CirclePlay className="size-4" />
          {busy ? 'Running…' : 'Run Playbook'}
        </button>
        <button
          type="button"
          onClick={() => setOpen((current) => !current)}
          aria-expanded={open}
          className="ghost-button h-9 px-2.5"
        >
          <Settings2 className="size-3.5" />
          {open ? 'Hide run inputs' : 'Configure run'}
        </button>
        {!live && <span className="hint">Connect to the live daemon to run this playbook.</span>}
      </div>

      {open && (
        <div className="inset mt-3 grid gap-3 p-3" aria-label={`Run inputs for ${playbook.title}`}>
          <label className="field-label">
            <span>Repo path <span className="font-normal text-ink-3">(optional)</span></span>
            <input value={repoPath} onChange={(event) => setRepoPath(event.target.value)} placeholder="/absolute/path/to/repo" className="field font-mono md:text-[12.5px]!" />
          </label>
          <label className="field-label">
            <span>JSON inputs <span className="font-normal text-ink-3">(optional)</span></span>
            <textarea
              value={inputsText}
              onChange={(event) => setInputsText(event.target.value)}
              rows={4}
              spellCheck={false}
              placeholder={'{"pr_number": 42}'}
              className="field resize-y font-mono leading-relaxed md:text-[11.5px]!"
            />
          </label>
          <p className={cx('hint -mt-1')}>Inputs are sent verbatim to the daemon as the playbook run payload.</p>
        </div>
      )}

      {localError && <p role="alert" className="mt-2 text-xs font-medium text-bad">{localError}</p>}
      {result && <RunReport result={result} />}
    </div>
  );
}

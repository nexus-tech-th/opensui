import { useId, useState } from 'react';
import { CirclePlay, Settings2 } from 'lucide-react';
import type { Tone } from '../../lib/status';
import { isAbsoluteWorkspacePath } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type { PlaybookRunResponseDto, PlaybookSummaryDto, RunPlaybookRequest } from '../../types/protocol';
import { compactJson, humanizeWireStatusContinuation, isRecord, readString } from './mission-dag-utils';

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
        <span className="chip" data-tone={runTone(result.status)}>Run {humanizeWireStatusContinuation(result.status)}</span>
        <span className="chip max-w-full break-all font-mono text-[10.5px]!" title={result.run_id}>Run {result.run_id}</span>
        {missionId && <span className="chip max-w-full break-all font-mono text-[10.5px]!" data-tone="accent" title={missionId}>Mission {missionId}</span>}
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

// A UX guard only: the daemon enforces the same rule. A key is sensitive when its last word (or last
// two words) names a credential, in any casing or separator style: `deploy_token`, `client_secret`,
// `githubToken`, `X-Api-Key` and `aws_secret_access_key` are caught, while `token_budget`,
// `max_tokens`, `secretary_name` and `password_hint` are ordinary inputs.
const SENSITIVE_LAST_WORDS = new Set(['secret', 'secrets', 'token', 'password', 'passwd', 'pwd', 'credential', 'credentials', 'authorization', 'cookie', 'bearer', 'apikey']);
const SENSITIVE_LAST_PAIRS = new Set(['api key', 'access key', 'private key', 'secret key', 'session key']);
const SENSITIVE_INPUT_KEY = {
  test(key: string): boolean {
    const words = key.replace(/([a-z0-9])([A-Z])/g, '$1 $2').toLowerCase().split(/[^a-z0-9]+/).filter(Boolean);
    if (words.length === 0) return false;
    const last = words[words.length - 1];
    return SENSITIVE_LAST_WORDS.has(last) || (words.length > 1 && SENSITIVE_LAST_PAIRS.has(`${words[words.length - 2]} ${last}`));
  },
};
// Bearer/Basic only counts when what follows looks like a credential (long, letters and digits), so
// prose such as "Bearer authentication is disabled" is not mistaken for one.
const SENSITIVE_INPUT_VALUE = /(?:-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----|AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,}|xox[a-z]-[A-Za-z0-9-]{10,}|xoxe\.xox[a-z]-[A-Za-z0-9-]{10,}|AIza[0-9A-Za-z_-]{30,}|sk-[A-Za-z0-9_-]{16,}|eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}|(?:bearer|basic)\s+(?=[A-Za-z0-9._~+/=-]*\d)(?=[A-Za-z0-9._~+/=-]*[A-Za-z])[A-Za-z0-9._~+/=-]{16,})/i;

function isVaultRef(value: unknown): boolean {
  return typeof value === 'string' && /^(?:opensui-secret:\/\/|sec_)/.test(value.trim());
}

function findRawSecretInInputs(value: unknown): string | null {
  if (typeof value === 'string') {
    if (!isVaultRef(value) && SENSITIVE_INPUT_VALUE.test(value)) return 'raw credential value';
    return null;
  }
  if (Array.isArray(value)) {
    for (const item of value) {
      const hit = findRawSecretInInputs(item);
      if (hit) return hit;
    }
    return null;
  }
  if (isRecord(value)) {
    for (const [key, entry] of Object.entries(value)) {
      if (SENSITIVE_INPUT_KEY.test(key) && !isVaultRef(entry)) {
        return `field "${key}"`;
      }
      const hit = findRawSecretInInputs(entry);
      if (hit) return hit;
    }
  }
  return null;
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
  const inputsPanelId = useId();
  const runHintId = useId();

  if (!playbook.is_valid) {
    return (
      <div className="mt-3 border-t border-line pt-3">
        <div className="flex flex-wrap items-center gap-2">
          <button type="button" disabled aria-describedby={runHintId} className="outline-button h-9 px-3 disabled:cursor-not-allowed disabled:opacity-60 disabled:saturate-50">
            <CirclePlay className="size-4" />
            Run playbook
          </button>
          <span id={runHintId} className="hint max-w-full">Needs a valid PIR graph before the daemon can run it.</span>
        </div>
      </div>
    );
  }

  const run = async () => {
    setLocalError(null);
    setResult(null);
    let inputs: Record<string, unknown> | undefined;
    if (inputsText.trim()) {
      try {
        const parsed: unknown = JSON.parse(inputsText);
        if (!isRecord(parsed)) {
          setLocalError('JSON inputs must be an object, for example {"pr_number": 42}.');
          return;
        }
        const secretHit = findRawSecretInInputs(parsed);
        if (secretHit) {
          setLocalError(`Blocked ${secretHit}: pass an opaque vault reference (opensui-secret://sec_...) instead of raw secrets.`);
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
        <button type="button" onClick={() => void run()} disabled={!live || busy} aria-describedby={!live ? runHintId : undefined} className="cute-button h-9 px-3 disabled:cursor-not-allowed disabled:opacity-60 disabled:saturate-50 disabled:shadow-none">
          <CirclePlay className="size-4" />
          {busy ? 'Running…' : 'Run playbook'}
        </button>
        <button
          type="button"
          onClick={() => setOpen((current) => !current)}
          aria-expanded={open}
          aria-controls={inputsPanelId}
          className="ghost-button h-9 px-2.5"
        >
          <Settings2 className="size-3.5" />
          {open ? 'Hide run inputs' : 'Configure run'}
        </button>
        {!live && <span id={runHintId} className="hint max-w-full">Connect to the live daemon to run this playbook.</span>}
      </div>

      {open && (
        <div id={inputsPanelId} className="inset mt-3 grid gap-3 p-3" aria-label={`Run inputs for ${playbook.title}`}>
          <label className="field-label">
            <span>Repo path{' '}<span className="font-normal text-ink-3">(optional)</span></span>
            <input value={repoPath} onChange={(event) => setRepoPath(event.target.value)} placeholder="/absolute/path/to/repo" className="field font-mono md:text-[12.5px]!" />
            {/* The daemon decides what it accepts; relative paths resolve against its working directory. */}
            {repoPath.trim() && !isAbsoluteWorkspacePath(repoPath) && (
              <span className="hint text-warn">A relative path resolves against the daemon's working directory. An absolute path is safer.</span>
            )}
          </label>
          <label className="field-label">
            <span>JSON inputs{' '}<span className="font-normal text-ink-3">(optional)</span></span>
            <textarea
              value={inputsText}
              onChange={(event) => setInputsText(event.target.value)}
              rows={4}
              spellCheck={false}
              placeholder={'{"pr_number": 42}'}
              className="field resize-y font-mono leading-relaxed md:text-[11.5px]!"
            />
          </label>
          <p className="hint -mt-1">Never paste raw tokens, passwords, or keys — pass vault references{' '}<code className="md-inline-code">opensui-secret://sec_…</code>{' '}instead.</p>
        </div>
      )}

      {localError && <p role="alert" className="mt-2 text-xs font-medium text-bad">{localError}</p>}
      {result && <RunReport result={result} />}
    </div>
  );
}

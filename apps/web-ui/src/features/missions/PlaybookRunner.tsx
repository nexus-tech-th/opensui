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

const SECRET_VALUE_SHAPE = /(?:-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----|AKIA[0-9A-Z]{16}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}|sk-[A-Za-z0-9_-]{16,}|xox[abposrcde](?:\.xox[abposrcde])?-[A-Za-z0-9-]{8,})/i;
const GOOGLE_API_KEY_SHAPE = /(?<![0-9A-Za-z_-])AIza[0-9A-Za-z_-]{35}(?![0-9A-Za-z_-])/;
const JWT_SHAPE = /\beyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\b/;
const MCP_TOKEN_SHAPE = /\bmcp_tok_[0-9a-f]{32}\b/;
const PSK_SHAPE = /\bpsk=[^\s&]+/i;
const AUTH_CREDENTIAL = /\b(?:bearer|basic)\s+([A-Za-z0-9._~+/=-]{8,})/gi;
const SENSITIVE_LAST_WORDS = new Set(['secret', 'secrets', 'token', 'password', 'passwd', 'pwd', 'credential', 'credentials', 'authorization', 'cookie', 'bearer', 'apikey']);
const SENSITIVE_LAST_PAIRS = new Set(['api key', 'access key', 'private key', 'secret key', 'session key', 'client secret', 'refresh token', 'access token']);
const SENSITIVE_COMPACT_KEYS = new Set(['apikey', 'accesskey', 'privatekey', 'sessionkey', 'clientsecret', 'accesstoken', 'refreshtoken']);

function keyWords(key: string): string[] {
  return key
    .replace(/([A-Z]+)([A-Z][a-z])/g, '$1_$2')
    .replace(/([a-z0-9])([A-Z])/g, '$1_$2')
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter(Boolean);
}

export function isSensitiveInputKey(key: string): boolean {
  const words = keyWords(key);
  const last = words.at(-1) ?? '';
  const pair = words.slice(-2).join(' ');
  const compact = key.replace(/[^a-z0-9]/gi, '').toLowerCase();
  return SENSITIVE_LAST_WORDS.has(last) || SENSITIVE_LAST_PAIRS.has(pair) || SENSITIVE_COMPACT_KEYS.has(compact);
}

function stripTrailingSentencePunctuation(token: string): string {
  return token.replace(/[.,;:!?)\]}'"]+$/u, '');
}

function isPlaceholderCredentialToken(token: string): boolean {
  if (token.toLowerCase() === 'token') return true;
  if (token.length >= 8 && new Set(token).size === 1) return true;
  return (
    (token.startsWith('${') && token.endsWith('}')) ||
    (token.startsWith('<') && token.endsWith('>')) ||
    (token.startsWith('{{') && token.endsWith('}}')) ||
    (token.startsWith('%') && token.endsWith('%') && token.length > 2) ||
    (token.startsWith('$') && token.length > 1 && /^[A-Za-z0-9_]+$/.test(token.slice(1)))
  );
}

function usableAuthorizationToken(rawToken: string): boolean {
  const token = stripTrailingSentencePunctuation(rawToken);
  return token.length >= 8 && !isPlaceholderCredentialToken(token);
}

function hasAuthorizationCredentialShape(value: string): boolean {
  AUTH_CREDENTIAL.lastIndex = 0;
  for (let auth = AUTH_CREDENTIAL.exec(value); auth; auth = AUTH_CREDENTIAL.exec(value)) {
    if (usableAuthorizationToken(auth[1])) return true;
  }
  return false;
}

// Intake is intentionally strict and has no prose exceptions: any Bearer/Basic token
// of at least eight credential characters is rejected unless it is a placeholder.
export function hasSecretShape(value: string): boolean {
  return SECRET_VALUE_SHAPE.test(value) || GOOGLE_API_KEY_SHAPE.test(value) || JWT_SHAPE.test(value) || MCP_TOKEN_SHAPE.test(value) || PSK_SHAPE.test(value) || hasAuthorizationCredentialShape(value);
}

function vaultSecretRefId(value: string): string | null {
  const trimmed = value.trim();
  const id = trimmed.startsWith('opensui-secret://') ? trimmed.slice('opensui-secret://'.length) : trimmed.startsWith('sec_') ? trimmed : null;
  if (id === null || id.length === 0 || id === 'sec_' || id.length > 128 || !/^[A-Za-z0-9_.-]+$/.test(id)) return null;
  return id;
}

export function isVaultRef(value: unknown): boolean {
  return typeof value === 'string' && vaultSecretRefId(value) !== null;
}

function findRawSecretInInputs(value: unknown): string | null {
  if (typeof value === 'string') {
    if (!isVaultRef(value) && hasAuthorizationCredentialShape(value)) return 'looks like an Authorization credential; use a vault reference or rephrase';
    if (!isVaultRef(value) && hasSecretShape(value)) return 'raw credential value; use a vault reference';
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
      if (hasSecretShape(key)) return 'a secret-shaped key';
      if (isSensitiveInputKey(key) && !isVaultRef(entry)) return `field "${key}"`;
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
  const repoPathRequired = playbook.has_verification === true;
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
          <span id={runHintId} className="hint max-w-full">
            {playbook.validation_error?.includes('verification not configured')
              ? 'Add at least one verification command.'
              : 'Needs a valid PIR graph before the daemon can run it.'}
          </span>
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

    if (repoPathRequired && !repoPath.trim()) {
      setLocalError('Repository path is required because this playbook runs verification commands. Choose the repository explicitly; the daemon will not use its own working directory.');
      return;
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
            <span>Repo path{' '}<span className="font-normal text-ink-3">{repoPathRequired ? '(required for verification)' : '(optional)'}</span></span>
            <input value={repoPath} onChange={(event) => setRepoPath(event.target.value)} placeholder="/absolute/path/to/repo" required={repoPathRequired} aria-required={repoPathRequired} className="field font-mono md:text-[12.5px]!" />
            {repoPathRequired && <span className="hint">Required because this playbook runs verification commands; the daemon never uses its own working directory for them.</span>}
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

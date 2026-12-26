import { useEffect, useRef, useState } from 'react';
import {
  ArrowUpRight,
  Bell,
  BellRing,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  CircleAlert,
  Clock3,
  ExternalLink,
  FileDiff,
  KeyRound,
  Laptop,
  Lock,
  MessageCircleQuestion,
  Plus,
  ShieldCheck,
  Smartphone,
  Terminal,
  Wrench,
} from 'lucide-react';
import { DropletView } from '../../components/sui-droplet-3d';
import { PrDecision } from '../../components/review/PrDecision';
import { PrGuide } from '../../components/review/PrGuide';
import { guideEvidenceMatchesPr, isPrAwaitingOwnerDecision, ownerDecisionFor, ownerDecisionHeadState } from '../../components/chat/review-binding';
import { EmptyState } from '../../components/ui/EmptyState';
import { Markdown } from '../../components/ui/Markdown';
import { PanelError } from '../../components/ui/PanelError';
import { Page, PageHeader, Stat } from '../../components/ui/primitives';
import { checksTone, riskTone, sortAttention, type Tone } from '../../lib/status';
import { cx, timeAgo } from '../../lib/utils';
import { api, ApiError } from '../../lib/api';
import { isExternalUrlAllowed, openExternalUrl } from '../../lib/tauri';
import { isPairingApprovalItem } from '../../lib/pairing';
import { useWorkspace } from '../../state/workspace';
import type { Agent, AttentionItem, AttentionKind, ForgePrSummaryDto, ForgeReviewDecision, RemoteAttentionItemDto, SecretRequestDto, UnifiedAttentionWarningDto } from '../../types/protocol';
import { PairingApprovalDetails } from '../connect/PairingApprovalDetails';
import { SecretRequestCard } from './SecretRequestCard';
import { usePendingLineActions } from '../projects/line-actions';
import { LineActionCard } from '../projects/LineActionCard';
import './needs-you-inbox.css';

const kindMeta: Record<AttentionKind, { icon: typeof Bell; label: string; tone: Tone }> = {
  DIFF_APPROVAL: { icon: FileDiff, label: 'PR / diff approval', tone: 'good' },
  ARCHITECTURE_QUESTION: { icon: MessageCircleQuestion, label: 'Architecture question', tone: 'iris' },
  SECRET_REQUEST: { icon: KeyRound, label: 'Secret request', tone: 'warn' },
  BUILD_BLOCKER: { icon: Wrench, label: 'Build blocker', tone: 'bad' },
  COMMAND_APPROVAL: { icon: Terminal, label: 'Command approval', tone: 'warn' },
  DEVICE_PAIRING: { icon: Smartphone, label: 'Device pairing', tone: 'warn' },
  PLAYBOOK_GATE: { icon: ShieldCheck, label: 'Playbook gate', tone: 'warn' },
};

const REVIEW_GUIDE_LABEL = '60s review guide';

// Older daemons modelled this client-side guide as a resolvable choice. Those exact wire values
// are compatibility data; rendering never compares against the current English display label.
const REVIEW_GUIDE_WIRE_CHOICES = new Set(['ดู 60s Review Guide', '60s Review Guide']);

function isReviewGuideWireChoice(option: string): boolean {
  return REVIEW_GUIDE_WIRE_CHOICES.has(option.trim());
}

function attentionOptionLabel(option: string): string {
  const normalized = option.trim().replace(/\s+/g, ' ');
  if (/^deny$/i.test(normalized)) return 'Reject';
  if (/^request changes$/i.test(normalized)) return 'Request changes';
  if (/^approve\s*(?:&|and)\s*open\s*pr$/i.test(normalized)) return 'Approve and open PR';
  if (/^approve\s*(?:&|and)\s*start$/i.test(normalized)) return 'Approve and start';
  if (/^approve\s*(?:&|and)\s*run$/i.test(normalized)) return 'Approve and run';
  return normalized.charAt(0).toUpperCase() + normalized.slice(1);
}

function isRejectionChoice(option: string): boolean {
  return /^\s*(deny|reject|request changes)\b/i.test(option);
}

/** A newer daemon may raise kinds this build has never heard of; they still need a card. */
export function attentionMeta(kind: string): { icon: typeof Bell; label: string; tone: Tone } {
  return kindMeta[kind as AttentionKind] ?? { icon: BellRing, label: kind.toLowerCase().replaceAll('_', ' '), tone: 'accent' };
}

/**
 * The value lives only in this uncontrolled input until submit, when it is read once, the field is
 * cleared, and it goes straight to the vault endpoint. It is never held in React state.
 */
function SecretInput({ item }: { item: AttentionItem }) {
  const { state, provideSecret, retrySecretResolve } = useWorkspace();
  const inputRef = useRef<HTMLInputElement>(null);
  const [tooShort, setTooShort] = useState(false);
  const busy = Boolean(state.busy[`attention:${item.id}`]);
  const storedAs = state.vaultReceipts[item.id];
  const helpId = `legacy-secret-help-${item.id}`;

  if (storedAs) {
    return (
      <div role="status" className="mt-3 flex flex-wrap items-center gap-2 rounded-xl bg-warn-soft p-3">
        <ShieldCheck className="size-4 text-good" />
        <span className="min-w-0 flex-1 text-xs text-ink">
          Stored in the vault as <b className="font-mono font-semibold break-all">{storedAs}</b>, but the request is still open. No need to paste it again.
        </span>
        <button type="button" disabled={busy} onClick={() => void retrySecretResolve(item)} className="cute-button min-h-11">
          {busy ? 'Retrying…' : 'Retry resolving'}
        </button>
      </div>
    );
  }

  return (
    <>
      <form
        className="mt-3 flex flex-col gap-2 sm:flex-row"
        onSubmit={(event) => {
          event.preventDefault();
          const input = inputRef.current;
          if (!input) return;
          const value = input.value;
          input.value = '';
          setTooShort(false);
          if (new TextEncoder().encode(value.trim()).length < 6) {
            setTooShort(true);
            input.focus();
            return;
          }
          void provideSecret(item, value);
        }}
      >
        <div className="relative min-w-0 flex-1">
          <label htmlFor={`legacy-secret-value-${item.id}`} className="sr-only">Secret value for {item.title}</label>
          <Lock className="absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-ink-3" aria-hidden />
          <input
            id={`legacy-secret-value-${item.id}`}
            ref={inputRef}
            type="password"
            autoComplete="off"
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
            data-1p-ignore="true"
            data-lpignore="true"
            placeholder="Write-only secret — paste once"
            aria-describedby={helpId}
            className="field min-h-11 pl-9!"
          />
          <span id={helpId} className="sr-only">
            Write-only input. This page cannot show the value back; it is sent once to the daemon vault and never to chat.
          </span>
        </div>
        <button type="submit" disabled={busy} className="cute-button min-h-11 justify-center">
          {busy ? 'Storing…' : 'Provide once'}
        </button>
      </form>
      {tooShort && (
        <p role="alert" className="mt-2 rounded-lg bg-warn-soft px-2.5 py-2 text-xs font-medium text-warn">
          Secrets must be at least 6 non-whitespace bytes. Nothing was sent.
        </p>
      )}
    </>
  );
}

function sentence(text: string): string {
  return text ? text.charAt(0).toUpperCase() + text.slice(1) : text;
}

function prRiskLabel(risk: string): string {
  const normalized = risk.trim().replaceAll('_', ' ').toLowerCase() || 'unknown';
  return sentence(normalized.includes('risk') ? normalized : `${normalized} risk`);
}

function prChecksLabel(checks: string): string {
  return checks.trim().replaceAll('_', ' ').toLowerCase() || 'unknown';
}


function PullRequestCard({ pr, settledDecision, onDecisionSettled }: { pr: ForgePrSummaryDto; settledDecision?: ForgeReviewDecision; onDecisionSettled: (decision: ForgeReviewDecision) => void }) {
  const { state, loadPrGuide, refreshPrAndGuide, setPrGuide, notify } = useWorkspace();
  const [open, setOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const guide = state.prGuidesById[pr.id];
  const guideLoadInFlight = state.prGuideLoadsInFlightById[pr.id] !== undefined;
  const displayedGuide = open ? guide : undefined;
  const displayedGuideStale = Boolean(displayedGuide && !guideEvidenceMatchesPr(displayedGuide, pr));
  const guidePanelId = `pr-guide-panel-${pr.id}`;
  const canOpenExternally = Boolean(pr.url && isExternalUrlAllowed(pr.url));
  const ownerHeadState = ownerDecisionHeadState(pr);
  const ownerDecision = ownerDecisionFor(pr);
  const ownerHeadHint = ownerHeadState === 'stale'
    ? `New commits since your ${ownerDecision === 'approved' ? 'approval' : 'change request'}.`
    : ownerHeadState === 'unscoped'
      ? 'This decision was recorded before a verifiable head was available — review the current head.'
      : ownerHeadState === 'unknown-current'
        ? 'The current head is unknown — review the latest commits before deciding.'
        : null;

  const reloadGuide = async () => {
    setLoading(true);
    try {
      await refreshPrAndGuide(pr.id);
    } finally {
      setLoading(false);
    }
  };

  const toggleGuide = async () => {
    const opening = !open;
    setOpen(opening);
    if (opening && (!guide || !guideEvidenceMatchesPr(guide, pr))) {
      setLoading(true);
      try {
        await loadPrGuide(pr.id, Boolean(guide));
      } finally {
        setLoading(false);
      }
    }
  };

  return (
    <article className="card inbox-card overflow-hidden" aria-label={`Pull request #${pr.number}`} data-inbox-card={`pr:${pr.id}`} data-settled={settledDecision ? 'true' : undefined} tabIndex={-1}>
      <div className="p-3.5">
        <div className="flex items-start gap-2">
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5">
            <span className="chip" data-tone={riskTone(pr.risk_level)}>{prRiskLabel(pr.risk_level)}</span>
            <span className="chip" data-tone={checksTone(pr.checks_state)}>
              Checks {prChecksLabel(pr.checks_state)}
            </span>
            <span className="chip tabular-nums">
              <Clock3 className="size-3" /> ~{pr.estimated_review_seconds}s review
            </span>
            {pr.status !== 'open' && <span className="chip">{sentence(pr.status.replaceAll('_', ' ').toLowerCase())}</span>}
          </div>
          {canOpenExternally && (
            <button
              type="button"
              onClick={() => void openExternalUrl(pr.url ?? '').catch(() => notify('OpenSUI could not open that pull request link externally.', 'error'))}
              className="ghost-button -mt-1 -mr-1 size-11 shrink-0"
              aria-label={`Open pull request #${pr.number}`}
            >
              <ExternalLink className="size-4" />
            </button>
          )}
        </div>
        <h3 className="mt-2 text-sm leading-snug font-semibold break-words text-ink">
          <span className="font-mono text-[13px] font-medium text-ink-3">#{pr.number}</span> {pr.title}
        </h3>
        <p className="mt-1 font-mono text-xs leading-relaxed break-all text-ink-3">
          {pr.repo} · {pr.branch}
        </p>
        {ownerHeadHint && (
          <p className="mt-2 flex items-start gap-1.5 rounded-xl bg-warn-soft px-2.5 py-2 text-xs font-medium text-warn">
            <CircleAlert className="mt-0.5 size-3.5 shrink-0" /> {ownerHeadHint}
          </p>
        )}

        {open && (
          <div id={guidePanelId} className="inset mt-3 p-3">
            {loading && <div className="hint">Summoning the 60-second guide…</div>}
            {!loading && guide && <PrGuide guide={guide} prRisk={pr.risk_level} onNotice={notify} onRegenerated={setPrGuide} />}
            {!loading && !guide && (
              <div className="hint flex flex-wrap items-center gap-1">
                No guide available.
                <button type="button" className="ghost-button min-h-11 px-2 text-accent" onClick={() => void loadPrGuide(pr.id)}>Retry</button>
              </div>
            )}
          </div>
        )}

        <div className="mt-3 flex flex-wrap items-center gap-2">
          {settledDecision ? (
            <div className="flex min-h-11 w-full items-center gap-2 rounded-xl bg-good-soft px-3 py-2 text-[13px] font-medium text-good">
              <CheckCircle2 className="size-4 shrink-0" />
              <span>{settledDecision === 'approve' ? 'Approval recorded.' : 'Change request recorded.'} This card is leaving Needs You.</span>
            </div>
          ) : (
            <>
              <PrDecision
                pr={pr}
                onSettled={onDecisionSettled}
                evidence={displayedGuide ? { headSha: displayedGuide.head_sha ?? null, generationSeq: displayedGuide.generation_seq ?? null, guideId: displayedGuide.guide_id ?? null } : undefined}
                staleEvidence={displayedGuideStale}
                onReloadEvidence={displayedGuideStale ? () => void reloadGuide() : undefined}
                evidenceReloading={loading || guideLoadInFlight}
              />
              <button type="button" onClick={() => void toggleGuide()} aria-expanded={open} aria-controls={open ? guidePanelId : undefined} className="ghost-button min-h-11 px-2 font-normal text-ink-3">
                {open ? <ChevronUp className="size-4" /> : <ChevronDown className="size-4" />}
                {REVIEW_GUIDE_LABEL}
              </button>
            </>
          )}
        </div>
      </div>
    </article>
  );
}

function AttentionCard({ item, agent }: { item: AttentionItem; agent?: Agent }) {
  const { state, resolveAttention, selectThread } = useWorkspace();
  const [guideOpen, setGuideOpen] = useState(false);
  const pairing = isPairingApprovalItem(item);
  const meta = pairing ? { icon: Smartphone, label: 'Device pairing', tone: 'warn' as Tone } : attentionMeta(item.kind);
  const Icon = meta.icon;
  const busy = Boolean(state.busy[`attention:${item.id}`]);
  const isSecret = item.kind === 'SECRET_REQUEST' && !pairing;
  const isCommand = item.kind === 'COMMAND_APPROVAL';
  const guidePanelId = `attention-guide-${item.id}`;
  const commandWarningId = `command-warning-${item.id}`;
  // The password field is the "Provide once" action, and a stored secret only needs resolving.
  // Guide-shaped wire choices are compatibility data for older daemons; the guide itself is a
  // client-side disclosure and must never resolve the attention item.
  const options = item.options.filter((option) => {
    if (isReviewGuideWireChoice(option)) return false;
    return !(isSecret && (option === 'Provide once' || state.vaultReceipts[item.id]));
  });

  return (
    <article className="card inbox-card p-3.5 md:p-4" aria-label={item.title} data-attention-id={item.id} data-inbox-card={`attention:${item.id}`} tabIndex={-1}>
      <div className="flex items-start gap-3">
        {agent ? (
          <div className="relative size-10 shrink-0">
            <DropletView size="sm" config={agent.droplet_config} status={agent.status} className="absolute inset-0" label={`${agent.name} needs attention`} />
          </div>
        ) : (
          <div className="chip grid size-10 shrink-0 place-items-center rounded-[10px]! p-0!" data-tone={meta.tone}>
            <Icon className="size-[18px]" />
          </div>
        )}
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span className="chip" data-tone={meta.tone}>
              <Icon className="size-3" /> {meta.label}
            </span>
            <span className="text-xs text-ink-3">
              {agent ? `${agent.name} · ` : ''}
              {timeAgo(item.created_at)}
            </span>
          </div>
          <h3 className="mt-1.5 text-[14.5px] leading-snug font-semibold tracking-[-0.005em] break-words text-ink">{item.title}</h3>
          {!isCommand && !pairing && <Markdown variant="chat" source={item.summary} className="mt-1 text-[13.5px] text-ink-2" />}
        </div>
      </div>

      <div className="md:pl-[52px]">
        {isCommand && (
          <>
            {/* Verbatim, never rendered: in a held command even a backtick can change what runs. */}
            <div className="terminal mt-3">
              <div className="terminal-bar">
                <Terminal className="size-3" aria-hidden />
                held for your approval
              </div>
              <pre className="terminal-body">{item.summary}</pre>
            </div>
            <p id={commandWarningId} className="mt-2 flex items-start gap-1.5 rounded-xl bg-warn-soft px-3 py-2 text-xs font-medium text-warn">
              <CircleAlert className="mt-0.5 size-3.5 shrink-0" /> The daemon held this command back. Read all of it before you approve it.
            </p>
          </>
        )}

        {item.kind === 'DIFF_APPROVAL' && (
          <div className="mt-2">
            <button type="button" onClick={() => setGuideOpen((open) => !open)} aria-expanded={guideOpen} aria-controls={guideOpen ? guidePanelId : undefined} className="ghost-button -ml-2 min-h-11 px-2 text-accent!">
              {guideOpen ? <ChevronUp className="size-4" /> : <ChevronDown className="size-4" />}
              {REVIEW_GUIDE_LABEL}
            </button>
            {guideOpen && (
              <ol id={guidePanelId} className="mt-1 grid gap-1.5 text-xs text-ink-2 sm:grid-cols-2">
                {[
                  ['0–15s', 'scan the diffstat and files touched'],
                  ['15–30s', 'find real test or screen evidence'],
                  ['30–45s', 'inspect the riskiest hunk'],
                  ['45–60s', 'approve or request changes'],
                ].map(([when, what]) => (
                  <li key={when} className="inset px-2.5 py-2">
                    <span className="block font-mono text-xs font-medium text-ink tabular-nums">{when}</span>
                    <span className="mt-0.5 block">{what}</span>
                  </li>
                ))}
              </ol>
            )}
          </div>
        )}

        {isSecret && <SecretInput item={item} />}

        {pairing ? (
          <PairingApprovalDetails item={item} />
        ) : (
          <>
            <div className="mt-3 flex flex-wrap items-center gap-2">
              {options.map((option, index) => {
                // Running a held command should never be the effortless default.
                const rejection = isRejectionChoice(option);
                const primary = !isCommand && !isSecret && !rejection && index === 0;
                const guarded = isCommand && /^\s*(approve|allow|run)\b/i.test(option);
                const tone = guarded ? 'warn' : rejection ? 'bad' : undefined;
                return (
                  <button
                    key={`${option}-${index}`}
                    type="button"
                    disabled={busy}
                    aria-describedby={guarded ? commandWarningId : undefined}
                    onClick={() => void resolveAttention(item, option)}
                    className={cx(primary ? 'cute-button' : 'outline-button', 'min-h-11 max-w-full max-sm:w-full max-sm:justify-center whitespace-normal')}
                    data-tone={tone}
                  >
                    {attentionOptionLabel(option)}
                  </button>
                );
              })}
              {item.thread_id && (
                <button type="button" onClick={() => selectThread(item.thread_id ?? '')} className="ghost-button min-h-11 px-2 font-normal text-ink-3 max-sm:w-full max-sm:justify-start">
                  Open thread
                  <ArrowUpRight className="size-3.5" />
                </button>
              )}
            </div>
            {options.length === 0 && !isSecret && (
              <p className="hint mt-2">The daemon attached no choices to this request. Open the thread to respond.</p>
            )}
            {isSecret && (
              <p className="hint mt-2 flex items-start gap-1.5">
                <Lock className="mt-0.5 size-3 shrink-0" /> Write-only to the daemon’s vault endpoint. This page never stores or echoes the value; the agent receives a reference.
              </p>
            )}
          </>
        )}
      </div>
    </article>
  );
}

function parsePrReference(input: string): { repo: string; number: number; url?: string } | null {
  const value = input.trim();
  const shorthand = value.match(/^([A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+)#(\d+)$/);
  if (shorthand) return { repo: shorthand[1], number: Number(shorthand[2]) };
  try {
    const url = new URL(value);
    const match = url.pathname.match(/^\/([^/]+\/[^/]+)\/pull\/(\d+)\/?/);
    if (!match || url.protocol !== 'https:') return null;
    // Persist only the canonical PR address: pasted credentials, tracking query strings and
    // fragments are not part of the pull request identity and must never reach the daemon.
    return { repo: match[1], number: Number(match[2]), url: `${url.origin}/${match[1]}/pull/${match[2]}` };
  } catch {
    return null;
  }
}

function TrackPrForm() {
  const { state, refreshWorkspace, notify } = useWorkspace();
  const [open, setOpen] = useState(false);
  const [value, setValue] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const live = state.connectionMode === 'live';
  const availabilityHint = live
    ? null
    : state.connectionMode === 'demo'
      ? 'Demo mode shows tracked PRs, but adding another one needs a live daemon.'
      : 'Connect and unlock the daemon before adding a PR to track.';

  useEffect(() => {
    if (open && live) inputRef.current?.focus();
  }, [open, live]);

  const close = () => {
    setOpen(false);
    triggerRef.current?.focus();
  };

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!live) {
      setError('Manual PR tracking needs a live daemon connection.');
      return;
    }
    const parsed = parsePrReference(value);
    if (!parsed) {
      setError('Use a GitHub pull request URL or owner/repo#123.');
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const pr = await api.trackForgePr(parsed);
      notify(`Tracking PR #${pr.number}: ${pr.title}`, 'success');
      setValue('');
      close();
      await refreshWorkspace();
    } catch (trackError) {
      setError(trackError instanceof Error && trackError.message ? trackError.message : 'Unable to track that pull request.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="card w-full max-w-xl self-start p-2.5" aria-labelledby="track-pr-title">
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((current) => !current)}
        aria-expanded={open}
        aria-controls="track-pr-panel"
        aria-labelledby="track-pr-title"
        aria-describedby="track-pr-description"
        className="flex min-h-11 w-full items-center justify-between gap-2 px-1 text-left"
      >
        <span className="min-w-0">
          <span id="track-pr-title" className="block text-[13px] font-semibold text-ink"><Plus className="mr-1 inline size-3.5 text-accent" aria-hidden /> Track PR</span>
          <span id="track-pr-description" className="block text-xs text-ink-3">Paste a PR URL or owner/repo#123 to pull it into this inbox.</span>
        </span>
        {open ? <ChevronUp className="size-4 shrink-0 text-ink-3" aria-hidden /> : <ChevronDown className="size-4 shrink-0 text-ink-3" aria-hidden />}
      </button>
      {open && (
        <form
          id="track-pr-panel"
          onSubmit={(event) => void submit(event)}
          onKeyDown={(event) => {
            if (event.key === 'Escape') {
              event.preventDefault();
              close();
            }
          }}
          className="grid gap-2 border-t border-line pt-2.5 sm:grid-cols-[minmax(0,1fr)_auto]"
        >
          <label className="sr-only" htmlFor="track-pr-reference">Pull request URL or owner/repository#number</label>
          <input
            id="track-pr-reference"
            ref={inputRef}
            value={value}
            onChange={(event) => setValue(event.target.value)}
            inputMode="url"
            autoComplete="off"
            autoCapitalize="off"
            spellCheck={false}
            disabled={!live || busy}
            placeholder="https://github.com/owner/repo/pull/123 or owner/repo#123"
            className="field min-h-11 font-mono text-[12.5px] disabled:cursor-not-allowed disabled:opacity-60"
          />
          <button type="submit" disabled={!live || busy || !value.trim()} className="cute-button min-h-11 px-4">{busy ? 'Tracking…' : 'Start tracking'}</button>
          {availabilityHint && <p className="hint sm:col-span-2">{availabilityHint}</p>}
          {error && <p role="alert" className="text-xs break-words text-bad sm:col-span-2">{error}</p>}
        </form>
      )}
    </section>
  );
}

type InboxFilter = 'all' | 'secrets' | 'prs' | 'approvals';

const filterOrder: Array<{ id: InboxFilter; label: string }> = [
  { id: 'all', label: 'All' },
  { id: 'secrets', label: 'Secrets' },
  { id: 'prs', label: 'PRs' },
  { id: 'approvals', label: 'Approvals' },
];

function attentionFilterKind(item: AttentionItem): Exclude<InboxFilter, 'all'> {
  if (isPairingApprovalItem(item)) return 'approvals';
  if (item.kind === 'SECRET_REQUEST') return 'secrets';
  if (item.kind === 'DIFF_APPROVAL') return 'prs';
  return 'approvals';
}

function secretExpiryRank(request: SecretRequestDto): number {
  if (!request.expires_at) return Number.POSITIVE_INFINITY;
  const parsed = Date.parse(request.expires_at);
  return Number.isFinite(parsed) ? parsed : Number.POSITIVE_INFINITY;
}

function prUrgencyRank(pr: ForgePrSummaryDto): number {
  const risk = pr.risk_level.toLowerCase();
  const checks = pr.checks_state.toLowerCase();
  const riskRank = risk.includes('high') || risk.includes('critical') ? 0 : risk.includes('medium') ? 1 : risk.includes('low') ? 2 : 1;
  const checksRank = checks.includes('fail') || checks.includes('error') ? 0 : checks.includes('pass') || checks.includes('success') ? 2 : 1;
  return riskRank * 10 + checksRank;
}

const filterEmptyCopy: Record<Exclude<InboxFilter, 'all'>, { title: string; body: string }> = {
  secrets: {
    title: 'No secrets waiting',
    body: 'No vault requests or secret approvals need you right now.',
  },
  prs: {
    title: 'No pull requests waiting',
    body: 'No diffs or tracked pull requests need your review.',
  },
  approvals: {
    title: 'No approvals waiting',
    body: 'No commands, questions, blockers, or LINE confirmations need a decision.',
  },
};

/**
 * Resolution removes the focused button together with its card. Remember the last card that had
 * focus, then move keyboard users to the nearest remaining card instead of dropping them on body.
 */
function useInboxFocusRestoration(cardIds: string[]) {
  const cardKey = cardIds.join('|');
  const previousCardIdsRef = useRef<string[]>([]);
  const lastFocusedCardRef = useRef<string | null>(null);

  useEffect(() => {
    const onFocusIn = (event: FocusEvent) => {
      const target = event.target instanceof HTMLElement ? event.target : null;
      const card = target?.closest<HTMLElement>('[data-inbox-card]');
      lastFocusedCardRef.current = card?.dataset.inboxCard ?? null;
    };
    document.addEventListener('focusin', onFocusIn);
    return () => document.removeEventListener('focusin', onFocusIn);
  }, []);

  useEffect(() => {
    const previous = previousCardIdsRef.current;
    const focusedCardId = lastFocusedCardRef.current;
    const activeElement = document.activeElement;
    const focusWasDiscarded = (!activeElement || activeElement === document.body)
      && focusedCardId
      && previous.includes(focusedCardId)
      && !cardIds.includes(focusedCardId);

    if (focusWasDiscarded) {
      const removedIndex = previous.indexOf(focusedCardId);
      const nextId = cardIds.find((id) => previous.indexOf(id) > removedIndex)
        ?? [...cardIds].reverse().find((id) => previous.indexOf(id) >= 0 && previous.indexOf(id) < removedIndex)
        ?? cardIds[0];
      const cards = Array.from(document.querySelectorAll<HTMLElement>('[data-inbox-card]'));
      const nextCard = nextId ? cards.find((card) => card.dataset.inboxCard === nextId) : undefined;
      const fallback = document.querySelector<HTMLElement>('[data-inbox-empty]')
        ?? document.querySelector<HTMLElement>('[data-inbox-filter][aria-pressed="true"]');
      (nextCard ?? fallback)?.focus();
      lastFocusedCardRef.current = nextId ?? null;
    }

    previousCardIdsRef.current = cardIds;
  }, [cardKey]);
}

export function NeedsYouInbox() {
  const { state } = useWorkspace();
  const lineActions = usePendingLineActions();
  const [filter, setFilter] = useState<InboxFilter>('all');
  const [secretRequests, setSecretRequests] = useState<SecretRequestDto[]>([]);
  const [secretLoadError, setSecretLoadError] = useState<string | null>(null);
  const [secretRequestsLoading, setSecretRequestsLoading] = useState(false);
  const [secretReloadNonce, setSecretReloadNonce] = useState(0);
  const [fulfilledReceipts, setFulfilledReceipts] = useState<Record<string, SecretRequestDto>>({});
  const [settledPrs, setSettledPrs] = useState<Record<string, ForgeReviewDecision>>({});
  const settledPrTimers = useRef(new Map<string, number>());
  const [remoteItems, setRemoteItems] = useState<RemoteAttentionItemDto[]>([]);
  const [remoteWarnings, setRemoteWarnings] = useState<UnifiedAttentionWarningDto[]>([]);

  useEffect(() => () => {
    for (const timer of settledPrTimers.current.values()) window.clearTimeout(timer);
  }, []);

  const markPrSettled = (prId: string, decision: ForgeReviewDecision) => {
    setSettledPrs((current) => ({ ...current, [prId]: decision }));
    const timers = settledPrTimers.current;
    window.clearTimeout(timers.get(prId));
    timers.set(prId, window.setTimeout(() => {
      timers.delete(prId);
      setSettledPrs((current) => {
        const next = { ...current };
        delete next[prId];
        return next;
      });
    }, 1_800));
  };

  const openItems = sortAttention(state.attention.filter((item) => !item.resolved_at));
  const attentionVersion = state.attention.map((item) => `${item.id}:${item.resolved_at ?? 'open'}`).join('|');

  useEffect(() => {
    if (state.connectionMode !== 'live') {
      setSecretRequests([]);
      setSecretLoadError(null);
      setSecretRequestsLoading(false);
      setFulfilledReceipts({});
      return undefined;
    }
    let cancelled = false;
    setSecretRequestsLoading(true);
    api.listSecretRequests()
      .then((requests) => {
        if (cancelled) return;
        setSecretRequests(requests);
        setSecretLoadError(null);
      })
      .catch((error: unknown) => {
        if (cancelled) return;
        // A 404 means an older daemon simply does not know interactive secret requests yet.
        if (error instanceof ApiError && error.status === 404) {
          setSecretRequests([]);
          setSecretLoadError(null);
          return;
        }
        setSecretLoadError(error instanceof Error ? error.message : 'Secret requests could not be loaded');
      })
      .finally(() => {
        if (!cancelled) setSecretRequestsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [state.connectionMode, attentionVersion, secretReloadNonce]);

  useEffect(() => {
    if (state.connectionMode !== 'live') {
      setRemoteItems([]);
      setRemoteWarnings([]);
      return undefined;
    }
    let cancelled = false;
    api.getUnifiedAttention()
      .then((res) => {
        if (cancelled) return;
        setRemoteItems(Array.isArray(res.remote) ? res.remote : []);
        setRemoteWarnings(Array.isArray(res.warnings) ? res.warnings : []);
      })
      .catch(() => {
        if (cancelled) return;
        // Older daemons or offline links never block local Needs You.
        setRemoteItems([]);
        setRemoteWarnings([]);
      });
    return () => {
      cancelled = true;
    };
  }, [state.connectionMode, attentionVersion]);

  const handleSecretUpdated = (updated: SecretRequestDto) => {
    setSecretRequests((current) => {
      const exists = current.some((request) => request.id === updated.id);
      return exists
        ? current.map((request) => (request.id === updated.id ? updated : request))
        : [updated, ...current];
    });
    if (updated.status === 'FULFILLED') {
      setFulfilledReceipts((current) => ({ ...current, [updated.id]: updated }));
    } else {
      setFulfilledReceipts((current) => {
        const next = { ...current };
        delete next[updated.id];
        return next;
      });
    }
    setSecretReloadNonce((nonce) => nonce + 1);
  };

  const dismissSecretReceipt = (requestId: string) => {
    setFulfilledReceipts((current) => {
      const next = { ...current };
      delete next[requestId];
      return next;
    });
  };

  const receiptSecrets = Object.values(fulfilledReceipts);
  const receiptIds = new Set(receiptSecrets.map((request) => request.id));
  const pendingSecrets = secretRequests
    .filter((request) => request.status === 'PENDING' && !receiptIds.has(request.id))
    .slice()
    .sort((a, b) => secretExpiryRank(a) - secretExpiryRank(b) || a.created_at.localeCompare(b.created_at));
  const secretCards = new Map<string, SecretRequestDto>();
  for (const request of [...receiptSecrets, ...pendingSecrets]) {
    const existing = secretCards.get(request.id);
    const rank = request.status === 'PENDING' ? 2 : 1;
    const existingRank = existing?.status === 'PENDING' ? 2 : 1;
    if (!existing || rank > existingRank || (rank === existingRank && request.created_at > existing.created_at)) {
      secretCards.set(request.id, request);
    }
  }
  const visibleSecretCards = Array.from(secretCards.values())
    .sort((a, b) => (a.status === 'PENDING' ? 0 : 1) - (b.status === 'PENDING' ? 0 : 1) || secretExpiryRank(a) - secretExpiryRank(b));

  const lineAttentionItemIds = new Set(
    lineActions.actions
      .map((action) => action.attention_item_id)
      .filter((id): id is string => Boolean(id)),
  );
  const dedupedOpenItems = openItems.filter((item) => {
    if (lineAttentionItemIds.has(item.id)) return false;
    if (item.kind !== 'SECRET_REQUEST' || isPairingApprovalItem(item)) return true;
    return !visibleSecretCards.some((request) =>
      request.attention_item_id === item.id
      && Boolean(item.thread_id)
      && request.thread_id === item.thread_id,
    );
  });

  const filteredAttention = dedupedOpenItems.filter((item) => filter === 'all' || attentionFilterKind(item) === filter);
  const filteredLineActions = lineActions.actions.filter(() => filter === 'all' || filter === 'approvals');
  const filteredSecrets = visibleSecretCards.filter(() => filter === 'all' || filter === 'secrets');
  const openPrs = state.forgePrs.filter((pr) => isPrAwaitingOwnerDecision(pr));
  const visiblePrs = state.forgePrs
    .filter((pr) => isPrAwaitingOwnerDecision(pr) || settledPrs[pr.id])
    .map((pr, index) => ({ pr, index }))
    .sort((a, b) => prUrgencyRank(a.pr) - prUrgencyRank(b.pr) || a.index - b.index)
    .map((entry) => entry.pr);
  const filteredPrs = visiblePrs.filter(() => filter === 'all' || filter === 'prs');

  const secretAttentionCount = dedupedOpenItems.filter((item) => attentionFilterKind(item) === 'secrets').length;
  const prAttentionCount = dedupedOpenItems.filter((item) => attentionFilterKind(item) === 'prs').length;
  const approvalAttentionCount = dedupedOpenItems.filter((item) => attentionFilterKind(item) === 'approvals').length;
  const counts: Record<InboxFilter, number> = {
    all: dedupedOpenItems.length + visibleSecretCards.filter((request) => request.status === 'PENDING').length + openPrs.length + lineActions.actions.length,
    secrets: secretAttentionCount + visibleSecretCards.filter((request) => request.status === 'PENDING').length,
    prs: prAttentionCount + openPrs.length,
    approvals: approvalAttentionCount + lineActions.actions.length,
  };

  const waitingCount = counts.all;
  const waitingVisibleCount = filteredAttention.length + filteredSecrets.length + filteredLineActions.length;
  const visibleCount = waitingVisibleCount + filteredPrs.length;
  const anyCardsIncludingReceipts = waitingCount + receiptSecrets.length + Object.keys(settledPrs).length;
  const unknown = Boolean(state.panelErrors.attention || state.panelErrors.forge || secretLoadError || lineActions.error);
  const split = filteredPrs.length > 0 && waitingVisibleCount > 0;
  const visibleCardIds = [
    ...filteredLineActions.map((action) => `line:${action.id}`),
    ...filteredSecrets.map((request) => `secret:${request.id}`),
    ...filteredAttention.map((item) => `attention:${item.id}`),
    ...filteredPrs.map((pr) => `pr:${pr.id}`),
  ];
  useInboxFocusRestoration(visibleCardIds);
  const emptyCopy = filter === 'all'
    ? { title: 'Nothing is visible', body: 'The inbox has cards, but none are visible in this view.' }
    : filterEmptyCopy[filter];

  return (
    <Page width={split ? 'max-w-[1180px]' : 'max-w-[760px]'}>
      <PageHeader
        title="Needs You"
        subtitle="Approvals, decisions, secrets and blockers, most urgent first. Each button acts on its own card only."
        actions={
          <>
            <Stat value={(state.panelErrors.attention || secretLoadError) && waitingCount === 0 ? '?' : waitingCount} label="waiting" tone={waitingCount > 0 ? 'warn' : undefined} />
            <Stat value={state.panelErrors.forge && openPrs.length === 0 ? '?' : openPrs.length} label="open PRs" />
          </>
        }
      />

      <PanelError panel="attention" />
      <PanelError panel="forge" />
      {secretLoadError && (
        <div role="alert" className="panel-error flex items-start gap-2 px-3 py-2 text-[13px] font-medium text-ink">
          <CircleAlert className="mt-0.5 size-4 shrink-0 text-warn" />
          Secret requests could not be loaded, so this inbox may be incomplete. {secretLoadError}
        </div>
      )}

      {lineActions.error && (
        <div role="alert" className="panel-error flex items-start gap-2 px-3 py-2 text-[13px] font-medium text-ink">
          <CircleAlert className="mt-0.5 size-4 shrink-0 text-warn" />
          LINE project confirmations could not be loaded. {lineActions.error}
        </div>
      )}

      {(secretRequestsLoading || (lineActions.loading && lineActions.actions.length === 0)) && (
        <p role="status" className="hint -my-2 flex items-center gap-2">
          <span className="size-1.5 animate-pulse rounded-full bg-accent" aria-hidden />
          {secretRequestsLoading ? 'Checking for private secret requests…' : 'Listening for LINE confirmations…'}
        </p>
      )}

      <div className="card flex w-fit max-w-full self-start gap-1 overflow-x-auto p-1 max-sm:w-full max-sm:self-stretch" role="group" aria-label="Needs You filters">
        {filterOrder.map((tab) => {
          const selected = filter === tab.id;
          return (
            <button
              key={tab.id}
              type="button"
              aria-pressed={selected}
              onClick={() => setFilter(tab.id)}
              data-inbox-filter={tab.id}
              className={cx(
                'min-h-11 shrink-0 whitespace-nowrap rounded-[10px] px-2.5 text-[13px] font-semibold transition-colors max-sm:px-2',
                selected ? 'bg-accent-soft text-accent shadow-[inset_0_0_0_1px_var(--accent-soft)]' : 'text-ink-2 hover:bg-hover hover:text-ink',
              )}
            >
              {tab.label} <span className="ml-1 font-mono text-xs tabular-nums">{counts[tab.id]}</span>
            </button>
          );
        })}
      </div>

      {(filter === 'all' || filter === 'prs') && <TrackPrForm />}

      <div className={cx('grid items-start gap-5', split && 'xl:grid-cols-[minmax(0,1fr)_400px]')}>
        {(filteredSecrets.length > 0 || filteredAttention.length > 0 || filteredLineActions.length > 0) && (
          <section className="flex min-w-0 flex-col gap-3">
            <h2 className="eyebrow">Waiting on you</h2>
            {filteredLineActions.map((action) => (
              <LineActionCard
                key={action.id}
                action={action}
                projects={lineActions.projects}
                busy={lineActions.resolvingId !== null}
                resolving={lineActions.resolvingId === action.id}
                agent={state.agents.find((agent) => agent.id === action.agent_id)}
                inbox
                onResolve={lineActions.resolve}
              />
            ))}
            {filteredSecrets.map((request) => (
              <SecretRequestCard
                key={request.id}
                request={request}
                agent={state.agents.find((agent) => agent.id === request.agent_id)}
                onUpdated={handleSecretUpdated}
                onDismiss={dismissSecretReceipt}
              />
            ))}
            {filteredAttention.map((item) => (
              <AttentionCard key={item.id} item={item} agent={state.agents.find((agent) => agent.id === item.agent_id)} />
            ))}
          </section>
        )}

        {filteredPrs.length > 0 && (
          <section className="flex min-w-0 flex-col gap-3">
            <h2 className="eyebrow">Tracked pull requests</h2>
            {filteredPrs.map((pr) => <PullRequestCard key={pr.id} pr={pr} settledDecision={settledPrs[pr.id]} onDecisionSettled={(decision) => markPrSettled(pr.id, decision)} />)}
          </section>
        )}
      </div>

      {anyCardsIncludingReceipts > 0 && visibleCount === 0 && (
        <div data-inbox-empty tabIndex={-1} className="inset p-4 text-center">
          <h2 className="text-sm font-semibold text-ink">{emptyCopy.title}</h2>
          <p className="mt-1 text-[13px] text-ink-2">{emptyCopy.body}</p>
          <button type="button" className="outline-button mt-3 min-h-11 px-3" onClick={() => setFilter('all')}>Show all</button>
        </div>
      )}

      {remoteWarnings.length > 0 && (
        <div role="status" className="flex flex-wrap items-center gap-2 rounded-xl bg-warn-soft px-3 py-2 text-xs text-warn">
          <CircleAlert className="size-3.5 shrink-0" />
          <span>
            Unreachable linked machine{remoteWarnings.length === 1 ? '' : 's'}:{' '}
            {remoteWarnings.map((w) => w.environment_label).join(', ')}
          </span>
        </div>
      )}

      {remoteItems.length > 0 && (
        <section className="flex min-w-0 flex-col gap-3" aria-label="Needs You from linked machines" data-testid="remote-attention-section">
          <h2 className="eyebrow flex items-center gap-1.5">
            <Laptop className="size-3.5 text-accent" /> From linked machines
          </h2>
          {remoteItems.map((item) => {
            const meta = attentionMeta(item.kind);
            const Icon = meta.icon;
            return (
              <article key={`${item.environment_id}:${item.id}`} className="card p-3.5">
                <div className="flex flex-wrap items-center gap-1.5">
                  <span className="chip" data-tone="accent">
                    <Laptop className="size-3" /> {item.environment_label}
                  </span>
                  <span className="chip" data-tone={meta.tone}>
                    <Icon className="size-3" /> {meta.label}
                  </span>
                  <span className="ml-auto text-xs text-ink-3">{timeAgo(item.created_at)}</span>
                </div>
                <h3 className="mt-2 text-sm font-semibold text-ink">{item.title}</h3>
                {item.summary && <p className="mt-1 text-[13px] leading-relaxed text-ink-2">{item.summary}</p>}
                <p className="hint mt-2">Resolve this item directly on <strong>{item.environment_label}</strong> (target machine owns authorization).</p>
              </article>
            );
          })}
        </section>
      )}

      {anyCardsIncludingReceipts === 0 && remoteItems.length === 0 && !unknown && (
        <div data-inbox-empty tabIndex={-1}>
          <EmptyState title="Inbox zero — beautifully quiet" mascot="calm" mood="PAUSED">
            Nothing needs a decision. Your droplet is taking a little nap.
          </EmptyState>
        </div>
      )}
      <p className="hint flex items-start gap-1.5">
        <ShieldCheck className="mt-0.5 size-3.5 shrink-0" />
        Check the evidence before approving. Secrets are brokered through the vault, and if an action fails its card stays here with the error.
      </p>
    </Page>
  );
}

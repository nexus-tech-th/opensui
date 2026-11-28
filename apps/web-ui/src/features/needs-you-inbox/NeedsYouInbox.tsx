import { useRef, useState } from 'react';
import {
  ArrowUpRight,
  Bell,
  BellRing,
  ChevronDown,
  ChevronUp,
  CircleAlert,
  Clock3,
  ExternalLink,
  FileDiff,
  KeyRound,
  Lock,
  MessageCircleQuestion,
  ShieldCheck,
  Terminal,
  Wrench,
} from 'lucide-react';
import { DropletView } from '../../components/sui-droplet-3d';
import { PrDecision } from '../../components/review/PrDecision';
import { PrGuide } from '../../components/review/PrGuide';
import { isOpenPrStatus } from '../../components/chat/review-binding';
import { EmptyState } from '../../components/ui/EmptyState';
import { Markdown } from '../../components/ui/Markdown';
import { PanelError } from '../../components/ui/PanelError';
import { Page, PageHeader, RiskBadge, Stat } from '../../components/ui/primitives';
import { checksTone, sortAttention, type Tone } from '../../lib/status';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Agent, AttentionItem, AttentionKind, ForgePrSummaryDto } from '../../types/protocol';

const kindMeta: Record<AttentionKind, { icon: typeof Bell; label: string; tone: Tone }> = {
  DIFF_APPROVAL: { icon: FileDiff, label: 'PR / Diff Approval', tone: 'good' },
  ARCHITECTURE_QUESTION: { icon: MessageCircleQuestion, label: 'Architecture Question', tone: 'iris' },
  SECRET_REQUEST: { icon: KeyRound, label: 'Secret Request', tone: 'warn' },
  BUILD_BLOCKER: { icon: Wrench, label: 'Build Blocker', tone: 'bad' },
  COMMAND_APPROVAL: { icon: Terminal, label: 'Command Approval', tone: 'warn' },
};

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
  const busy = Boolean(state.busy[`attention:${item.id}`]);
  const storedAs = state.vaultReceipts[item.id];

  if (storedAs) {
    return (
      <div role="status" className="mt-3 flex flex-wrap items-center gap-2 rounded-xl bg-warn-soft p-3">
        <ShieldCheck className="size-4 text-good" />
        <span className="min-w-0 flex-1 text-xs text-ink">
          Stored in the vault as <b className="font-mono font-semibold break-all">{storedAs}</b>, but the request is still open. No need to paste it again.
        </span>
        <button type="button" disabled={busy} onClick={() => void retrySecretResolve(item)} className="cute-button">
          {busy ? 'Retrying…' : 'Retry resolving'}
        </button>
      </div>
    );
  }

  return (
    <form
      className="mt-3 flex flex-col gap-2 sm:flex-row"
      onSubmit={(event) => {
        event.preventDefault();
        const input = inputRef.current;
        if (!input?.value) return;
        const submission = provideSecret(item, input.value);
        input.value = '';
        void submission;
      }}
    >
      <label className="relative flex-1">
        <span className="sr-only">Secret value for {item.title}</span>
        <Lock className="absolute top-1/2 left-3 size-3.5 -translate-y-1/2 text-ink-3" aria-hidden />
        <input
          ref={inputRef}
          type="password"
          autoComplete="off"
          spellCheck={false}
          placeholder="Paste once — sent to the daemon vault, never to chat"
          className="field pl-9!"
        />
      </label>
      <button type="submit" disabled={busy} className="cute-button min-h-9">
        {busy ? 'Storing…' : 'Provide once'}
      </button>
    </form>
  );
}

function PullRequestCard({ pr }: { pr: ForgePrSummaryDto }) {
  const { state, loadPrGuide } = useWorkspace();
  const [open, setOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const guide = state.prGuidesById[pr.id];

  const toggleGuide = async () => {
    const opening = !open;
    setOpen(opening);
    if (opening && !guide) {
      setLoading(true);
      try {
        await loadPrGuide(pr.id);
      } finally {
        setLoading(false);
      }
    }
  };

  return (
    <article className="card overflow-hidden" aria-label={`Pull request #${pr.number}`}>
      <div className="p-3.5">
        <div className="flex items-start gap-2">
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5">
            <RiskBadge risk={pr.risk_level} />
            <span className="chip" data-tone={checksTone(pr.checks_state)}>
              checks {pr.checks_state}
            </span>
            <span className="chip tabular-nums">
              <Clock3 className="size-3" /> ~{pr.estimated_review_seconds}s review
            </span>
            {pr.status !== 'open' && <span className="chip">{pr.status.replaceAll('_', ' ')}</span>}
          </div>
          {pr.url && /^https?:\/\//i.test(pr.url) && (
            <a href={pr.url} target="_blank" rel="noreferrer noopener" className="ghost-button -mt-1 -mr-1 size-8 shrink-0" aria-label={`Open pull request #${pr.number}`}>
              <ExternalLink className="size-4" />
            </a>
          )}
        </div>
        <h3 className="mt-2 text-sm leading-snug font-semibold text-ink">
          <span className="font-mono text-[13px] font-medium text-ink-3">#{pr.number}</span> {pr.title}
        </h3>
        <p className="mt-1 font-mono text-[11.5px] leading-relaxed break-all text-ink-3">
          {pr.repo} · {pr.branch}
        </p>

        {open && (
          <div className="inset mt-3 p-3">
            {loading && <div className="hint">Summoning the 60-second guide…</div>}
            {!loading && guide && <PrGuide guide={guide} prRisk={pr.risk_level} />}
            {!loading && !guide && (
              <div className="hint">
                No guide available. <button type="button" className="underline underline-offset-2" onClick={() => void loadPrGuide(pr.id)}>Retry</button>
              </div>
            )}
          </div>
        )}

        <div className="mt-3 flex flex-wrap items-center gap-2">
          <PrDecision pr={pr} />
          <button type="button" onClick={() => void toggleGuide()} aria-expanded={open} className="ghost-button h-8 px-2 max-md:h-10">
            {open ? <ChevronUp className="size-4" /> : <ChevronDown className="size-4" />}
            ดู 60s Review Guide
          </button>
        </div>
      </div>
    </article>
  );
}

function AttentionCard({ item, agent }: { item: AttentionItem; agent?: Agent }) {
  const { state, resolveAttention, selectThread } = useWorkspace();
  const [guideOpen, setGuideOpen] = useState(false);
  const meta = attentionMeta(item.kind);
  const Icon = meta.icon;
  const busy = Boolean(state.busy[`attention:${item.id}`]);
  const isSecret = item.kind === 'SECRET_REQUEST';
  const isCommand = item.kind === 'COMMAND_APPROVAL';
  // The password field is the "Provide once" action, and a stored secret only needs resolving.
  const options = item.options.filter((option) => !(isSecret && (option === 'Provide once' || state.vaultReceipts[item.id])));

  return (
    <article className="card p-3.5 md:p-4" aria-label={item.title} data-attention-id={item.id}>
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
            <span className="chip capitalize" data-tone={meta.tone}>
              <Icon className="size-3" /> {meta.label}
            </span>
            <span className="text-[11.5px] text-ink-3">
              {agent ? `${agent.name} · ` : ''}
              {timeAgo(item.created_at)}
            </span>
          </div>
          <h3 className="mt-1.5 text-[14.5px] leading-snug font-semibold tracking-[-0.005em] text-ink">{item.title}</h3>
          {!isCommand && <Markdown variant="chat" source={item.summary} className="mt-1 text-[13.5px] text-ink-2" />}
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
            <p className="mt-2 flex items-start gap-1.5 text-xs font-medium text-warn">
              <CircleAlert className="mt-px size-3.5 shrink-0" /> The daemon held this command back. Read all of it before you allow it.
            </p>
          </>
        )}

        {item.kind === 'DIFF_APPROVAL' && (
          <div className="mt-2">
            <button type="button" onClick={() => setGuideOpen((open) => !open)} aria-expanded={guideOpen} className="ghost-button -ml-2 h-8 px-2 text-accent!">
              {guideOpen ? <ChevronUp className="size-4" /> : <ChevronDown className="size-4" />}
              How to review this in 60 seconds
            </button>
            {guideOpen && (
              <ol className="mt-1 grid gap-1.5 text-xs text-ink-2 sm:grid-cols-2">
                {[
                  ['0–15s', 'scan the diffstat and files touched'],
                  ['15–30s', 'find real test or screen evidence'],
                  ['30–45s', 'inspect the riskiest hunk'],
                  ['45–60s', 'approve or request changes'],
                ].map(([when, what]) => (
                  <li key={when} className="inset px-2.5 py-2">
                    <span className="font-mono text-[11px] font-medium text-ink tabular-nums">{when}</span> {what}
                  </li>
                ))}
              </ol>
            )}
          </div>
        )}

        {isSecret && <SecretInput item={item} />}

        <div className="mt-3 flex flex-wrap items-center gap-2">
          {options.map((option, index) => {
            // Running a held command should never be the effortless default.
            const primary = !isCommand && !isSecret && index === 0;
            const guarded = isCommand && /^\s*(approve|allow|run)\b/i.test(option);
            return (
              <button
                key={option}
                type="button"
                disabled={busy}
                onClick={() => {
                  if (option === 'ดู 60s Review Guide') {
                    setGuideOpen(true);
                    return;
                  }
                  void resolveAttention(item, option);
                }}
                className={cx(primary ? 'cute-button' : 'outline-button', 'max-md:min-h-10')}
                data-tone={guarded ? 'warn' : undefined}
              >
                {option}
              </button>
            );
          })}
          {item.thread_id && (
            <button type="button" onClick={() => selectThread(item.thread_id ?? '')} className="ghost-button h-8 px-2 max-md:h-10">
              Open thread
              <ArrowUpRight className="size-3.5" />
            </button>
          )}
        </div>
        {item.options.length === 0 && !isSecret && (
          <p className="hint mt-2">The daemon attached no choices to this request. Open the thread to respond.</p>
        )}
        {isSecret && (
          <p className="hint mt-2 flex items-start gap-1.5">
            <Lock className="mt-0.5 size-3 shrink-0" /> Sent only to the daemon’s vault endpoint. This page never stores or echoes the value; the agent receives a reference.
          </p>
        )}
      </div>
    </article>
  );
}

export function NeedsYouInbox() {
  const { state } = useWorkspace();
  const openItems = sortAttention(state.attention.filter((item) => !item.resolved_at));
  const openPrs = state.forgePrs.filter((pr) => isOpenPrStatus(pr.status));
  const unknown = Boolean(state.panelErrors.attention || state.panelErrors.forge);
  const split = openPrs.length > 0 && openItems.length > 0;

  return (
    <Page width={split ? 'max-w-[1180px]' : 'max-w-[760px]'}>
      <PageHeader
        title="Needs You"
        subtitle="Approvals, decisions, secrets and blockers, most urgent first. Each button acts on its own card only."
        actions={
          <>
            <Stat value={state.panelErrors.attention && openItems.length === 0 ? '?' : openItems.length} label="waiting" tone={openItems.length > 0 ? 'bad' : undefined} />
            <Stat value={state.panelErrors.forge && openPrs.length === 0 ? '?' : openPrs.length} label="open PRs" />
          </>
        }
      />

      <PanelError panel="attention" />
      <PanelError panel="forge" />

      <div className={cx('grid items-start gap-5', split && 'xl:grid-cols-[minmax(0,1fr)_400px]')}>
        {openItems.length > 0 && (
          <section className="flex min-w-0 flex-col gap-3">
            <h2 className="eyebrow">Waiting on you</h2>
            {openItems.map((item) => (
              <AttentionCard key={item.id} item={item} agent={state.agents.find((agent) => agent.id === item.agent_id)} />
            ))}
          </section>
        )}

        {openPrs.length > 0 && (
          <section className="flex min-w-0 flex-col gap-3">
            <h2 className="eyebrow">Tracked pull requests</h2>
            {openPrs.map((pr) => <PullRequestCard key={pr.id} pr={pr} />)}
          </section>
        )}
      </div>

      {openItems.length === 0 && openPrs.length === 0 && !unknown && (
        <EmptyState title="Inbox zero — beautifully quiet" mascot="calm" mood="PAUSED">
          Nothing needs a decision. Your droplet is taking a little nap.
        </EmptyState>
      )}
      <p className="hint flex items-start gap-1.5">
        <ShieldCheck className="mt-0.5 size-3.5 shrink-0" />
        Check the evidence before approving. Secrets are brokered through the vault, and if an action fails its card stays here with the error.
      </p>
    </Page>
  );
}

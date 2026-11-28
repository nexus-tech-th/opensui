import { useRef, useState } from 'react';
import {
  Bell,
  BellRing,
  ChevronDown,
  ChevronUp,
  CircleAlert,
  Clock3,
  ExternalLink,
  FileDiff,
  GitPullRequest,
  KeyRound,
  ListChecks,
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
import { PanelError } from '../../components/ui/PanelError';
import { cx, hexToRgba, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Agent, AttentionItem, AttentionKind, ForgePrSummaryDto } from '../../types/protocol';

const kindMeta: Record<AttentionKind, { icon: typeof Bell; label: string; color: string }> = {
  DIFF_APPROVAL: { icon: FileDiff, label: 'PR / Diff Approval', color: '#10b981' },
  ARCHITECTURE_QUESTION: { icon: MessageCircleQuestion, label: 'Architecture Question', color: '#8b5cf6' },
  SECRET_REQUEST: { icon: KeyRound, label: 'Secret Request', color: '#d97706' },
  BUILD_BLOCKER: { icon: Wrench, label: 'Build Blocker', color: '#f43f5e' },
  COMMAND_APPROVAL: { icon: Terminal, label: 'Command Approval', color: '#ea580c' },
};

/** A newer daemon may raise kinds this build has never heard of; they still need a card. */
export function attentionMeta(kind: string): { icon: typeof Bell; label: string; color: string } {
  return kindMeta[kind as AttentionKind] ?? { icon: BellRing, label: kind.toLowerCase().replaceAll('_', ' '), color: '#0ea5e9' };
}

function riskColor(risk: string): string {
  const normalized = risk.toLowerCase();
  if (normalized.includes('high') || normalized.includes('critical')) return '#e11d48';
  if (normalized.includes('medium') || normalized.includes('moderate')) return '#d97706';
  return '#059669';
}

function checksColor(checks: string): string {
  const normalized = checks.toLowerCase();
  if (normalized.includes('pass') || normalized.includes('success')) return '#047857';
  if (normalized.includes('fail') || normalized.includes('error')) return '#be123c';
  return '#0369a1';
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
      <div role="status" className="mt-3 flex flex-wrap items-center gap-2 rounded-2xl border border-amber-200 bg-amber-50 p-3">
        <ShieldCheck className="size-4 text-emerald-600" />
        <span className="min-w-0 flex-1 text-xs font-bold text-amber-900">
          Stored in the vault as <b className="break-all">{storedAs}</b>, but the request is still open. No need to paste it again.
        </span>
        <button type="button" disabled={busy} onClick={() => void retrySecretResolve(item)} className="cute-button rounded-2xl px-3 py-2 text-xs font-black">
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
        <Lock className="absolute top-1/2 left-3 size-4 -translate-y-1/2 text-slate-400" aria-hidden />
        <input
          ref={inputRef}
          type="password"
          autoComplete="off"
          spellCheck={false}
          placeholder="Paste once — sent to the daemon vault, never to chat"
          className="w-full rounded-2xl border border-amber-200 bg-white/70 py-2.5 pr-3 pl-9 text-sm font-semibold focus:border-amber-400"
        />
      </label>
      <button type="submit" disabled={busy} className="cute-button rounded-2xl px-4 py-2 text-xs font-black">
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
  const risk = riskColor(pr.risk_level);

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
    <article className="soft-card overflow-hidden rounded-[1.7rem]" style={{ borderColor: hexToRgba(risk, 0.32) }} aria-label={`Pull request #${pr.number}`}>
      <div className="p-4">
        <div className="flex flex-wrap items-start gap-3">
          <div className="grid size-12 shrink-0 place-items-center rounded-2xl text-white shadow-md" style={{ background: risk }}>
            <GitPullRequest className="size-6" />
          </div>
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="rounded-full px-2 py-0.5 text-[10px] font-black uppercase" style={{ background: hexToRgba(risk, 0.15), color: risk }}>
                {pr.risk_level} risk
              </span>
              <span className="rounded-full bg-white/60 px-2 py-0.5 text-[10px] font-black uppercase" style={{ color: checksColor(pr.checks_state) }}>
                checks: {pr.checks_state}
              </span>
              <span className="inline-flex items-center gap-1 rounded-full bg-sky-50 px-2 py-0.5 text-[10px] font-black text-sky-700">
                <Clock3 className="size-3" /> ~{pr.estimated_review_seconds}s review
              </span>
              <span className="rounded-full bg-white/60 px-2 py-0.5 text-[10px] font-black text-slate-500">{pr.status.replaceAll('_', ' ')}</span>
            </div>
            <h3 className="mt-1 text-base font-black text-slate-900">#{pr.number} · {pr.title}</h3>
            <p className="mt-1 text-sm font-semibold break-all text-slate-600">{pr.repo} · <span className="font-mono text-xs">{pr.branch}</span></p>
          </div>
          {pr.url && /^https?:\/\//i.test(pr.url) && (
            <a href={pr.url} target="_blank" rel="noreferrer noopener" className="icon-button size-9" aria-label={`Open pull request #${pr.number}`}>
              <ExternalLink className="size-4" />
            </a>
          )}
        </div>

        {open && (
          <div className="mt-4 rounded-3xl border border-sky-100 bg-sky-50/60 p-3">
            {loading && <div className="rounded-2xl bg-white/60 p-3 text-xs font-bold text-slate-500">Summoning the 60-second guide…</div>}
            {!loading && guide && <PrGuide guide={guide} />}
            {!loading && !guide && (
              <div className="rounded-2xl bg-white/60 p-3 text-xs font-bold text-slate-500">
                No guide available. <button type="button" className="underline" onClick={() => void loadPrGuide(pr.id)}>Retry</button>
              </div>
            )}
          </div>
        )}

        <div className="mt-4 flex flex-wrap gap-2">
          <button type="button" onClick={() => void toggleGuide()} aria-expanded={open} className="icon-button h-9 rounded-full px-3 text-xs font-black">
            {open ? <ChevronUp className="mr-1 size-4" /> : <ChevronDown className="mr-1 size-4" />}
            ดู 60s Review Guide
          </button>
          <PrDecision pr={pr} />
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
  const color = meta.color;
  const busy = Boolean(state.busy[`attention:${item.id}`]);
  const isSecret = item.kind === 'SECRET_REQUEST';
  const isCommand = item.kind === 'COMMAND_APPROVAL';
  // The password field is the "Provide once" action, and a stored secret only needs resolving.
  const options = item.options.filter((option) => !(isSecret && (option === 'Provide once' || state.vaultReceipts[item.id])));

  return (
    <article className="soft-card overflow-hidden rounded-[1.7rem]" style={{ borderColor: hexToRgba(color, 0.36) }} aria-label={item.title} data-attention-id={item.id}>
      <div className="p-4">
        <div className="flex flex-wrap items-start gap-3">
          {agent ? (
            <div className="relative size-14 shrink-0">
              <DropletView size="sm" config={agent.droplet_config} status={agent.status} className="absolute inset-0" label={`${agent.name} needs attention`} />
            </div>
          ) : (
            <div className="grid size-12 shrink-0 place-items-center rounded-2xl" style={{ background: hexToRgba(color, 0.2) }}>
              <Icon className="size-6" style={{ color }} />
            </div>
          )}
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10px] font-black uppercase" style={{ background: hexToRgba(color, 0.14), color }}>
                <Icon className="size-3" /> {meta.label}
              </span>
              <span className="text-[11px] font-bold text-slate-400">
                {agent ? `${agent.name} · ` : ''}
                {timeAgo(item.created_at)}
              </span>
            </div>
            <h3 className="mt-1 text-base font-black text-slate-900">{item.title}</h3>
            <p className={cx('mt-1 text-sm leading-relaxed font-semibold break-words whitespace-pre-wrap text-slate-600', isCommand && 'rounded-2xl bg-slate-900/90 p-3 font-mono text-xs text-amber-100')}>
              {item.summary}
            </p>
          </div>
        </div>

        {isCommand && (
          <p className="mt-2 flex items-center gap-1.5 text-[11px] font-black text-orange-700">
            <CircleAlert className="size-3.5 shrink-0" /> The daemon held this command back. Read all of it before you allow it.
          </p>
        )}

        {item.kind === 'DIFF_APPROVAL' && (
          <div className="mt-4 rounded-3xl border border-emerald-100 bg-emerald-50/65 p-3">
            <button type="button" onClick={() => setGuideOpen((open) => !open)} aria-expanded={guideOpen} className="flex w-full items-center justify-between text-left text-sm font-black text-emerald-800">
              How to review this in 60 seconds
              <span aria-hidden>{guideOpen ? '−' : '+'}</span>
            </button>
            {guideOpen && (
              <ol className="mt-3 grid gap-2 text-xs font-bold text-slate-600 md:grid-cols-2">
                <li className="rounded-2xl bg-white/70 p-2"><b>0–15s:</b> scan the diffstat and files touched</li>
                <li className="rounded-2xl bg-white/70 p-2"><b>15–30s:</b> find real test or screen evidence</li>
                <li className="rounded-2xl bg-white/70 p-2"><b>30–45s:</b> inspect the riskiest hunk</li>
                <li className="rounded-2xl bg-white/70 p-2"><b>45–60s:</b> approve or request changes</li>
              </ol>
            )}
          </div>
        )}

        {isSecret && <SecretInput item={item} />}

        <div className="mt-4 flex flex-wrap gap-2">
          {options.map((option, index) => (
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
              className={cx(
                'rounded-full px-3 py-2 text-xs font-black transition',
                // Running a held command should never be the effortless default.
                !isCommand && !isSecret && index === 0 ? 'cute-button' : 'border border-white/60 bg-white/60 text-slate-700 hover:bg-white/90',
                isCommand && /^\s*(approve|allow|run)\b/i.test(option) && 'border-orange-300! bg-orange-50! text-orange-800!',
              )}
            >
              {option}
            </button>
          ))}
          {item.thread_id && (
            <button type="button" onClick={() => selectThread(item.thread_id ?? '')} className="icon-button h-9 rounded-full px-3 text-xs font-black">
              Open thread
            </button>
          )}
        </div>
        {item.options.length === 0 && !isSecret && (
          <p className="mt-2 text-xs font-bold text-slate-500">The daemon attached no choices to this request. Open the thread to respond.</p>
        )}
        {isSecret && (
          <div className="mt-3 flex items-start gap-1.5 text-[11px] font-black text-amber-700">
            <Lock className="mt-0.5 size-3 shrink-0" /> Sent only to the daemon’s vault endpoint. This page never stores or echoes the value; the agent receives a reference.
          </div>
        )}
      </div>
    </article>
  );
}

export function NeedsYouInbox() {
  const { state } = useWorkspace();
  const openItems = state.attention.filter((item) => !item.resolved_at);
  const openPrs = state.forgePrs.filter((pr) => isOpenPrStatus(pr.status));
  const unknown = Boolean(state.panelErrors.attention || state.panelErrors.forge);

  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-4xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <h1 className="flex items-center gap-2 text-2xl font-black text-slate-900"><Bell className="size-6 text-rose-400" /> Needs You</h1>
              <p className="mt-1 text-sm font-semibold text-slate-500">One calm tray for approvals, decisions, secret requests, and blockers.</p>
            </div>
            <div className="flex gap-2">
              <div className="rounded-3xl bg-rose-50 px-4 py-2 text-center">
                <div className="text-2xl font-black text-rose-500">{state.panelErrors.attention && openItems.length === 0 ? '?' : openItems.length}</div>
                <div className="text-[10px] font-black text-rose-400 uppercase">attention</div>
              </div>
              <div className="rounded-3xl bg-emerald-50 px-4 py-2 text-center">
                <div className="text-2xl font-black text-emerald-500">{state.panelErrors.forge && openPrs.length === 0 ? '?' : openPrs.length}</div>
                <div className="text-[10px] font-black text-emerald-400 uppercase">open prs</div>
              </div>
            </div>
          </div>
        </header>

        <PanelError panel="attention" />
        <PanelError panel="forge" />

        {openItems.length > 0 && (
          <section className="space-y-3">
            <div>
              <h2 className="text-xs font-black tracking-wide text-rose-700 uppercase">Attention cards</h2>
              <div className="text-[11px] font-bold text-slate-500">Each button acts on its own card only.</div>
            </div>
            {openItems.map((item) => (
              <AttentionCard key={item.id} item={item} agent={state.agents.find((agent) => agent.id === item.agent_id)} />
            ))}
          </section>
        )}

        {openPrs.length > 0 && (
          <section className="space-y-3">
            <div>
              <h2 className="text-xs font-black tracking-wide text-emerald-700 uppercase">Tracked pull requests</h2>
              <div className="text-[11px] font-bold text-slate-500">Walkthroughs from the daemon, with a decision per PR.</div>
            </div>
            {openPrs.map((pr) => <PullRequestCard key={pr.id} pr={pr} />)}
          </section>
        )}

        {openItems.length === 0 && openPrs.length === 0 && !unknown && (
          <EmptyState title="Inbox zero — beautifully quiet" mascot="calm" mood="PAUSED">
            Nothing needs a decision. Your droplet is taking a little nap. 💤
          </EmptyState>
        )}
        <div className="grid gap-3 md:grid-cols-3">
          {[
            { icon: ListChecks, title: 'Check the evidence', text: 'Open the guide or the thread before approving anything.' },
            { icon: Lock, title: 'Secrets brokered', text: 'Password fields are masked and never enter chat state.' },
            { icon: CircleAlert, title: 'Honest failures', text: 'If an action fails, the card stays here with the error.' },
          ].map((item) => (
            <div key={item.title} className="soft-card rounded-3xl p-4">
              <item.icon className="size-5 text-sky-500" />
              <div className="mt-2 text-sm font-black text-slate-800">{item.title}</div>
              <div className="mt-1 text-xs font-semibold text-slate-500">{item.text}</div>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}

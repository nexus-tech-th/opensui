import { useRef, useState } from 'react';
import {
  Bell,
  CheckCircle2,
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
  Wrench,
  XCircle,
} from 'lucide-react';
import { cx, hexToRgba, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Agent, AttentionItem, ForgePrSummaryDto } from '../../types/protocol';
import { DropletView } from '../../components/sui-droplet-3d';

const kindMeta = {
  DIFF_APPROVAL: { icon: FileDiff, label: 'PR / Diff Approval', color: '#34d399' },
  ARCHITECTURE_QUESTION: { icon: MessageCircleQuestion, label: 'Architecture Question', color: '#8b5cf6' },
  SECRET_REQUEST: { icon: KeyRound, label: 'Secret Request', color: '#f59e0b' },
  BUILD_BLOCKER: { icon: Wrench, label: 'Build Blocker', color: '#fb7185' },
} as const;

function riskColor(risk: string): string {
  const normalized = risk.toLowerCase();
  if (normalized.includes('high') || normalized.includes('critical')) return '#fb7185';
  if (normalized.includes('medium') || normalized.includes('moderate')) return '#f59e0b';
  return '#34d399';
}

function checksColor(checks: string): string {
  const normalized = checks.toLowerCase();
  if (normalized.includes('pass') || normalized.includes('success')) return '#059669';
  if (normalized.includes('fail') || normalized.includes('error')) return '#e11d48';
  return '#0284c7';
}

function SecretInput({ onSubmit }: { onSubmit: (secret: string) => void }) {
  const inputRef = useRef<HTMLInputElement>(null);
  return (
    <form
      className="mt-3 flex flex-col gap-2 sm:flex-row"
      onSubmit={(event) => {
        event.preventDefault();
        const secret = inputRef.current?.value ?? '';
        if (!secret) return;
        onSubmit(secret);
        if (inputRef.current) inputRef.current.value = '';
      }}
    >
      <label className="relative flex-1">
        <Lock className="absolute top-1/2 left-3 size-4 -translate-y-1/2 text-slate-400" />
        <input
          ref={inputRef}
          type="password"
          autoComplete="off"
          placeholder="Paste once — brokered, never echoed or stored in chat"
          className="w-full rounded-2xl border border-amber-200 bg-white/70 py-2.5 pr-3 pl-9 text-sm font-semibold outline-none focus:border-amber-400"
        />
      </label>
      <button type="submit" className="cute-button rounded-2xl px-4 py-2 text-xs font-black">Provide once</button>
    </form>
  );
}

function PullRequestCard({ pr }: { pr: ForgePrSummaryDto }) {
  const { state, loadPrGuide, reviewPullRequest } = useWorkspace();
  const [open, setOpen] = useState(false);
  const [loading, setLoading] = useState(false);
  const guide = state.prGuidesById[pr.id];
  const risk = riskColor(pr.risk_level);
  const checks = checksColor(pr.checks_state);

  const toggleGuide = async () => {
    if (open) {
      setOpen(false);
      return;
    }
    setOpen(true);
    if (!guide) {
      setLoading(true);
      try {
        await loadPrGuide(pr.id);
      } finally {
        setLoading(false);
      }
    }
  };

  return (
    <article className="soft-card overflow-hidden rounded-[1.7rem]" style={{ borderColor: hexToRgba(risk, 0.32) }}>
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
              <span className="rounded-full bg-white/60 px-2 py-0.5 text-[10px] font-black uppercase" style={{ color: checks }}>
                checks: {pr.checks_state}
              </span>
              <span className="inline-flex items-center gap-1 rounded-full bg-sky-50 px-2 py-0.5 text-[10px] font-black text-sky-700">
                <Clock3 className="size-3" /> ~{pr.estimated_review_seconds}s review
              </span>
              <span className="rounded-full bg-white/60 px-2 py-0.5 text-[10px] font-black text-slate-500">{pr.status.replaceAll('_', ' ')}</span>
            </div>
            <h3 className="mt-1 text-base font-black text-slate-900">#{pr.number} · {pr.title}</h3>
            <p className="mt-1 text-sm font-semibold text-slate-600">{pr.repo} · <span className="font-mono text-xs">{pr.branch}</span></p>
          </div>
          {pr.url && (
            <a href={pr.url} target="_blank" rel="noreferrer" className="icon-button size-9" aria-label={`Open pull request #${pr.number}`}>
              <ExternalLink className="size-4" />
            </a>
          )}
        </div>

        {open && (
          <div className="mt-4 rounded-3xl border border-sky-100 bg-sky-50/60 p-3">
            {loading && <div className="rounded-2xl bg-white/60 p-3 text-xs font-bold text-slate-500">Summoning the 60-second guide…</div>}
            {!loading && guide && (
              <div>
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="text-sm font-black text-slate-900">60-second mobile review guide</div>
                  <span className="rounded-full bg-white/70 px-2 py-1 text-[10px] font-black text-sky-700">~{guide.estimated_review_seconds}s · {guide.risk_level} risk</span>
                </div>
                <p className="mt-1 text-xs leading-relaxed font-semibold text-slate-600">{guide.summary}</p>
                <div className="mt-3 space-y-2">
                  {guide.walkthrough_steps
                    .slice()
                    .sort((a, b) => a.order - b.order)
                    .map((step) => (
                      <div key={step.order} className="rounded-2xl bg-white/70 p-3">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="grid size-6 place-items-center rounded-full bg-sky-100 text-[10px] font-black text-sky-700">{step.order}</span>
                          <span className="text-xs font-black text-slate-800">{step.title}</span>
                          <span className="rounded-full bg-sky-50 px-2 py-0.5 font-mono text-[10px] font-bold text-sky-700">{step.file_path}</span>
                        </div>
                        <p className="mt-2 text-xs leading-relaxed font-semibold text-slate-600">{step.explanation}</p>
                        {step.risk_note && <div className="mt-2 rounded-xl bg-amber-50 px-2 py-1 text-[10px] font-black text-amber-700">risk note: {step.risk_note}</div>}
                      </div>
                    ))}
                </div>
              </div>
            )}
            {!loading && !guide && <div className="rounded-2xl bg-white/60 p-3 text-xs font-bold text-slate-500">Guide unavailable right now — try refresh.</div>}
          </div>
        )}

        <div className="mt-4 flex flex-wrap gap-2">
          <button type="button" onClick={() => void toggleGuide()} className="icon-button h-9 rounded-full px-3 text-xs font-black">
            {open ? <ChevronUp className="mr-1 size-4" /> : <ChevronDown className="mr-1 size-4" />}
            ดู 60s Review Guide
          </button>
          <button type="button" onClick={() => void reviewPullRequest(pr.id, 'approve')} className="cute-button flex h-9 items-center rounded-full px-3 text-xs font-black">
            <CheckCircle2 className="mr-1 size-4" /> Approve
          </button>
          <button type="button" onClick={() => void reviewPullRequest(pr.id, 'request_changes')} className="flex h-9 items-center rounded-full border border-rose-200 bg-rose-50 px-3 text-xs font-black text-rose-600 transition hover:bg-rose-100">
            <XCircle className="mr-1 size-4" /> Request Changes
          </button>
        </div>
      </div>
    </article>
  );
}

function AttentionCard({ item, agent }: { item: AttentionItem; agent?: Agent }) {
  const { resolveAttention, selectThread } = useWorkspace();
  const [guideOpen, setGuideOpen] = useState(false);
  const meta = kindMeta[item.kind];
  const Icon = meta.icon;
  const color = meta.color;

  const resolve = (choice: string, secret?: string) => void resolveAttention(item, choice, secret);

  return (
    <article className="soft-card overflow-hidden rounded-[1.7rem]" style={{ borderColor: hexToRgba(color, 0.36) }}>
      <div className="p-4">
        <div className="flex flex-wrap items-start gap-3">
          {agent ? (
            <div className="relative size-14 shrink-0">
              <DropletView config={agent.droplet_config} status={agent.status} className="absolute inset-0" label={`${agent.name} needs attention`} />
            </div>
          ) : (
            <div className="grid size-12 shrink-0 place-items-center rounded-2xl" style={{ background: hexToRgba(color, 0.2) }}>
              <Icon className="size-6" style={{ color }} />
            </div>
          )}
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="rounded-full px-2 py-0.5 text-[10px] font-black uppercase" style={{ background: hexToRgba(color, 0.16), color }}>
                {meta.label}
              </span>
              <span className="text-[11px] font-bold text-slate-400">{timeAgo(item.created_at)}</span>
            </div>
            <h3 className="mt-1 text-base font-black text-slate-900">{item.title}</h3>
            <p className="mt-1 text-sm leading-relaxed font-semibold text-slate-600">{item.summary}</p>
          </div>
        </div>

        {item.kind === 'DIFF_APPROVAL' && (
          <div className="mt-4 rounded-3xl border border-emerald-100 bg-emerald-50/65 p-3">
            <button type="button" onClick={() => setGuideOpen((open) => !open)} className="flex w-full items-center justify-between text-left text-sm font-black text-emerald-800">
              ดู 60s Review Guide
              <span>{guideOpen ? '−' : '+'}</span>
            </button>
            {guideOpen && (
              <div className="mt-3 grid gap-2 text-xs font-bold text-slate-600 md:grid-cols-2">
                <div className="rounded-2xl bg-white/70 p-2"><b>0–15s:</b> scan diffstat + files touched</div>
                <div className="rounded-2xl bg-white/70 p-2"><b>15–30s:</b> verify tests/screen evidence</div>
                <div className="rounded-2xl bg-white/70 p-2"><b>30–45s:</b> inspect the one risky hunk</div>
                <div className="rounded-2xl bg-white/70 p-2"><b>45–60s:</b> approve or request changes</div>
              </div>
            )}
          </div>
        )}

        {item.kind === 'SECRET_REQUEST' && (
          <SecretInput onSubmit={(secret) => resolve('Provide once', secret)} />
        )}

        <div className="mt-4 flex flex-wrap gap-2">
          {item.options.map((option) => (
            <button
              key={option}
              type="button"
              onClick={() => {
                if (item.thread_id && option === 'ดู 60s Review Guide') {
                  setGuideOpen(true);
                  selectThread(item.thread_id);
                  return;
                }
                if (!(item.kind === 'SECRET_REQUEST' && option === 'Provide once')) resolve(option);
              }}
              className={cx(
                'rounded-full px-3 py-2 text-xs font-black transition',
                option.includes('Approve') || option === item.options[0]
                  ? 'cute-button'
                  : 'border border-white/60 bg-white/55 text-slate-600 hover:bg-white/85',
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
        {item.kind === 'SECRET_REQUEST' && (
          <div className="mt-3 flex items-center gap-1.5 text-[10px] font-black text-amber-700">
            <Lock className="size-3" /> Raw secret is never persisted to SQLite, transcripts, logs, memory notes, diffs, or error strings.
          </div>
        )}
      </div>
    </article>
  );
}

export function NeedsYouInbox() {
  const { state } = useWorkspace();
  const openItems = state.attention.filter((item) => !item.resolved_at);
  const openPrs = state.forgePrs.filter((pr) => !['merged', 'closed', 'approved'].includes(pr.status.toLowerCase()));

  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-4xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <div className="flex items-center gap-2 text-2xl font-black text-slate-900"><Bell className="size-6 text-rose-400" /> Needs You</div>
              <p className="mt-1 text-sm font-semibold text-slate-500">One calm tray for PR approvals, architecture decisions, secret broker requests, and blockers — designed for a 60-second mobile review.</p>
            </div>
            <div className="flex gap-2">
              <div className="rounded-3xl bg-rose-50 px-4 py-2 text-center">
                <div className="text-2xl font-black text-rose-500">{openItems.length}</div>
                <div className="text-[10px] font-black text-rose-400 uppercase">attention</div>
              </div>
              <div className="rounded-3xl bg-emerald-50 px-4 py-2 text-center">
                <div className="text-2xl font-black text-emerald-500">{openPrs.length}</div>
                <div className="text-[10px] font-black text-emerald-400 uppercase">open prs</div>
              </div>
            </div>
          </div>
        </header>

        {openPrs.length > 0 && (
          <section className="space-y-3">
            <div>
              <div className="text-xs font-black tracking-wide text-emerald-700 uppercase">Tracked pull requests</div>
              <div className="text-[11px] font-bold text-slate-500">Expandable evidence walkthroughs with one-tap review decisions.</div>
            </div>
            {openPrs.map((pr) => <PullRequestCard key={pr.id} pr={pr} />)}
          </section>
        )}

        {openItems.length > 0 && (
          <section className="space-y-3">
            <div>
              <div className="text-xs font-black tracking-wide text-rose-700 uppercase">Attention cards</div>
              <div className="text-[11px] font-bold text-slate-500">Decisions only when evidence is ready — quiet routines stay quiet.</div>
            </div>
            {openItems.map((item) => (
              <AttentionCard key={item.id} item={item} agent={state.agents.find((agent) => agent.id === item.agent_id)} />
            ))}
          </section>
        )}

        {openItems.length === 0 && openPrs.length === 0 && (
          <div className="soft-card rounded-[2rem] p-8 text-center">
            <CheckCircle2 className="mx-auto size-12 text-emerald-400" />
            <h2 className="mt-3 text-xl font-black text-slate-800">Inbox zero — beautifully quiet</h2>
            <p className="mt-1 text-sm font-semibold text-slate-500">Quiet routines stay quiet unless there is real evidence and a decision for you.</p>
          </div>
        )}
        <div className="grid gap-3 md:grid-cols-3">
          {[
            { icon: ListChecks, title: 'Evidence first', text: 'Approvals carry tests, videos, diffstats, and rollback refs.' },
            { icon: Lock, title: 'Secrets brokered', text: 'Password fields are masked and never enter transcript state.' },
            { icon: CircleAlert, title: 'Bounded loops', text: 'Blockers surface after deterministic retry ceilings, not infinite burn.' },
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

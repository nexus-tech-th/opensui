import { useRef, useState } from 'react';
import { Bell, CheckCircle2, CircleAlert, FileDiff, KeyRound, ListChecks, Lock, MessageCircleQuestion, Wrench } from 'lucide-react';
import { cx, hexToRgba, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Agent, AttentionItem } from '../../types/protocol';
import { DropletView } from '../../components/sui-droplet-3d';

const kindMeta = {
  DIFF_APPROVAL: { icon: FileDiff, label: 'PR / Diff Approval', color: '#34d399' },
  ARCHITECTURE_QUESTION: { icon: MessageCircleQuestion, label: 'Architecture Question', color: '#8b5cf6' },
  SECRET_REQUEST: { icon: KeyRound, label: 'Secret Request', color: '#f59e0b' },
  BUILD_BLOCKER: { icon: Wrench, label: 'Build Blocker', color: '#fb7185' },
} as const;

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

  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto p-3 md:p-5">
      <div className="mx-auto max-w-4xl space-y-4">
        <header className="glass-panel rounded-[1.8rem] p-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <div className="flex items-center gap-2 text-2xl font-black text-slate-900"><Bell className="size-6 text-rose-400" /> Needs You</div>
              <p className="mt-1 text-sm font-semibold text-slate-500">One calm tray for approvals, architecture decisions, secret broker requests, and blockers — designed for a 60-second mobile review.</p>
            </div>
            <div className="rounded-3xl bg-rose-50 px-4 py-2 text-center">
              <div className="text-2xl font-black text-rose-500">{openItems.length}</div>
              <div className="text-[10px] font-black text-rose-400 uppercase">open cards</div>
            </div>
          </div>
        </header>
        {openItems.map((item) => (
          <AttentionCard key={item.id} item={item} agent={state.agents.find((agent) => agent.id === item.agent_id)} />
        ))}
        {openItems.length === 0 && (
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

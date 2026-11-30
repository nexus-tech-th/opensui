import { useState } from 'react';
import { Hand, ShieldCheck } from 'lucide-react';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { HumanTakeoverDto } from '../../types/protocol';
import { humanizeWireStatus, takeoverIsActive } from './mission-dag-utils';

function TakeoverRow({ takeover }: { takeover: HumanTakeoverDto }) {
  const { state, releaseTakeover, loadTakeovers } = useWorkspace();
  const [note, setNote] = useState('');
  const [busy, setBusy] = useState(false);
  const thread = state.threads.find((candidate) => candidate.id === takeover.thread_id);
  const agent = thread ? state.agents.find((candidate) => candidate.id === thread.agent_id) : undefined;

  const release = async () => {
    setBusy(true);
    try {
      const ok = await releaseTakeover(takeover.id, note.trim() || undefined);
      if (ok) {
        setNote('');
        void loadTakeovers();
      }
    } finally {
      setBusy(false);
    }
  };

  return (
    <li className="inset bg-surface/70 p-3" data-takeover-id={takeover.id}>
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <span className="chip" data-tone="iris">{humanizeWireStatus(takeover.status)}</span>
            <span className="chip">{agent?.name ?? 'Unknown droplet'}</span>
            <time className="text-[11.5px] text-ink-3" dateTime={takeover.started_at}>Started {timeAgo(takeover.started_at)}</time>
          </div>
          <div className="mt-1.5 text-[13px] font-semibold text-ink">
            {thread?.title ?? takeover.thread_id} is paused for human control
          </div>
          <div className="mt-0.5 text-xs text-ink-3">
            {agent?.name ? `${agent.name} holds the droplet side of this thread` : 'The linked droplet is not in the current snapshot'}
            {takeover.mission_item_id ? ` · mission item ${takeover.mission_item_id}` : ''}
          </div>
          {takeover.user_note && <p className="mt-1.5 text-xs leading-relaxed text-ink-2">“{takeover.user_note}”</p>}
        </div>
        <form className="flex min-w-52 flex-1 flex-col gap-2 sm:max-w-72" onSubmit={(event) => { event.preventDefault(); void release(); }}>
          <label className="sr-only" htmlFor={`release-note-${takeover.id}`}>Release note (optional)</label>
          <input
            id={`release-note-${takeover.id}`}
            value={note}
            onChange={(event) => setNote(event.target.value)}
            placeholder="Release note (optional)"
            className="field h-9 text-xs"
          />
          <button type="submit" disabled={busy} className="cute-button h-9 px-3">
            <ShieldCheck className="size-4" />
            {busy ? 'Releasing…' : 'Release and resume'}
          </button>
        </form>
      </div>
    </li>
  );
}

/** Calm but impossible-to-miss control-plane banner for threads currently owned by a human. */
export function HumanTakeoverBanner() {
  const { state } = useWorkspace();
  const active = state.takeovers.filter(takeoverIsActive);
  if (state.connectionMode !== 'live' || active.length === 0) return null;

  return (
    <section className={cx('card overflow-hidden border-iris/30 bg-iris-soft/60')} aria-label="Human takeover status">
      <div className="flex flex-wrap items-center justify-between gap-2 px-4 pt-3.5 pb-3">
        <div>
          <h2 className="section-title flex items-center gap-2"><Hand className="size-4 text-iris" /> Human takeover active</h2>
          <p className="hint mt-0.5">Agents stay paused while you hold control. Release explicitly when reconciliation should resume.</p>
        </div>
        <span className="chip" data-tone="iris">{active.length} active</span>
      </div>
      <ol className="grid gap-2 border-t border-iris/20 px-4 py-3">
        {active.map((takeover) => <TakeoverRow key={takeover.id} takeover={takeover} />)}
      </ol>
    </section>
  );
}

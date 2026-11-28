import { useCallback, useEffect, useRef, useState } from 'react';
import { Bot, ChevronDown, ChevronUp, Clock3, GitBranch, SendHorizonal, XCircle } from 'lucide-react';
import { api } from '../../lib/api';
import { cx, formatDurationSince, hexToRgba, mixHex, timeAgo } from '../../lib/utils';
import { providerColor } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type { Agent, DelegatedTask, ThreadMessage } from '../../types/protocol';

const RUNNING_STATES: DelegatedTask['work_state'][] = ['working', 'waiting_for_children', 'compacting', 'rate_limit_waiting'];

function SteerBar({ task, onDone }: { task: DelegatedTask; onDone: () => void }) {
  const { state, steerDelegation } = useWorkspace();
  const [note, setNote] = useState('');
  const busy = Boolean(state.busy[`delegation:${task.id}`]);
  return (
    <form
      className="flex items-center gap-2 border-t border-sky-100/70 bg-sky-50/60 p-2"
      onSubmit={(event) => {
        event.preventDefault();
        void steerDelegation(task, note).then((sent) => {
          if (sent) onDone();
        });
      }}
    >
      <input
        autoFocus
        value={note}
        onChange={(event) => setNote(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === 'Escape') onDone();
        }}
        aria-label={`Steer note for ${task.title}`}
        placeholder="Steer this worker — e.g. focus on verification evidence first"
        className="min-w-0 flex-1 rounded-full border border-sky-200 bg-white/85 px-3 py-2 text-xs font-semibold text-slate-700"
      />
      <button type="submit" disabled={busy || !note.trim()} className="cute-button flex h-8 items-center gap-1 rounded-full px-3 text-[11px] font-black">
        <SendHorizonal className="size-3.5" /> {busy ? 'Sending…' : 'Send steer'}
      </button>
      <button type="button" onClick={onDone} className="icon-button h-8 rounded-full px-2.5 text-[11px] font-black">
        Close
      </button>
    </form>
  );
}

function CancelBar({ task, onDone }: { task: DelegatedTask; onDone: () => void }) {
  const { state, cancelDelegation } = useWorkspace();
  const [reason, setReason] = useState('');
  const busy = Boolean(state.busy[`delegation:${task.id}`]);
  return (
    <form
      className="flex flex-wrap items-center gap-2 border-t border-rose-100 bg-rose-50/70 p-2"
      onSubmit={(event) => {
        event.preventDefault();
        void cancelDelegation(task, reason).then((cancelled) => {
          if (cancelled) onDone();
        });
      }}
    >
      <span className="text-xs font-black text-rose-800">Cancel this worker?</span>
      <input
        autoFocus
        value={reason}
        onChange={(event) => setReason(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === 'Escape') onDone();
        }}
        aria-label="Cancellation reason"
        placeholder="Reason (optional)"
        className="min-w-32 flex-1 rounded-full border border-rose-200 bg-white/85 px-3 py-2 text-xs font-semibold text-slate-700"
      />
      <button type="submit" disabled={busy} className="h-8 rounded-full bg-rose-500 px-3 text-[11px] font-black text-white hover:bg-rose-600">
        {busy ? 'Cancelling…' : 'Yes, cancel'}
      </button>
      <button type="button" onClick={onDone} className="icon-button h-8 rounded-full px-2.5 text-[11px] font-black">
        Keep running
      </button>
    </form>
  );
}

export function DelegatedTaskCard({ task, parentAgent }: { task: DelegatedTask; parentAgent?: Agent }) {
  const { state } = useWorkspace();
  const [expanded, setExpanded] = useState(false);
  const [bar, setBar] = useState<'steer' | 'cancel' | null>(null);
  const [transcript, setTranscript] = useState<ThreadMessage[]>([]);
  const [transcriptError, setTranscriptError] = useState(false);
  const transcriptRequest = useRef(0);
  const [, setTick] = useState(0);
  const running = RUNNING_STATES.includes(task.work_state);

  useEffect(() => {
    if (!running) {
      setBar(null);
      return;
    }
    const timer = window.setInterval(() => setTick((value) => value + 1), 1000);
    return () => window.clearInterval(timer);
  }, [running]);

  const loadTranscript = useCallback(() => {
    transcriptRequest.current += 1;
    const request = transcriptRequest.current;
    setTranscriptError(false);
    api
      .listMessages(task.child_thread_id)
      .then((messages) => {
        if (request === transcriptRequest.current) setTranscript(Array.isArray(messages) ? messages : []);
      })
      .catch(() => {
        if (request === transcriptRequest.current) setTranscriptError(true);
      });
  }, [task.child_thread_id]);

  useEffect(() => {
    if (expanded && state.connectionMode === 'live') loadTranscript();
  }, [expanded, state.connectionMode, loadTranscript, task.updated_at]);

  // The task itself is authoritative; older daemons only record the provider on the child thread.
  const child = state.threads.find((thread) => thread.id === task.child_thread_id);
  const provider = task.provider || child?.provider || null;
  const model = task.model || child?.model || null;
  const providerName = state.providers.find((item) => item.provider_id === provider)?.display_name ?? provider;
  const color = providerColor(provider);

  return (
    <article className="soft-card overflow-hidden rounded-3xl" style={{ borderColor: hexToRgba(color, 0.35) }}>
      <div className="flex flex-wrap items-center gap-3 p-3">
        <div className="grid size-10 place-items-center rounded-2xl text-white shadow-md" style={{ background: color }}>
          <Bot className="size-5" />
        </div>
        {/* The basis makes the status and controls wrap on phones instead of crushing this column. */}
        <div className="min-w-0 flex-1 basis-52">
          <div className="flex flex-wrap items-center gap-2">
            <span className="min-w-0 text-sm font-black break-words text-slate-800">{task.title}</span>
            <span className="rounded-full px-2 py-0.5 text-[10px] font-black" style={{ background: hexToRgba(color, 0.2), color: mixHex(color, '#16324f', 0.55) }}>
              {providerName ?? 'provider not reported'}
              {model ? ` · ${model}` : ''}
            </span>
            <span className="rounded-full bg-white/60 px-2 py-0.5 text-[10px] font-black text-slate-500">{task.role}</span>
          </div>
          <div className="mt-0.5 flex flex-wrap items-center gap-2 text-[11px] font-bold text-slate-500">
            <span className="inline-flex items-center gap-1">
              <Clock3 className="size-3" />
              {running ? formatDurationSince(task.created_at) : timeAgo(task.delivered_at ?? task.updated_at)}
            </span>
            <span className="inline-flex items-center gap-1">
              <GitBranch className="size-3" />
              {task.isolation}
            </span>
            <span className="min-w-0 break-all">{task.target_paths.length ? task.target_paths.join(', ') : 'no target paths'}</span>
          </div>
        </div>
        <div className={cx('ml-auto rounded-full px-2 py-1 text-[10px] font-black uppercase', running ? 'animate-pulse-soft bg-sky-100 text-sky-700' : task.work_state === 'result_available' ? 'bg-emerald-100 text-emerald-700' : task.work_state === 'failed' ? 'bg-rose-100 text-rose-700' : 'bg-slate-100 text-slate-500')}>
          {task.work_state.replaceAll('_', ' ')}
        </div>
        <div className="flex items-center gap-1">
          <button type="button" className="icon-button size-8" onClick={() => setExpanded((value) => !value)} aria-expanded={expanded} aria-label={`${expanded ? 'Hide' : 'Show'} details for ${task.title}`}>
            {expanded ? <ChevronUp className="size-4" /> : <ChevronDown className="size-4" />}
          </button>
          {running && (
            <>
              <button type="button" className="icon-button h-8 rounded-full px-2.5 text-[11px] font-black" aria-expanded={bar === 'steer'} onClick={() => setBar(bar === 'steer' ? null : 'steer')}>
                Steer
              </button>
              <button type="button" className="icon-button size-8 text-rose-500" aria-expanded={bar === 'cancel'} onClick={() => setBar(bar === 'cancel' ? null : 'cancel')} aria-label={`Cancel ${task.title}`} title="Cancel subagent">
                <XCircle className="size-4" />
              </button>
            </>
          )}
        </div>
      </div>
      {bar === 'steer' && <SteerBar task={task} onDone={() => setBar(null)} />}
      {bar === 'cancel' && <CancelBar task={task} onDone={() => setBar(null)} />}
      {expanded && (
        <div className="border-t border-sky-100/70 bg-white/45 p-3 text-xs font-semibold text-slate-600">
          <div className="mb-2 font-black text-slate-800">Clean child brief</div>
          <div className="break-words whitespace-pre-wrap">{task.task_prompt}</div>
          {task.verify_command && <div className="mt-2 rounded-xl bg-sky-50 px-2 py-1 font-mono text-[11px] break-all text-sky-800">verify: {task.verify_command}</div>}
          {task.summary && <div className="mt-2 rounded-xl bg-emerald-50 px-2 py-1 break-words whitespace-pre-wrap text-emerald-800">{task.summary}</div>}
          {transcriptError && (
            <div role="alert" className="mt-3 flex items-center gap-2 rounded-xl bg-amber-50 px-2 py-1 font-bold text-amber-800">
              The worker transcript could not be loaded.
              <button type="button" className="underline" onClick={loadTranscript}>Retry</button>
            </div>
          )}
          {transcript.length > 0 && (
            <div className="mt-3 space-y-1 rounded-xl bg-white/60 p-2">
              {transcript.slice(-4).map((message) => (
                <div key={message.id} className="line-clamp-2"><b>{message.role}:</b> {message.content}</div>
              ))}
            </div>
          )}
          {parentAgent && <div className="mt-2 text-[10px] text-slate-400">Parent: {parentAgent.name} · retries {task.retry_count}/{task.max_retries}</div>}
        </div>
      )}
    </article>
  );
}

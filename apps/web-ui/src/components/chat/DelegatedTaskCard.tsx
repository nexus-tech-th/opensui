import { useCallback, useEffect, useRef, useState } from 'react';
import { ChevronRight, Clock3, GitBranch, SendHorizonal, X } from 'lucide-react';
import { api } from '../../lib/api';
import { cx, formatDurationSince, timeAgo } from '../../lib/utils';
import { providerColor } from '../../lib/wire';
import { useWorkspace } from '../../state/workspace';
import type { Agent, DelegatedTask, ThreadMessage } from '../../types/protocol';
import { Markdown } from '../ui/Markdown';

function workTone(state: DelegatedTask['work_state'], running: boolean): 'accent' | 'good' | 'bad' | 'warn' | undefined {
  if (state === 'rate_limit_waiting') return 'warn';
  if (running) return 'accent';
  if (state === 'result_available') return 'good';
  if (state === 'failed') return 'bad';
  return undefined;
}

const RUNNING_STATES: DelegatedTask['work_state'][] = ['working', 'waiting_for_children', 'compacting', 'rate_limit_waiting'];

function SteerBar({ task, onDone }: { task: DelegatedTask; onDone: () => void }) {
  const { state, steerDelegation } = useWorkspace();
  const [note, setNote] = useState('');
  const busy = Boolean(state.busy[`delegation:${task.id}`]);
  return (
    <form
      className="flex flex-wrap items-center gap-2 border-t border-line bg-sunken px-3 py-2"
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
        className="field h-8 min-w-40 flex-1"
      />
      <button type="submit" disabled={busy || !note.trim()} className="cute-button">
        <SendHorizonal className="size-3.5" /> {busy ? 'Sending…' : 'Send steer'}
      </button>
      <button type="button" onClick={onDone} className="ghost-button h-8 px-2.5">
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
      className="flex flex-wrap items-center gap-2 border-t border-line bg-bad-soft px-3 py-2"
      onSubmit={(event) => {
        event.preventDefault();
        void cancelDelegation(task, reason).then((cancelled) => {
          if (cancelled) onDone();
        });
      }}
    >
      <span className="text-[13px] font-semibold text-bad">Cancel this worker?</span>
      <input
        autoFocus
        value={reason}
        onChange={(event) => setReason(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === 'Escape') onDone();
        }}
        aria-label="Cancellation reason"
        placeholder="Reason (optional)"
        className="field h-8 min-w-32 flex-1"
      />
      <button type="submit" disabled={busy} className="danger-solid">
        {busy ? 'Cancelling…' : 'Yes, cancel'}
      </button>
      <button type="button" onClick={onDone} className="ghost-button h-8 px-2.5">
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

  const tone = workTone(task.work_state, running);

  return (
    <article>
      <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1.5 px-2.5 py-2.5">
        <button
          type="button"
          className="ghost-button size-7 shrink-0 self-start max-md:size-9"
          onClick={() => setExpanded((value) => !value)}
          aria-expanded={expanded}
          aria-label={`${expanded ? 'Hide' : 'Show'} details for ${task.title}`}
        >
          <ChevronRight className={cx('size-4 transition-transform', expanded && 'rotate-90')} />
        </button>
        {/* The basis makes the status and controls wrap on phones instead of crushing this column. */}
        <div className="min-w-0 flex-1 basis-56">
          <div className="flex items-center gap-2">
            <span className={cx('size-2 shrink-0 rounded-[3px]', running && 'animate-pulse-soft')} style={{ background: color }} aria-hidden />
            <span className="min-w-0 text-[13px] leading-snug font-semibold break-words text-ink md:truncate">{task.title}</span>
          </div>
          <div className="mt-1 flex min-w-0 flex-wrap items-center gap-x-2 gap-y-1 text-[11.5px] text-ink-3">
            <span className="chip font-mono text-[10.5px]!">
              {providerName ?? 'provider not reported'}
              {model ? ` · ${model}` : ''}
            </span>
            <span className="max-md:hidden">{task.role}</span>
            <span className="inline-flex items-center gap-1 font-mono text-[10.5px] tabular-nums">
              <Clock3 className="size-3" />
              {running ? formatDurationSince(task.created_at) : timeAgo(task.delivered_at ?? task.updated_at)}
            </span>
            <span className="inline-flex items-center gap-1 max-md:hidden">
              <GitBranch className="size-3" />
              {task.isolation}
            </span>
            <span className="min-w-0 truncate font-mono text-[10.5px] max-md:hidden" title={task.target_paths.join(', ')}>
              {task.target_paths.length ? task.target_paths.join(', ') : 'no target paths'}
            </span>
          </div>
        </div>
        <div className="ml-auto flex shrink-0 items-center gap-1">
          <span className="chip capitalize" data-tone={tone}>
            {task.work_state.replaceAll('_', ' ')}
          </span>
          {running && (
            <>
              <button type="button" className="ghost-button h-7 px-2 max-md:h-9" aria-expanded={bar === 'steer'} onClick={() => setBar(bar === 'steer' ? null : 'steer')}>
                Steer
              </button>
              <button type="button" className="ghost-button size-7 hover:text-bad! max-md:size-9" aria-expanded={bar === 'cancel'} onClick={() => setBar(bar === 'cancel' ? null : 'cancel')} aria-label={`Cancel ${task.title}`} title="Cancel subagent">
                <X className="size-4" />
              </button>
            </>
          )}
        </div>
      </div>
      {bar === 'steer' && <SteerBar task={task} onDone={() => setBar(null)} />}
      {bar === 'cancel' && <CancelBar task={task} onDone={() => setBar(null)} />}
      {expanded && (
        <div className="border-t border-line bg-sunken px-3 py-3 text-[13px] text-ink-2 md:pl-12">
          <p className="mb-2.5 text-xs break-words text-ink-3 md:hidden">
            {task.role} · {task.isolation} · {task.target_paths.length ? task.target_paths.join(', ') : 'no target paths'}
          </p>
          <div className="eyebrow mb-1">Clean child brief</div>
          <Markdown variant="chat" source={task.task_prompt} />
          {task.verify_command && (
            <div className="terminal mt-2.5">
              <div className="terminal-body break-all">verify: {task.verify_command}</div>
            </div>
          )}
          {task.summary && (
            <div className="mt-2.5 rounded-lg bg-good-soft px-3 py-2 text-ink">
              <Markdown variant="chat" source={task.summary} />
            </div>
          )}
          {transcriptError && (
            <div role="alert" className="mt-3 flex flex-wrap items-center gap-2 rounded-lg bg-warn-soft px-3 py-2 text-warn">
              The worker transcript could not be loaded.
              <button type="button" className="underline underline-offset-2" onClick={loadTranscript}>Retry</button>
            </div>
          )}
          {transcript.length > 0 && (
            <div className="mt-3 space-y-1 border-l-2 border-line pl-3 text-xs">
              {transcript.slice(-4).map((message) => (
                <div key={message.id} className="line-clamp-2"><span className="font-mono text-[10.5px] text-ink-3">{message.role}:</span> {message.content}</div>
              ))}
            </div>
          )}
          {parentAgent && <div className="mt-2.5 text-[11px] text-ink-3">Parent: {parentAgent.name} · retries {task.retry_count}/{task.max_retries}</div>}
        </div>
      )}
    </article>
  );
}

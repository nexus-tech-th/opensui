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

export function sentenceLabel(value: string): string {
  const spaced = value.replaceAll('_', ' ').trim();
  return spaced ? spaced.charAt(0).toUpperCase() + spaced.slice(1) : 'Not reported';
}

function TargetPathList({ paths, limit }: { paths: string[]; limit?: number }) {
  if (!paths.length) return <span className="delegation-missing">No target paths</span>;
  const visible = typeof limit === 'number' ? paths.slice(0, limit) : paths;
  const hidden = paths.length - visible.length;
  return (
    <span className="delegation-path-list" title={paths.join(', ')}>
      {visible.map((path) => (
        <code key={path} className="delegation-path">{path}</code>
      ))}
      {hidden > 0 && <span className="delegation-more-paths">+{hidden} more</span>}
    </span>
  );
}

function InlineFormButtons({ children }: { children: React.ReactNode }) {
  return <div className="delegation-inline-buttons">{children}</div>;
}

function SteerBar({ task, onDone }: { task: DelegatedTask; onDone: () => void }) {
  const { state, steerDelegation } = useWorkspace();
  const [note, setNote] = useState('');
  const busy = Boolean(state.busy[`delegation:${task.id}`]);
  return (
    <form
      className="delegation-inline-form delegation-steer-form"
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
        placeholder="Steer this worker — e.g. verify first"
        className="field delegation-inline-input"
      />
      <InlineFormButtons>
        <button type="submit" disabled={busy || !note.trim()} className="cute-button h-9 px-3 max-md:h-11">
          <SendHorizonal className="size-3.5" aria-hidden /> {busy ? 'Sending…' : 'Send steer'}
        </button>
        <button type="button" onClick={onDone} className="ghost-button h-9 px-3 max-md:h-11">
          Close
        </button>
      </InlineFormButtons>
    </form>
  );
}

function CancelBar({ task, onDone }: { task: DelegatedTask; onDone: () => void }) {
  const { state, cancelDelegation } = useWorkspace();
  const [reason, setReason] = useState('');
  const busy = Boolean(state.busy[`delegation:${task.id}`]);
  return (
    <form
      className="delegation-inline-form delegation-cancel-form"
      onSubmit={(event) => {
        event.preventDefault();
        void cancelDelegation(task, reason).then((cancelled) => {
          if (cancelled) onDone();
        });
      }}
    >
      <span className="delegation-cancel-copy">Cancel this worker?</span>
      <input
        autoFocus
        value={reason}
        onChange={(event) => setReason(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === 'Escape') onDone();
        }}
        aria-label="Cancellation reason"
        placeholder="Reason (optional)"
        className="field delegation-inline-input"
      />
      <InlineFormButtons>
        <button type="submit" disabled={busy} className="danger-solid h-9 px-3 max-md:h-11">
          {busy ? 'Cancelling…' : 'Yes, cancel'}
        </button>
        <button type="button" onClick={onDone} className="ghost-button h-9 px-3 max-md:h-11">
          Keep running
        </button>
      </InlineFormButtons>
    </form>
  );
}

export function DelegatedTaskCard({ task, parentAgent }: { task: DelegatedTask; parentAgent?: Agent }) {
  const { state } = useWorkspace();
  const [expanded, setExpanded] = useState(false);
  const [bar, setBar] = useState<'steer' | 'cancel' | null>(null);
  const [transcript, setTranscript] = useState<ThreadMessage[]>([]);
  const [transcriptState, setTranscriptState] = useState<'idle' | 'loading' | 'loaded' | 'error'>('idle');
  const transcriptRequest = useRef(0);
  const steerButtonRef = useRef<HTMLButtonElement>(null);
  const cancelButtonRef = useRef<HTMLButtonElement>(null);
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
    setTranscriptState('loading');
    api
      .listMessages(task.child_thread_id)
      .then((messages) => {
        if (request !== transcriptRequest.current) return;
        setTranscript(Array.isArray(messages) ? messages : []);
        setTranscriptState('loaded');
      })
      .catch(() => {
        if (request === transcriptRequest.current) setTranscriptState('error');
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

  const closeBar = (kind: 'steer' | 'cancel') => {
    setBar(null);
    const button = kind === 'steer' ? steerButtonRef.current : cancelButtonRef.current;
    window.setTimeout(() => button?.focus(), 0);
  };

  return (
    <article className="delegation-card">
      <div className="delegation-row">
        <button
          type="button"
          className="ghost-button delegation-disclosure size-7 shrink-0 self-start max-md:size-11 pointer-coarse:size-11"
          onClick={() => setExpanded((value) => !value)}
          aria-expanded={expanded}
          aria-label={`${expanded ? 'Hide' : 'Show'} details for ${task.title}`}
        >
          <ChevronRight className={cx('size-4 transition-transform', expanded && 'rotate-90')} aria-hidden />
        </button>
        <div className="delegation-main">
          <div className="delegation-title-row">
            <span className={cx('size-2 shrink-0 rounded-[3px]', running && 'animate-pulse-soft')} style={{ background: color }} aria-hidden />
            <span className="delegation-title">{task.title}</span>
          </div>
          <div className="delegation-meta">
            <span className="delegation-provider">
              <span className="delegation-provider-dot" style={{ background: color }} aria-hidden />
              <span>{providerName ?? 'Provider not reported'}</span>
            </span>
            {model ? <code className="delegation-model" title={`Model ${model}`}>{model}</code> : <span className="delegation-missing">Model not reported</span>}
            <span className="max-md:hidden">{sentenceLabel(task.role)}</span>
            <span className="inline-flex items-center gap-1 tabular-nums">
              <Clock3 className="size-3" aria-hidden />
              {running ? formatDurationSince(task.created_at) : timeAgo(task.delivered_at ?? task.updated_at)}
            </span>
            <span className="inline-flex items-center gap-1 max-md:hidden">
              <GitBranch className="size-3" aria-hidden />
              {sentenceLabel(task.isolation)}
            </span>
            <span className="min-w-0 max-md:hidden">
              <TargetPathList paths={task.target_paths} limit={2} />
            </span>
          </div>
        </div>
        <div className="delegation-actions">
          <span className="chip" data-tone={tone}>
            {sentenceLabel(task.work_state)}
          </span>
          {running && (
            <div className="delegation-action-buttons">
              <button ref={steerButtonRef} type="button" className="ghost-button h-7 px-2 max-md:h-11 pointer-coarse:h-11" aria-expanded={bar === 'steer'} onClick={() => setBar(bar === 'steer' ? null : 'steer')}>
                Steer
              </button>
              <button ref={cancelButtonRef} type="button" className="ghost-button size-7 hover:text-bad! max-md:size-11 pointer-coarse:size-11" aria-expanded={bar === 'cancel'} onClick={() => setBar(bar === 'cancel' ? null : 'cancel')} aria-label={`Cancel ${task.title}`} title="Cancel subagent">
                <X className="size-4" aria-hidden />
              </button>
            </div>
          )}
        </div>
      </div>
      {bar === 'steer' && <SteerBar task={task} onDone={() => closeBar('steer')} />}
      {bar === 'cancel' && <CancelBar task={task} onDone={() => closeBar('cancel')} />}
      {expanded && (
        <div className="delegation-details">
          <dl className="delegation-facts">
            <div>
              <dt>Role</dt>
              <dd>{sentenceLabel(task.role)}</dd>
            </div>
            <div>
              <dt>Isolation</dt>
              <dd>{sentenceLabel(task.isolation)}</dd>
            </div>
            <div>
              <dt>Retries</dt>
              <dd>{task.retry_count}/{task.max_retries}</dd>
            </div>
            {parentAgent && (
              <div>
                <dt>Parent</dt>
                <dd>{parentAgent.name}</dd>
              </div>
            )}
            <div className="delegation-paths-fact">
              <dt>Target paths</dt>
              <dd><TargetPathList paths={task.target_paths} /></dd>
            </div>
          </dl>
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
          {transcriptState === 'loading' && <div role="status" className="hint mt-3">Loading worker transcript…</div>}
          {transcriptState === 'error' && (
            <div role="alert" className="mt-3 flex flex-wrap items-center gap-2 rounded-lg bg-warn-soft px-3 py-2 text-warn">
              The worker transcript could not be loaded.
              <button type="button" className="outline-button h-8 px-3" onClick={loadTranscript}>Retry</button>
            </div>
          )}
          {transcriptState === 'loaded' && transcript.length === 0 && <div className="hint mt-3">No transcript messages yet.</div>}
          {transcript.length > 0 && (
            <div className="mt-3 space-y-1 border-l-2 border-line pl-3 text-xs">
              {transcript.slice(-4).map((message) => (
                <div key={message.id} className="line-clamp-2 break-words" title={message.content}>
                  <span className="delegation-transcript-role">{sentenceLabel(message.role)}:</span> {message.content}
                </div>
              ))}
            </div>
          )}
        </div>
      )}
    </article>
  );
}

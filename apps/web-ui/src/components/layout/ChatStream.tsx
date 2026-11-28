import { useEffect, useMemo, useRef, useState } from 'react';
import { Bot, CheckCircle2, ChevronDown, ChevronUp, CircleAlert, Clock3, ExternalLink, FileDiff, GitBranch, ListChecks, Play, ShieldCheck, Sparkles, XCircle } from 'lucide-react';
import { api } from '../../lib/api';
import { cx, formatDurationSince, hexToRgba, mixHex, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { Agent, AttentionItem, DelegatedTask, ThreadMessage } from '../../types/protocol';

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function MentionRichText({ content, agents }: { content: string; agents: Agent[] }) {
  const parts = content.split(/(@[A-Za-z][\w-]*)/g);
  return (
    <>
      {parts.map((part, index) => {
        if (!part.startsWith('@')) return <span key={index}>{part}</span>;
        const agent = agents.find((item) => item.name.toLowerCase() === part.slice(1).toLowerCase());
        if (!agent) return <span key={index}>{part}</span>;
        return (
          <span
            key={index}
            className="mx-0.5 inline-flex items-center rounded-full px-1.5 py-0.5 text-[0.9em] font-black"
            style={{ background: hexToRgba(agent.droplet_config.primary_color, 0.24), color: mixHex(agent.droplet_config.primary_color, '#123047', 0.55) }}
          >
            {part}
          </span>
        );
      })}
    </>
  );
}

function ReviewGuideCard({ metadata }: { metadata: Record<string, unknown> }) {
  const { state, resolveAttention } = useWorkspace();
  const [expanded, setExpanded] = useState(false);
  const attention = state.attention.find((item) => item.kind === 'DIFF_APPROVAL' && !item.resolved_at);
  const additions = typeof metadata.additions === 'number' ? metadata.additions : 0;
  const deletions = typeof metadata.deletions === 'number' ? metadata.deletions : 0;
  const files = typeof metadata.files === 'number' ? metadata.files : 0;

  return (
    <div className="mt-3 overflow-hidden rounded-3xl border border-emerald-200/80 bg-gradient-to-br from-emerald-50/95 to-cyan-50/90 shadow-lg shadow-emerald-100/60">
      <div className="p-4">
        <div className="flex items-start gap-3">
          <div className="grid size-11 shrink-0 place-items-center rounded-2xl bg-emerald-400/90 text-white shadow-md shadow-emerald-200">
            <FileDiff className="size-5" />
          </div>
          <div className="min-w-0 flex-1">
            <div className="text-sm font-black text-slate-900">{String(metadata.title ?? 'Needs Review')}</div>
            <div className="mt-1 text-xs font-bold text-slate-600">
              +{additions}/−{deletions} across {files} files · {String(metadata.verdict ?? 'Verification evidence attached')}
            </div>
          </div>
        </div>
        {expanded && (
          <div className="mt-4 grid gap-2 rounded-2xl bg-white/65 p-3 text-xs font-semibold text-slate-600">
            <div className="font-black text-slate-800">60-second mobile review guide</div>
            <div>1. Confirm auth states mirror the iOS source: loading, error, biometric fallback.</div>
            <div>2. Inspect the 4-file diff hotspot: state reducer and network error mapping.</div>
            <div>3. Evidence: 42/42 unit tests, lint, screen recording, hidden checkpoint ref.</div>
            <div>4. Risk: low; rollback is one tap because the dirty worktree was checkpointed.</div>
          </div>
        )}
        <div className="mt-3 flex flex-wrap gap-2">
          <button type="button" onClick={() => setExpanded((value) => !value)} className="icon-button h-9 rounded-full px-3 text-xs font-black">
            {expanded ? <ChevronUp className="mr-1 size-4" /> : <Play className="mr-1 size-4" />}
            ดู 60s Review Guide
          </button>
          <button
            type="button"
            onClick={() => attention && void resolveAttention(attention, 'Approve & Open PR')}
            className="cute-button flex h-9 items-center rounded-full px-3 text-xs font-black"
          >
            <CheckCircle2 className="mr-1 size-4" />
            Approve & Open PR
          </button>
        </div>
      </div>
    </div>
  );
}

function DelegatedTaskCard({ task, parentAgent }: { task: DelegatedTask; parentAgent?: Agent }) {
  const { controlDelegation, state } = useWorkspace();
  const [expanded, setExpanded] = useState(false);
  const [transcript, setTranscript] = useState<ThreadMessage[]>([]);
  const [, setTick] = useState(0);
  const running = ['working', 'waiting_for_children', 'compacting', 'rate_limit_waiting'].includes(task.work_state);

  useEffect(() => {
    if (!running) return;
    const timer = window.setInterval(() => setTick((value) => value + 1), 1000);
    return () => window.clearInterval(timer);
  }, [running]);

  useEffect(() => {
    if (!expanded || state.connectionMode !== 'live') return;
    void api.listMessages(task.child_thread_id).then(setTranscript).catch(() => setTranscript([]));
  }, [expanded, state.connectionMode, task.child_thread_id]);

  const provider = task.title.toLowerCase().includes('codex') ? 'Codex' : task.title.toLowerCase().includes('gemini') ? 'Gemini' : task.title.toLowerCase().includes('claude') ? 'Claude' : 'Cross-provider';
  const color = provider === 'Codex' ? '#63e6be' : provider === 'Gemini' ? '#b69cff' : '#ff9f68';

  return (
    <div className="soft-card overflow-hidden rounded-3xl" style={{ borderColor: hexToRgba(color, 0.35) }}>
      <div className="flex flex-wrap items-center gap-3 p-3">
        <div className="grid size-10 place-items-center rounded-2xl text-white shadow-md" style={{ background: color }}>
          <Bot className="size-5" />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="truncate text-sm font-black text-slate-800">{task.title}</span>
            <span className="rounded-full px-2 py-0.5 text-[10px] font-black" style={{ background: hexToRgba(color, 0.2), color: mixHex(color, '#16324f', 0.55) }}>
              {provider} · {task.role}
            </span>
          </div>
          <div className="mt-0.5 flex flex-wrap items-center gap-2 text-[11px] font-bold text-slate-500">
            <span className="inline-flex items-center gap-1"><Clock3 className="size-3" />{running ? formatDurationSince(task.created_at) : timeAgo(task.delivered_at ?? task.updated_at)}</span>
            <span className="inline-flex items-center gap-1"><GitBranch className="size-3" />{task.isolation}</span>
            <span>{task.target_paths.length ? task.target_paths.join(', ') : 'repo-wide research'}</span>
          </div>
        </div>
        <div className={cx('rounded-full px-2 py-1 text-[10px] font-black uppercase', running ? 'bg-sky-100 text-sky-700 animate-pulse-soft' : task.work_state === 'result_available' ? 'bg-emerald-100 text-emerald-700' : 'bg-slate-100 text-slate-500')}>
          {task.work_state.replaceAll('_', ' ')}
        </div>
        <div className="flex items-center gap-1">
          <button type="button" className="icon-button size-8" onClick={() => setExpanded((value) => !value)} title="Expand transcript and output">
            {expanded ? <ChevronUp className="size-4" /> : <ChevronDown className="size-4" />}
          </button>
          {running && (
            <>
              <button
                type="button"
                className="icon-button h-8 rounded-full px-2 text-[11px] font-black"
                onClick={() => {
                  const note = window.prompt('Steer this subagent:', 'Focus on verification evidence first.');
                  if (note) controlDelegation(task, 'steer', note);
                }}
              >
                Steer
              </button>
              <button type="button" className="icon-button size-8 text-rose-500" onClick={() => controlDelegation(task, 'cancel')} title="Cancel subagent">
                <XCircle className="size-4" />
              </button>
            </>
          )}
        </div>
      </div>
      {expanded && (
        <div className="border-t border-sky-100/70 bg-white/45 p-3 text-xs font-semibold text-slate-600">
          <div className="mb-2 font-black text-slate-800">Clean child brief</div>
          <div className="whitespace-pre-wrap">{task.task_prompt}</div>
          {task.verify_command && <div className="mt-2 rounded-xl bg-sky-50 px-2 py-1 font-mono text-[11px] text-sky-800">verify: {task.verify_command}</div>}
          {task.summary && <div className="mt-2 rounded-xl bg-emerald-50 px-2 py-1 text-emerald-800">{task.summary}</div>}
          {transcript.length > 0 && (
            <div className="mt-3 space-y-1 rounded-xl bg-white/60 p-2">
              {transcript.slice(-4).map((message) => (
                <div key={message.id} className="line-clamp-2"><b>{message.role}:</b> {message.content}</div>
              ))}
            </div>
          )}
          {parentAgent && <div className="mt-2 text-[10px] text-slate-400">Parent: {parentAgent.name} · retries {task.retry_count}/{task.max_retries} · permission ceiling inherited</div>}
        </div>
      )}
    </div>
  );
}

function MessageBubble({ message, agent, agents }: { message: ThreadMessage; agent?: Agent; agents: Agent[] }) {
  const metadata = isRecord(message.metadata) ? message.metadata : {};
  const isUser = message.role === 'user';
  const isSystem = message.role === 'system' || message.role === 'tool_summary';
  const color = agent?.droplet_config.primary_color ?? '#5cc8ff';

  if (isSystem) {
    return (
      <div className="mx-auto max-w-2xl rounded-2xl border border-sky-100/70 bg-white/40 px-3 py-2 text-center text-xs font-bold text-slate-500 backdrop-blur">
        <MentionRichText content={message.content} agents={agents} />
        <div className="mt-0.5 text-[9px] font-black tracking-wide text-slate-400 uppercase">{message.created_by} · never impersonates the user</div>
      </div>
    );
  }

  return (
    <div className={cx('flex w-full', isUser ? 'justify-end' : 'justify-start')}>
      <div
        className={cx('max-w-[86%] rounded-[1.45rem] border px-4 py-3 shadow-md md:max-w-[74%]', isUser ? 'rounded-br-md border-sky-300/60 text-white' : 'rounded-bl-md text-slate-700')}
        style={
          isUser
            ? { background: 'linear-gradient(135deg,#38bdf8,#4f8dff)' }
            : {
                background: `linear-gradient(145deg, ${hexToRgba(color, 0.24)}, rgba(255,255,255,0.76))`,
                borderColor: hexToRgba(color, 0.34),
                boxShadow: `0 10px 30px ${hexToRgba(color, 0.13)}`,
              }
        }
      >
        <div className={cx('mb-1 flex items-center gap-2 text-[10px] font-black tracking-wide uppercase', isUser ? 'text-sky-50/80' : 'text-slate-400')}>
          <span>{isUser ? 'You' : agent?.name ?? 'Agent'}</span>
          <span>·</span>
          <span>{timeAgo(message.created_at)}</span>
        </div>
        <div className="text-sm leading-relaxed font-semibold whitespace-pre-wrap">
          <MentionRichText content={message.content} agents={agents} />
        </div>
        {metadata.ui_card === 'review_guide' && <ReviewGuideCard metadata={metadata} />}
      </div>
    </div>
  );
}

function FirstRunFitCard({ agent }: { agent: Agent }) {
  return (
    <div className="soft-card mx-auto max-w-xl rounded-3xl p-5 text-center">
      <div className="mx-auto mb-3 grid size-12 place-items-center rounded-3xl bg-sky-100 text-sky-600"><SparklesIcon /></div>
      <div className="text-lg font-black text-slate-800">{agent.name} is ready to help</div>
      <p className="mt-1 text-sm font-semibold text-slate-500">Repo linked, provider quota visible, sandbox-first trust enabled. Choose a safe first mission:</p>
      <div className="mt-4 grid gap-2 text-left text-xs font-bold text-slate-600">
        {['Map the repo and verify build recipes', 'Drain one confidence-green issue', 'Prepare a cross-platform parity matrix'].map((item) => (
          <div key={item} className="flex items-center gap-2 rounded-2xl bg-white/60 p-2"><ListChecks className="size-4 text-emerald-500" />{item}</div>
        ))}
      </div>
    </div>
  );
}

function SparklesIcon() {
  return <Sparkles className="size-6" />;
}

export function ChatStream() {
  const { state, delegateReviewer } = useWorkspace();
  const bottomRef = useRef<HTMLDivElement>(null);
  const agent = state.agents.find((item) => item.id === state.selectedAgentId);
  const thread = state.threads.find((item) => item.id === state.selectedThreadId);
  const messages = useMemo(() => (thread ? state.messagesByThread[thread.id] ?? [] : []), [state.messagesByThread, thread]);
  const delegations = thread ? state.delegationsByThread[thread.id] ?? [] : [];

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: 'smooth', block: 'end' });
  }, [messages.length, delegations.length, thread?.id]);

  return (
    <div className="chat-scroll min-h-0 flex-1 overflow-y-auto px-3 py-4 md:px-5">
      <div className="mx-auto flex max-w-4xl flex-col gap-4">
        {messages.length === 0 && agent && <FirstRunFitCard agent={agent} />}
        {messages.map((message) => <MessageBubble key={message.id} message={message} agent={agent} agents={state.agents} />)}
        {delegations.length > 0 && (
          <section className="mt-2 space-y-3">
            <div className="flex items-center justify-between gap-3">
              <div>
                <div className="text-xs font-black tracking-wide text-sky-800/70 uppercase">Interactive delegated subagents</div>
                <div className="text-[11px] font-bold text-slate-500">Parallel full-session workers in isolated worktrees</div>
              </div>
              <button type="button" onClick={() => void delegateReviewer()} className="icon-button h-8 rounded-full px-2.5 text-[11px] font-black">
                <ExternalLink className="mr-1 size-3.5" />
                Fresh review
              </button>
            </div>
            {delegations.map((task) => <DelegatedTaskCard key={task.id} task={task} parentAgent={agent} />)}
          </section>
        )}
        {state.connectionMode === 'demo' && (
          <div className="mx-auto flex items-center gap-2 rounded-full bg-white/35 px-3 py-1.5 text-[10px] font-black text-sky-700/70">
            <CircleAlert className="size-3.5" />
            Demo mode: every droplet, state, card, and approval is interactive locally
          </div>
        )}
        <div ref={bottomRef} />
      </div>
    </div>
  );
}

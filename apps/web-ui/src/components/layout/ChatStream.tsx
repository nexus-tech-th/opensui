import { useMemo, useRef } from 'react';
import { ArrowDown, CircleAlert, ExternalLink, ListChecks, MessageCircle, Plus, RefreshCw, X } from 'lucide-react';
import { useStickToBottom } from '../../hooks/useStickToBottom';
import { cx, hexToRgba, mixHex, timeAgo } from '../../lib/utils';
import { accessPolicyLabel } from '../../lib/wire';
import { useWorkspace, type PendingSend } from '../../state/workspace';
import type { Agent, ThreadMessage } from '../../types/protocol';
import { DelegatedTaskCard } from '../chat/DelegatedTaskCard';
import { ReviewGuideCard } from '../chat/ReviewGuideCard';
import { useDropletOccluder } from '../sui-droplet-3d';
import { EmptyState } from '../ui/EmptyState';
import { InlineError, PanelError } from '../ui/PanelError';
import { sandboxBadge } from './ChatHeader';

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

export function MessageBubble({ message, agent, agents }: { message: ThreadMessage; agent?: Agent; agents: Agent[] }) {
  const metadata = isRecord(message.metadata) ? message.metadata : {};
  // Only a message the human really authored may ever be shown as "You".
  const isUser = message.role === 'user' && message.created_by === 'user';
  const isSystem = !isUser && (message.role === 'system' || message.role === 'tool_summary' || message.role === 'user');
  const color = agent?.droplet_config.primary_color ?? '#5cc8ff';

  if (isSystem) {
    return (
      <div className="mx-auto max-w-2xl rounded-2xl border border-sky-100/70 bg-white/40 px-3 py-2 text-center text-xs font-bold break-words whitespace-pre-wrap text-slate-500 backdrop-blur">
        <MentionRichText content={message.content} agents={agents} />
        <div className="mt-0.5 text-[9px] font-black tracking-wide text-slate-400 uppercase">{message.created_by.replaceAll('_', ' ')} · not you</div>
      </div>
    );
  }

  return (
    <div className={cx('flex w-full', isUser ? 'justify-end' : 'justify-start')}>
      <div
        className={cx('max-w-[86%] min-w-0 rounded-[1.45rem] border px-4 py-3 shadow-md md:max-w-[74%]', isUser ? 'rounded-br-md border-sky-300/60 text-white' : 'rounded-bl-md text-slate-700')}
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
          <span aria-hidden>·</span>
          <span>{timeAgo(message.created_at)}</span>
        </div>
        <div className="text-sm leading-relaxed font-semibold break-words whitespace-pre-wrap">
          <MentionRichText content={message.content} agents={agents} />
          {metadata.streaming === true && (
            <span className="typing-dots" aria-label="Still writing">
              <i />
              <i />
              <i />
            </span>
          )}
        </div>
        {metadata.ui_card === 'review_guide' && <ReviewGuideCard metadata={metadata} />}
      </div>
    </div>
  );
}

function PendingBubble({ send }: { send: PendingSend }) {
  const { retryPendingSend, dismissPendingSend, seedComposer } = useWorkspace();
  const failed = send.status === 'failed';
  const queued = send.status === 'queued';
  return (
    <div className="flex w-full justify-end">
      <div className={cx('max-w-[86%] rounded-[1.45rem] rounded-br-md border border-dashed px-4 py-3 md:max-w-[74%]', failed ? 'border-rose-300 bg-rose-50/90' : 'border-sky-300 bg-sky-50/80')}>
        <div className={cx('mb-1 text-[10px] font-black tracking-wide uppercase', failed ? 'text-rose-600' : 'text-sky-600')}>
          {failed ? 'Not delivered' : queued ? 'Queued on the daemon' : `Sending · ${send.mode}`}
        </div>
        <div className="text-sm leading-relaxed font-semibold break-words whitespace-pre-wrap text-slate-700">{send.content}</div>
        {queued && (
          <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 text-[11px] font-bold text-sky-700">
            <span>It runs when the agent is free, then joins the chat.</span>
            <button type="button" onClick={() => dismissPendingSend(send.id)} className="underline" title="Hides this note only; the message stays queued">
              Hide note
            </button>
          </div>
        )}
        {failed && (
          <div role="alert" className="mt-2">
            <div className="text-xs font-bold text-rose-700">{send.error}</div>
            <div className="mt-2 flex flex-wrap gap-2">
              <button type="button" onClick={() => void retryPendingSend(send.id)} className="icon-button h-8 rounded-full px-3 text-[11px] font-black">
                <RefreshCw className="mr-1 size-3.5" /> Retry
              </button>
              <button
                type="button"
                onClick={() => {
                  seedComposer(send.content);
                  dismissPendingSend(send.id);
                }}
                className="icon-button h-8 rounded-full px-3 text-[11px] font-black"
              >
                Edit
              </button>
              <button type="button" onClick={() => dismissPendingSend(send.id)} className="icon-button size-8" aria-label="Discard undelivered message">
                <X className="size-3.5" />
              </button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

const FIRST_STEPS = [
  'Map the repo and verify its build commands',
  'Pick one low-risk issue and fix it with tests',
  'Review the latest diff and list the risks',
];

/** First-run card. Every fact on it comes from the agent record or a daemon probe. */
function FirstRunFitCard({ agent }: { agent: Agent }) {
  const { state, seedComposer } = useWorkspace();
  const provider = state.providers.find((item) => item.provider_id === agent.primary_provider);
  const facts = [
    ['Workspace', agent.workspace_path || 'not set'],
    [
      'Provider',
      state.connectionMode === 'demo'
        ? `${provider?.display_name ?? agent.primary_provider} (demo)`
        : provider
          ? `${provider.display_name} — CLI ${provider.binary_available ? 'detected' : 'not found on the daemon host'}`
          : `${agent.primary_provider} — availability unknown`,
    ],
    ['Sandbox', sandboxBadge(state).text],
    ['Access', accessPolicyLabel(agent.access_policy)],
  ];
  return (
    <section className="soft-card mx-auto w-full max-w-xl rounded-3xl p-5 text-center">
      <div className="mx-auto mb-3 grid size-12 place-items-center rounded-3xl bg-sky-100 text-sky-600">
        <MessageCircle className="size-6" />
      </div>
      <h2 className="text-lg font-black text-slate-800">{agent.name} is ready to chat</h2>
      <dl className="mt-3 grid gap-1.5 text-left text-xs font-bold">
        {facts.map(([term, detail]) => (
          <div key={term} className="flex gap-2 rounded-2xl bg-white/60 px-3 py-1.5">
            <dt className="w-20 shrink-0 text-slate-400">{term}</dt>
            <dd className="min-w-0 break-all text-slate-700">{detail}</dd>
          </div>
        ))}
      </dl>
      <p className="mt-4 text-xs font-bold text-slate-500">Pick a gentle first task — it lands in the composer for you to edit.</p>
      <div className="mt-2 grid gap-2 text-left text-xs font-bold text-slate-600">
        {FIRST_STEPS.map((item) => (
          <button key={item} type="button" onClick={() => seedComposer(item)} className="flex items-center gap-2 rounded-2xl bg-white/60 p-2 text-left transition hover:-translate-y-0.5 hover:bg-white">
            <ListChecks className="size-4 shrink-0 text-emerald-500" />
            {item}
          </button>
        ))}
      </div>
    </section>
  );
}

function NewMessagesPill({ count, onJump }: { count: number; onJump: () => void }) {
  const ref = useRef<HTMLButtonElement>(null);
  useDropletOccluder(ref);
  return (
    <button ref={ref} type="button" onClick={onJump} className="new-messages-pill cute-button absolute bottom-3 left-1/2 flex items-center gap-1.5 rounded-full px-4 py-2 text-xs font-black">
      <ArrowDown className="size-3.5" />
      New messages ↓<span className="sr-only">: {count}</span>
    </button>
  );
}

export function ChatStream() {
  const { state, delegateReviewer, openStudio, createSideThread, retryThread } = useWorkspace();
  const agent = state.agents.find((item) => item.id === state.selectedAgentId);
  const thread = state.threads.find((item) => item.id === state.selectedThreadId);
  const messages = useMemo(() => (thread ? state.messagesByThread[thread.id] ?? [] : []), [state.messagesByThread, thread]);
  const delegations = thread ? state.delegationsByThread[thread.id] ?? [] : [];
  const pending = state.pendingSends.filter((send) => send.threadId === thread?.id);
  const status = thread ? state.threadStatus[thread.id] : undefined;
  const loadError = thread ? state.threadErrors[thread.id] : undefined;

  const { ref, unseen, scrollToBottom, onScroll, onUserScrollIntent } = useStickToBottom({
    conversationKey: thread?.id ?? 'none',
    messageIds: messages.map((message) => message.id),
    revision: `${messages.length}:${messages[messages.length - 1]?.content.length ?? 0}:${delegations.length}:${pending.length}`,
    outgoing: state.viewerSendCount,
  });

  const empty = messages.length === 0 && pending.length === 0;
  const loading = state.connectionMode === 'live' && empty && Boolean(thread) && status !== 'loaded' && !loadError;

  return (
    <div className="relative min-h-0 flex-1">
      <div ref={ref} onScroll={onScroll} onWheel={onUserScrollIntent} onTouchMove={onUserScrollIntent} className="chat-scroll h-full overflow-y-auto px-3 py-4 md:px-5">
        <div className="mx-auto flex max-w-4xl flex-col gap-4">
          {!agent && (state.panelErrors.agents ? (
            <PanelError panel="agents" />
          ) : (
            <EmptyState
              title="Summon your first droplet"
              mascot="welcome"
              action={
                <button type="button" onClick={() => openStudio(null)} className="cute-button flex items-center gap-2 rounded-full px-4 py-2.5 text-sm font-black">
                  <Plus className="size-4" /> Summon New Droplet
                </button>
              }
            >
              Each droplet is a persistent teammate with its own workspace, model, and permissions. 💧
            </EmptyState>
          ))}
          {agent && !thread && (state.panelErrors.threads ? (
            <PanelError panel="threads" />
          ) : (
            <EmptyState
              title={`${agent.name} has no chat yet`}
              mascot="curious"
              action={
                <button type="button" onClick={() => void createSideThread('Main Chat')} className="cute-button rounded-full px-4 py-2.5 text-sm font-black">
                  Start Main Chat
                </button>
              }
            >
              Open a thread and tell them what you need.
            </EmptyState>
          ))}
          {loadError && thread && <InlineError title="Couldn’t load this chat" detail={loadError} onRetry={() => void retryThread(thread.id)} />}
          {loading && (
            <div role="status" className="soft-card mx-auto rounded-full px-4 py-2 text-xs font-black text-sky-700">
              <span className="animate-pulse-soft inline-block">Gathering the conversation… 💧</span>
            </div>
          )}
          {/* Only claim a chat is empty once we know it is. */}
          {empty && !loading && !loadError && agent && thread && <FirstRunFitCard agent={agent} />}
          <div className="flex flex-col gap-4" role="log" aria-label="Conversation" aria-live="polite" aria-relevant="additions">
            {messages.map((message) => (
              <MessageBubble key={message.id} message={message} agent={agent} agents={state.agents} />
            ))}
            {pending.map((send) => (
              <PendingBubble key={send.id} send={send} />
            ))}
          </div>
          {delegations.length > 0 && (
            <section className="mt-2 space-y-3">
              <div className="flex items-center justify-between gap-3">
                <div>
                  <h2 className="text-xs font-black tracking-wide text-sky-800/70 uppercase">Delegated subagents</h2>
                  <div className="text-[11px] font-bold text-slate-500">Each card shows its own provider and isolation.</div>
                </div>
                <button type="button" disabled={Boolean(state.busy.delegate)} onClick={() => void delegateReviewer()} className="icon-button h-8 rounded-full px-2.5 text-[11px] font-black">
                  <ExternalLink className="mr-1 size-3.5" />
                  {state.busy.delegate ? 'Delegating…' : 'Fresh review'}
                </button>
              </div>
              {delegations.map((task) => (
                <DelegatedTaskCard key={task.id} task={task} parentAgent={agent} />
              ))}
            </section>
          )}
          {state.connectionMode === 'demo' && (
            <div className="mx-auto flex items-center gap-2 rounded-full bg-white/35 px-3 py-1.5 text-[10px] font-black text-sky-700/70">
              <CircleAlert className="size-3.5" />
              Demo mode: everything here is sample data, and nothing runs
            </div>
          )}
        </div>
      </div>
      {unseen > 0 && <NewMessagesPill count={unseen} onJump={() => scrollToBottom(true)} />}
    </div>
  );
}

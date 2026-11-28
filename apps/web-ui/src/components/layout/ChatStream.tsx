import { Fragment, useMemo, useRef, type CSSProperties } from 'react';
import { ArrowDown, ArrowUpRight, CircleAlert, ExternalLink, Plus, RefreshCw, X } from 'lucide-react';
import { useStickToBottom } from '../../hooks/useStickToBottom';
import { cx, timeAgo } from '../../lib/utils';
import { accessPolicyLabel } from '../../lib/wire';
import { useWorkspace, type PendingSend } from '../../state/workspace';
import type { Agent, ThreadMessage } from '../../types/protocol';
import { DelegatedTaskCard } from '../chat/DelegatedTaskCard';
import { ReviewGuideCard } from '../chat/ReviewGuideCard';
import { useDropletOccluder } from '../sui-droplet-3d';
import { EmptyState } from '../ui/EmptyState';
import { Markdown } from '../ui/Markdown';
import { InlineError, PanelError } from '../ui/PanelError';
import { sandboxBadge } from './ChatHeader';

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** Turns `@Name` into a chip tinted with that teammate's colour. */
export function mentionRenderer(agents: Agent[]) {
  return (text: string, key: number) => {
    const parts = text.split(/(@[A-Za-z][\w-]*)/g);
    if (parts.length === 1) return text;
    return (
      <Fragment key={key}>
        {parts.map((part, index) => {
          const agent = part.startsWith('@') ? agents.find((item) => item.name.toLowerCase() === part.slice(1).toLowerCase()) : undefined;
          if (!agent) return part;
          return (
            <span key={index} className="mention" style={{ '--agent': agent.droplet_config.primary_color } as CSSProperties}>
              {part}
            </span>
          );
        })}
      </Fragment>
    );
  };
}

export function MessageBubble({ message, agent, agents }: { message: ThreadMessage; agent?: Agent; agents: Agent[] }) {
  const metadata = isRecord(message.metadata) ? message.metadata : {};
  // Only a message the human really authored may ever be shown as "You".
  const isUser = message.role === 'user' && message.created_by === 'user';
  const isSystem = !isUser && (message.role === 'system' || message.role === 'tool_summary' || message.role === 'user');
  const color = agent?.droplet_config.primary_color ?? '#5cc8ff';
  const renderText = mentionRenderer(agents);

  if (isSystem) {
    return (
      <div className="mx-auto flex max-w-[620px] flex-col items-center gap-1 px-3 text-center">
        <Markdown variant="chat" source={message.content} renderText={renderText} className="text-[12.5px] text-ink-3" />
        <div className="font-mono text-[10px] tracking-[0.07em] text-ink-3 uppercase opacity-80">{message.created_by.replaceAll('_', ' ')} · not you</div>
      </div>
    );
  }

  const streaming = metadata.streaming === true && (
    <span className="typing-dots" aria-label="Still writing">
      <i />
      <i />
      <i />
    </span>
  );

  if (isUser) {
    return (
      <div className="flex w-full flex-col items-end gap-1">
        <div className="user-bubble max-w-[86%] min-w-0 rounded-[14px] rounded-br-[5px] px-3.5 py-2.5 text-sm md:max-w-[76%]">
          <Markdown variant="chat" source={message.content} renderText={renderText} />
          {streaming}
        </div>
        <div className="flex gap-1.5 px-1 text-[11px] text-ink-3">
          <span className="font-medium text-ink-2">You</span>
          <span aria-hidden>·</span>
          <span>{timeAgo(message.created_at)}</span>
        </div>
      </div>
    );
  }

  const wide = metadata.ui_card === 'review_guide';
  return (
    <div className="flex w-full justify-start">
      <div
        className={cx('agent-card max-w-full min-w-0 rounded-[14px] rounded-tl-[5px] px-3.5 py-3 md:max-w-[88%]', wide && 'w-full md:w-[88%]')}
        style={{ '--agent': color } as CSSProperties}
      >
        <div className="mb-1 flex items-center gap-2">
          <span className="size-2 shrink-0 rounded-full" style={{ background: color }} aria-hidden />
          <span className="truncate text-xs font-semibold text-ink">{agent?.name ?? 'Agent'}</span>
          <span className="shrink-0 text-[11px] text-ink-3">{timeAgo(message.created_at)}</span>
        </div>
        <div className="text-sm text-ink">
          <Markdown variant="chat" source={message.content} renderText={renderText} />
          {streaming}
        </div>
        {wide && <ReviewGuideCard metadata={metadata} />}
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
      <div className={cx('max-w-[86%] min-w-0 rounded-[14px] rounded-br-[5px] border border-dashed px-3.5 py-2.5 md:max-w-[76%]', failed ? 'border-bad bg-bad-soft' : 'border-accent-line bg-accent-soft')}>
        <div className={cx('eyebrow mb-1', failed ? 'text-bad!' : 'text-accent!')}>
          {failed ? 'Not delivered' : queued ? 'Queued on the daemon' : `Sending · ${send.mode}`}
        </div>
        <div className="text-sm leading-[1.6] break-words whitespace-pre-wrap text-ink">{send.content}</div>
        {queued && (
          <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 text-xs text-ink-2">
            <span>It runs when the agent is free, then joins the chat.</span>
            <button type="button" onClick={() => dismissPendingSend(send.id)} className="underline underline-offset-2" title="Hides this note only; the message stays queued">
              Hide note
            </button>
          </div>
        )}
        {failed && (
          <div role="alert" className="mt-2">
            <div className="text-xs text-bad">{send.error}</div>
            <div className="mt-2 flex flex-wrap gap-2">
              <button type="button" onClick={() => void retryPendingSend(send.id)} className="icon-button h-8 px-3">
                <RefreshCw className="size-3.5" /> Retry
              </button>
              <button
                type="button"
                onClick={() => {
                  seedComposer(send.content);
                  dismissPendingSend(send.id);
                }}
                className="icon-button h-8 px-3"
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
    <section className="card mx-auto w-full max-w-lg p-5">
      <h2 className="page-title">{agent.name} is ready to chat</h2>
      <dl className="mt-3 divide-y divide-line border-y border-line">
        {facts.map(([term, detail]) => (
          <div key={term} className="flex gap-3 py-2 text-[13px]">
            <dt className="w-20 shrink-0 text-ink-3">{term}</dt>
            <dd className={cx('min-w-0 break-words text-ink', term === 'Workspace' && 'font-mono text-xs leading-5 break-all')}>{detail}</dd>
          </div>
        ))}
      </dl>
      <p className="hint mt-4">Pick a gentle first task — it lands in the composer for you to edit.</p>
      <div className="mt-2 flex flex-col gap-1.5">
        {FIRST_STEPS.map((item) => (
          <button key={item} type="button" onClick={() => seedComposer(item)} className="icon-button h-auto min-h-10 justify-between gap-3 px-3 py-2 text-left whitespace-normal">
            <span>{item}</span>
            <ArrowUpRight className="size-4 shrink-0 text-ink-3" />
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
    <button ref={ref} type="button" onClick={onJump} className="new-messages-pill cute-button absolute bottom-3 left-1/2 h-8 rounded-full px-3.5 text-xs shadow-pop">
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
      <div ref={ref} onScroll={onScroll} onWheel={onUserScrollIntent} onTouchMove={onUserScrollIntent} className="chat-scroll h-full overflow-y-auto px-3 py-4 md:px-6 md:py-5">
        <div className="mx-auto flex max-w-[780px] flex-col gap-4">
          {!agent && (state.panelErrors.agents ? (
            <PanelError panel="agents" />
          ) : (
            <EmptyState
              title="Summon your first droplet"
              mascot="welcome"
              action={
                <button type="button" onClick={() => openStudio(null)} className="cute-button h-9 px-4">
                  <Plus className="size-4" /> New Droplet
                </button>
              }
            >
              Each droplet is a persistent teammate with its own workspace, model, and permissions.
            </EmptyState>
          ))}
          {agent && !thread && (state.panelErrors.threads ? (
            <PanelError panel="threads" />
          ) : (
            <EmptyState
              title={`${agent.name} has no chat yet`}
              mascot="curious"
              action={
                <button type="button" onClick={() => void createSideThread('Main Chat')} className="cute-button h-9 px-4">
                  Start Main Chat
                </button>
              }
            >
              Open a thread and tell them what you need.
            </EmptyState>
          ))}
          {loadError && thread && <InlineError title="Couldn’t load this chat" detail={loadError} onRetry={() => void retryThread(thread.id)} />}
          {loading && (
            <div role="status" className="card mx-auto rounded-full px-4 py-2 text-xs text-ink-2">
              <span className="animate-pulse-soft inline-block">Gathering the conversation…</span>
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
            <section className="mt-1">
              <div className="mb-2 flex items-end justify-between gap-3 px-0.5">
                <div className="min-w-0">
                  <h2 className="eyebrow">Delegated subagents</h2>
                  <div className="hint">Each card shows its own provider and isolation.</div>
                </div>
                <button type="button" disabled={Boolean(state.busy.delegate)} onClick={() => void delegateReviewer()} className="icon-button h-8 shrink-0 px-2.5 max-md:h-10">
                  <ExternalLink className="size-3.5" />
                  {state.busy.delegate ? 'Delegating…' : 'Fresh review'}
                </button>
              </div>
              <div className="card divide-y divide-line overflow-hidden">
                {delegations.map((task) => (
                  <DelegatedTaskCard key={task.id} task={task} parentAgent={agent} />
                ))}
              </div>
            </section>
          )}
          {state.connectionMode === 'demo' && (
            <p className="hint mx-auto text-center text-balance">
              <CircleAlert className="mr-1.5 inline size-3.5 align-[-2px]" />
              Demo mode: everything here is sample data, and nothing runs
            </p>
          )}
        </div>
      </div>
      {unseen > 0 && <NewMessagesPill count={unseen} onJump={() => scrollToBottom(true)} />}
    </div>
  );
}

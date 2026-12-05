import { Fragment, useCallback, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { ArrowDown, ArrowUpRight, Bot, CloudOff, GitBranchPlus, Info, Loader2, Plus, RefreshCw, ShieldCheck, X } from 'lucide-react';
import { useStickToBottom } from '../../hooks/useStickToBottom';
import { api } from '../../lib/api';
import { cx, timeAgo } from '../../lib/utils';
import { accessPolicyLabel } from '../../lib/wire';
import { useWorkspace, type PendingSend } from '../../state/workspace';
import type { Agent, Thread, ThreadMessage } from '../../types/protocol';
import { DelegatedTaskCard } from '../chat/DelegatedTaskCard';
import { ReviewGuideCard } from '../chat/ReviewGuideCard';
import { useDropletOccluder } from '../sui-droplet-3d';
import { EmptyState } from '../ui/EmptyState';
import { Markdown } from '../ui/Markdown';
import { InlineError, PanelError } from '../ui/PanelError';
import { sandboxBadge } from './ChatHeader';

const FALLBACK_AGENT_COLOR = '#5cc8ff';
const GROUP_WINDOW_MS = 5 * 60_000;
const WIDE_CARD_WIDTH = 'w-full xl:w-[88%]';

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function agentColor(value: string | undefined): string {
  return value && /^#(?:[\da-f]{3}|[\da-f]{6})$/i.test(value) ? value : FALLBACK_AGENT_COLOR;
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/** Turns `@Name` into a chip tinted with that teammate's colour. */
export function mentionRenderer(agents: Agent[]) {
  const names = [...new Set(agents.map((agent) => agent.name.trim()).filter(Boolean))].sort((a, b) => b.length - a.length);
  const pattern = names.length
    ? new RegExp(`(?<![\\p{L}\\p{N}_@])@(${names.map(escapeRegExp).join('|')})(?![\\p{L}\\p{N}_-])`, 'giu')
    : null;
  return (text: string, key: number) => {
    if (!pattern) return text;
    const nodes: ReactNode[] = [];
    let last = 0;
    let mentionIndex = 0;
    for (const match of text.matchAll(pattern)) {
      const index = match.index ?? 0;
      if (index > last) nodes.push(text.slice(last, index));
      const mention = match[0];
      const agent = agents.find((item) => item.name.toLocaleLowerCase() === mention.slice(1).toLocaleLowerCase());
      if (agent) {
        nodes.push(
          <span key={`mention-${mentionIndex}`} className="mention" style={{ '--agent': agentColor(agent.droplet_config.primary_color) } as CSSProperties}>
            {mention}
          </span>,
        );
      } else {
        nodes.push(mention);
      }
      mentionIndex += 1;
      last = index + mention.length;
    }
    if (!mentionIndex) return text;
    if (last < text.length) nodes.push(text.slice(last));
    return <Fragment key={key}>{nodes}</Fragment>;
  };
}

function exactTimestamp(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' }).format(date);
}

function MessageTime({ iso, className }: { iso: string; className?: string }) {
  return (
    <time dateTime={iso} title={exactTimestamp(iso)} className={cx('shrink-0', className)}>
      {timeAgo(iso)}
    </time>
  );
}

function BranchMessageButton({ message, onBranch, branching, disabled }: {
  message: ThreadMessage;
  onBranch?: (message: ThreadMessage) => void;
  branching?: boolean;
  disabled?: boolean;
}) {
  if (!onBranch) return null;
  return (
    <button
      type="button"
      className="chat-branch-button"
      aria-label={`Branch from message ${message.seq}`}
      title="Branch from here"
      disabled={disabled || branching}
      data-busy={branching ? 'true' : undefined}
      onClick={(event) => {
        event.stopPropagation();
        onBranch(message);
      }}
    >
      {branching ? <Loader2 className="size-3.5 animate-spin" aria-hidden /> : <GitBranchPlus className="size-3.5" aria-hidden />}
    </button>
  );
}

function isViewerMessage(message: ThreadMessage): boolean {
  return message.role === 'user' && message.created_by === 'user';
}

function isSystemNotice(message: ThreadMessage): boolean {
  return !isViewerMessage(message) && (message.role === 'system' || message.role === 'tool_summary' || message.role === 'user');
}

function systemNoticeLabel(message: ThreadMessage): string {
  if (message.role === 'tool_summary') return 'Tool summary';
  if (message.created_by === 'routine') return 'Routine input';
  if (message.created_by === 'subagent_wakeup') return 'Subagent wake';
  if (message.role === 'user') return 'System input';
  return 'System note';
}

function hasWideCard(message: ThreadMessage): boolean {
  const metadata = isRecord(message.metadata) ? message.metadata : {};
  return metadata.ui_card === 'review_guide';
}

type MessageKind = 'user' | 'system' | 'subagent' | 'assistant';

function messageKind(message: ThreadMessage): MessageKind {
  if (isViewerMessage(message)) return 'user';
  if (message.role === 'subagent_result') return 'subagent';
  if (isSystemNotice(message)) return 'system';
  return 'assistant';
}

function canGroupMessages(first: ThreadMessage, second: ThreadMessage): boolean {
  const kind = messageKind(first);
  if ((kind !== 'user' && kind !== 'assistant') || messageKind(second) !== kind) return false;
  if (hasWideCard(first) || hasWideCard(second)) return false;
  const gap = Math.abs(new Date(second.created_at).getTime() - new Date(first.created_at).getTime());
  return Number.isFinite(gap) && gap <= GROUP_WINDOW_MS;
}

interface MessageGroup {
  key: string;
  kind: MessageKind;
  messages: ThreadMessage[];
}

export function groupConversationMessages(messages: ThreadMessage[]): MessageGroup[] {
  const groups: MessageGroup[] = [];
  for (const message of messages) {
    const kind = messageKind(message);
    const previous = groups[groups.length - 1];
    const previousMessage = previous?.messages[previous.messages.length - 1];
    if (previous && previous.kind === kind && previousMessage && canGroupMessages(previousMessage, message)) {
      previous.messages.push(message);
    } else {
      groups.push({ key: message.id, kind, messages: [message] });
    }
  }
  return groups;
}

function QuietMessageCard({ message, label, tone, branch, renderText }: {
  message: ThreadMessage;
  label: string;
  tone: 'system' | 'subagent';
  branch?: ReactNode;
  renderText: (text: string, key: number) => ReactNode;
}) {
  return (
    <article className={cx('chat-message-shell w-full min-w-0 rounded-xl px-3 py-2.5', tone === 'system' ? 'chat-quiet-card mx-auto max-w-[620px]' : 'subagent-result-card max-w-full xl:max-w-[88%]')}>
      <div className="mb-1 flex min-w-0 items-center gap-1.5 text-[11px] text-ink-3">
        {tone === 'system' ? <Info className="size-3.5 shrink-0" aria-hidden /> : <Bot className="size-3.5 shrink-0 text-iris" aria-hidden />}
        <span className="min-w-0 flex-1 truncate font-medium text-ink-2" title={label}>{label}</span>
        <MessageTime iso={message.created_at} />
        {branch}
      </div>
      <Markdown variant="chat" source={message.content} renderText={renderText} className={cx(tone === 'system' && 'text-[12.5px] text-ink-2')} />
    </article>
  );
}

export function MessageBubble({ message, agent, agents, onBranch, branching = false, branchDisabled = false, groupedWithPrevious = false, groupedWithNext = false }: {
  message: ThreadMessage;
  agent?: Agent;
  agents: Agent[];
  onBranch?: (message: ThreadMessage) => void;
  branching?: boolean;
  branchDisabled?: boolean;
  groupedWithPrevious?: boolean;
  groupedWithNext?: boolean;
}) {
  const metadata = isRecord(message.metadata) ? message.metadata : {};
  // Only a message the human really authored may ever be shown as "You".
  const isUser = isViewerMessage(message);
  const color = agentColor(agent?.droplet_config.primary_color);
  const renderText = mentionRenderer(agents);
  const branch = <BranchMessageButton message={message} onBranch={onBranch} branching={branching} disabled={branchDisabled} />;

  if (isSystemNotice(message)) {
    return <QuietMessageCard message={message} label={systemNoticeLabel(message)} tone="system" branch={branch} renderText={renderText} />;
  }

  if (message.role === 'subagent_result') {
    return (
      <div className="flex w-full justify-start">
        <QuietMessageCard message={message} label="Subagent report" tone="subagent" branch={branch} renderText={renderText} />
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
    const showAuthor = !groupedWithNext;
    return (
      <div className="chat-message-shell flex w-full flex-col items-end gap-1">
        <div className="chat-user-bubble user-bubble max-w-[86%] min-w-0 rounded-[14px] rounded-br-[5px] px-3.5 py-2.5 text-sm md:max-w-[76%]">
          <Markdown variant="chat" source={message.content} renderText={renderText} />
          {streaming}
        </div>
        <div className="flex min-w-0 items-center gap-1.5 px-1 text-[11px] text-ink-3">
          {showAuthor && (
            <>
              <span className="font-medium text-ink-2">You</span>
              <span aria-hidden>·</span>
            </>
          )}
          <MessageTime iso={message.created_at} />
          {branch}
        </div>
      </div>
    );
  }

  const wide = metadata.ui_card === 'review_guide';
  const showAuthor = !groupedWithPrevious;
  return (
    <div className="flex w-full justify-start">
      <article
        className={cx('chat-message-shell chat-agent-card agent-card max-w-full min-w-0 rounded-[14px] rounded-tl-[5px] px-3.5 py-3 md:max-w-full xl:max-w-[88%]', wide && WIDE_CARD_WIDTH)}
        style={{ '--agent': color } as CSSProperties}
      >
        <div className="mb-1 flex min-w-0 items-center gap-2">
          {showAuthor && (
            <>
              <span className="chat-agent-dot size-2 shrink-0 rounded-full" style={{ background: color }} aria-hidden />
              <span className="chat-agent-name min-w-0 truncate text-xs font-semibold">{agent?.name ?? 'Agent'}</span>
            </>
          )}
          <MessageTime iso={message.created_at} className="text-[11px] text-ink-3" />
          <span className="min-w-0 flex-1" />
          {branch}
        </div>
        <div className="text-sm text-ink">
          <Markdown variant="chat" source={message.content} renderText={renderText} />
          {streaming}
        </div>
        {wide && <ReviewGuideCard metadata={metadata} />}
      </article>
    </div>
  );
}

function PendingBubble({ send }: { send: PendingSend }) {
  const { state, retryPendingSend, dismissPendingSend, seedComposer } = useWorkspace();
  const failed = send.status === 'failed';
  const queued = send.status === 'queued';
  const renderText = mentionRenderer(state.agents);
  return (
    <div className="flex w-full justify-end">
      <div className={cx('max-w-[86%] min-w-0 rounded-[14px] rounded-br-[5px] border border-dashed px-3.5 py-2.5 md:max-w-[76%]', failed ? 'border-bad bg-bad-soft' : 'border-accent-line bg-accent-soft')}>
        <div className={cx('eyebrow mb-1', failed ? 'text-bad!' : 'text-accent!')}>
          {failed ? 'Not delivered' : queued ? 'Queued on the daemon' : `Sending · ${send.mode}`}
        </div>
        <div className="text-sm text-ink">
          <Markdown variant="chat" source={send.content} renderText={renderText} />
        </div>
        {queued && (
          <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 text-xs text-ink-2">
            <span>It runs when the agent is free, then joins the chat.</span>
            <button type="button" onClick={() => dismissPendingSend(send.id)} className="ghost-button h-8 px-2" title="Hides this note only; the message stays queued">
              Hide note
            </button>
          </div>
        )}
        {failed && (
          <div role="alert" className="mt-2">
            <div className="text-xs text-bad">{send.error || 'The daemon did not accept this message.'}</div>
            <div className="mt-2 flex flex-wrap gap-2">
              <button type="button" onClick={() => void retryPendingSend(send.id)} className="outline-button h-8 px-3">
                <RefreshCw className="size-3.5" aria-hidden /> Retry
              </button>
              <button
                type="button"
                onClick={() => {
                  seedComposer(send.content);
                  dismissPendingSend(send.id);
                }}
                className="outline-button h-8 px-3"
              >
                Edit
              </button>
              <button type="button" onClick={() => dismissPendingSend(send.id)} className="outline-button size-8" aria-label="Discard undelivered message">
                <X className="size-3.5" aria-hidden />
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

/** First-run card. Every fact on it comes from the agent and thread records or a daemon probe. */
function FirstRunFitCard({ agent, thread }: { agent: Agent; thread: Thread }) {
  const { state, seedComposer } = useWorkspace();
  const provider = state.providers.find((item) => item.provider_id === agent.primary_provider);
  // A project thread works in the project's folder, not the droplet's home workspace.
  const workspace = (thread.project_id && thread.repo_path) || agent.workspace_path || 'not set';
  const facts = [
    ['Workspace', workspace],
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
            <ArrowUpRight className="size-4 shrink-0 text-ink-3" aria-hidden />
          </button>
        ))}
      </div>
    </section>
  );
}

function NewMessagesPill({ count, activity, onJump }: { count: number; activity: boolean; onJump: () => void }) {
  const ref = useRef<HTMLButtonElement>(null);
  useDropletOccluder(ref);
  const label = count > 0 ? `${count} new message${count === 1 ? '' : 's'}` : activity ? 'New activity' : 'Jump to latest';
  return (
    <button ref={ref} type="button" onClick={onJump} aria-label={label} className="new-messages-pill cute-button absolute bottom-3 left-1/2 h-8 rounded-full px-3.5 text-xs shadow-pop">
      <ArrowDown className="size-3.5" aria-hidden />
      {label}
    </button>
  );
}

export function ChatStream() {
  const { state, delegateReviewer, openStudio, openAddProject, createSideThread, retryThread, openThread, notify } = useWorkspace();
  const agent = state.agents.find((item) => item.id === state.selectedAgentId);
  const thread = state.threads.find((item) => item.id === state.selectedThreadId);
  const messages = useMemo(() => (thread ? state.messagesByThread[thread.id] ?? [] : []), [state.messagesByThread, thread]);
  const groups = useMemo(() => groupConversationMessages(messages), [messages]);
  const delegations = thread ? state.delegationsByThread[thread.id] ?? [] : [];
  const pending = state.pendingSends.filter((send) => send.threadId === thread?.id);
  const status = thread ? state.threadStatus[thread.id] : undefined;
  const loadError = thread ? state.threadErrors[thread.id] : undefined;
  const [branchingId, setBranchingId] = useState<string | null>(null);
  const branchingRef = useRef<string | null>(null);

  const { ref, unseen, unseenActivity, awayFromBottom, scrollToBottom, onScroll, onUserScrollIntent } = useStickToBottom({
    conversationKey: thread?.id ?? 'none',
    messageIds: messages.map((message) => message.id),
    revision: `${messages.length}:${messages[messages.length - 1]?.content.length ?? 0}:${delegations.length}:${pending.length}`,
    outgoing: state.viewerSendCount,
  });

  const branchFromMessage = useCallback(async (message: ThreadMessage) => {
    if (branchingRef.current) return;
    branchingRef.current = message.id;
    setBranchingId(message.id);
    const title = `🧵 Branch from message ${message.seq}`;
    try {
      let created: Thread | null;
      if (state.connectionMode === 'live') {
        created = await api.forkThread(message.thread_id, { title, up_to_message_id: message.id });
        if (!created?.id) throw new Error('The daemon did not return the forked thread');
      } else {
        created = await createSideThread(title);
      }
      if (!created) return;
      openThread(created);
      notify(
        state.connectionMode === 'live'
          ? `Branched into “${created.title}”.`
          : `Demo branch “${created.title}” created. Offline demo branches start empty; a live daemon copies the conversation up to this message.`,
        'success',
      );
    } catch (error) {
      const detail = error instanceof Error && error.message ? `: ${error.message}` : '';
      notify(`Could not branch from this message${detail}`, 'error');
    } finally {
      branchingRef.current = null;
      setBranchingId(null);
    }
  }, [createSideThread, notify, openThread, state.connectionMode]);

  const empty = messages.length === 0 && pending.length === 0;
  const loading = state.connectionMode === 'live' && empty && Boolean(thread) && status !== 'loaded' && !loadError;
  const visibleDropletCount = state.agents.filter((item) => !item.hidden_at).length;
  const hasProjects = state.projects.some((project) => !project.archived_at);
  const firstRun = visibleDropletCount === 0 && !hasProjects;
  const projectReady = visibleDropletCount === 0 && hasProjects;
  const emptyTitle = firstRun ? 'Start with your project' : projectReady ? 'Summon a droplet' : 'Summon your first droplet';
  const emptyCopy = firstRun
    ? 'Add a folder you already work in, then summon a droplet to work there with you.'
    : projectReady
      ? 'Choose a project folder and summon a persistent teammate to work there with you.'
      : 'Each droplet is a persistent teammate who works in a project folder, with its own model and permissions.';

  return (
    <div className="relative min-h-0 flex-1">
      <div ref={ref} onScroll={onScroll} onWheel={onUserScrollIntent} onTouchMove={onUserScrollIntent} className="chat-scroll h-full overflow-y-auto px-3 py-4 md:px-6 md:py-5">
        <div className="mx-auto flex max-w-[780px] flex-col gap-4">
          {!agent && (state.panelErrors.agents ? (
            <PanelError panel="agents" />
          ) : (
            <EmptyState
              title={emptyTitle}
              mascot="welcome"
              action={firstRun ? (
                <>
                  <button type="button" onClick={openAddProject} className="cute-button h-9 px-4 max-md:min-h-11">
                    Add existing project
                  </button>
                  <button type="button" onClick={() => openStudio(null)} className="outline-button h-9 px-4 max-md:min-h-11">
                    <Plus className="size-4" aria-hidden /> New Droplet
                  </button>
                </>
              ) : projectReady ? (
                <>
                  <button type="button" onClick={() => openStudio(null)} className="cute-button h-9 px-4 max-md:min-h-11">
                    <Plus className="size-4" aria-hidden /> Summon a droplet
                  </button>
                  <button type="button" onClick={openAddProject} className="outline-button h-9 px-4 max-md:min-h-11">
                    Add another project
                  </button>
                </>
              ) : (
                <>
                  <button type="button" onClick={() => openStudio(null)} className="cute-button h-9 px-4 max-md:min-h-11">
                    <Plus className="size-4" aria-hidden /> New Droplet
                  </button>
                  <button type="button" onClick={openAddProject} className="outline-button h-9 px-4 max-md:min-h-11">
                    Add existing project
                  </button>
                </>
              )}
            >
              {emptyCopy}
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
          {empty && !loading && !loadError && agent && thread && <FirstRunFitCard agent={agent} thread={thread} />}
          <div className="flex flex-col gap-4" role="log" aria-label="Conversation" aria-live="polite" aria-relevant="additions">
            {groups.map((group) => (
              <div key={group.key} className={cx('flex flex-col', group.messages.length > 1 ? 'gap-1.5' : 'gap-4')}>
                {group.messages.map((message, index) => (
                  <MessageBubble
                    key={message.id}
                    message={message}
                    agent={agent}
                    agents={state.agents}
                    onBranch={thread ? branchFromMessage : undefined}
                    branching={branchingId === message.id}
                    branchDisabled={Boolean(branchingId || state.busy.fork)}
                    groupedWithPrevious={index > 0}
                    groupedWithNext={index < group.messages.length - 1}
                  />
                ))}
              </div>
            ))}
            {pending.length > 0 && (
              <div className="flex flex-col gap-2">
                {pending.map((send) => (
                  <PendingBubble key={send.id} send={send} />
                ))}
              </div>
            )}
          </div>
          {delegations.length > 0 && (
            <section className={cx('mt-1', WIDE_CARD_WIDTH)} aria-labelledby="delegated-subagents-heading">
              <div className="mb-2 flex items-end justify-between gap-3 px-0.5">
                <div className="min-w-0">
                  <h2 id="delegated-subagents-heading" className="eyebrow">Delegated subagents</h2>
                  <div className="hint">Each card shows its own provider and isolation.</div>
                </div>
                <button type="button" disabled={Boolean(state.busy.delegate)} onClick={() => void delegateReviewer()} className="icon-button h-8 shrink-0 px-2.5 max-md:h-10">
                  <ShieldCheck className="size-3.5" aria-hidden />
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
            <p className="chat-demo-note mx-auto">
              <CloudOff className="size-3.5 shrink-0" aria-hidden />
              <span>Offline demo: sample data only, and nothing runs.</span>
            </p>
          )}
        </div>
      </div>
      {awayFromBottom && <NewMessagesPill count={unseen} activity={unseenActivity} onJump={() => scrollToBottom(true)} />}
    </div>
  );
}

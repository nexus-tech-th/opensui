import { useCallback, useEffect, useState, type FormEvent } from 'react';
import { ChevronDown, ChevronRight, Hash, MessageCircle, Plus, RefreshCw, SendHorizonal, Users } from 'lucide-react';
import { api, ApiError } from '../../lib/api';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import { describeError } from '../../state/workspace-data';
import type { Agent, ChannelSummaryDto, TeammateMessageDto } from '../../types/protocol';
import { DropletView } from '../sui-droplet-3d';

function leadAgent(summary: ChannelSummaryDto, agents: Agent[]): Agent | undefined {
  return agents.find((agent) => agent.id === summary.channel.lead_agent_id);
}

function senderName(message: TeammateMessageDto, agents: Agent[]): string {
  if (!message.from_agent_id) return 'Operator';
  return agents.find((agent) => agent.id === message.from_agent_id)?.name ?? 'Teammate';
}

function messageStatusLabel(status: TeammateMessageDto['status']): string {
  return status.charAt(0) + status.slice(1).toLowerCase();
}

function MessageBadges({ message }: { message: TeammateMessageDto }) {
  return (
    <span className="flex flex-wrap items-center gap-1">
      <span className="chip px-1.5 text-[10px]" title={`Deterministic teammate-hop count ${message.hop_count}`}>hop {message.hop_count}</span>
      {message.reply_required && <span className="chip px-1.5 text-[10px]" data-tone="accent">reply needed</span>}
      {message.status === 'REJECTED' ? (
        <span className="chip px-1.5 text-[10px] font-semibold" data-tone="bad" title="Rust deterministic anti-loop guard rejected this message">Rejected · anti-loop</span>
      ) : (
        <span className="chip px-1.5 text-[10px]" data-tone={message.status === 'QUEUED' ? 'accent' : undefined}>{messageStatusLabel(message.status)}</span>
      )}
    </span>
  );
}

export function ChannelsSection() {
  const { state, notify } = useWorkspace();
  const live = state.connectionMode === 'live';
  const [channels, setChannels] = useState<ChannelSummaryDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [sectionOpen, setSectionOpen] = useState(false);
  const [openChannelId, setOpenChannelId] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [leadAgentId, setLeadAgentId] = useState('');
  const [memberIds, setMemberIds] = useState<string[]>([]);
  const [messagesByChannel, setMessagesByChannel] = useState<Record<string, TeammateMessageDto[]>>({});
  const [messageErrors, setMessageErrors] = useState<Record<string, string>>({});
  const [loadedMessages, setLoadedMessages] = useState<Record<string, boolean>>({});
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const [busyKey, setBusyKey] = useState<string | null>(null);

  useEffect(() => {
    const validLead = state.agents.some((agent) => agent.id === leadAgentId);
    if (!validLead) setLeadAgentId(state.agents[0]?.id ?? '');
  }, [leadAgentId, state.agents]);

  const loadChannels = useCallback(async (report = false) => {
    if (!live) return;
    setLoading(true);
    try {
      setChannels(await api.listChannels());
      setLoadError(null);
    } catch (error) {
      const message = describeError(error);
      setLoadError(message);
      if (report) notify(`Couldn’t load Sui channels: ${message}`, 'error');
    } finally {
      setLoading(false);
    }
  }, [live, notify]);

  useEffect(() => {
    if (live) void loadChannels();
  }, [live, loadChannels]);

  const loadMessages = useCallback(async (channelId: string) => {
    try {
      const messages = await api.listChannelMessages(channelId);
      setMessagesByChannel((current) => ({ ...current, [channelId]: messages }));
      setLoadedMessages((current) => ({ ...current, [channelId]: true }));
      setMessageErrors((current) => {
        const next = { ...current };
        delete next[channelId];
        return next;
      });
    } catch (error) {
      setMessageErrors((current) => ({ ...current, [channelId]: describeError(error) }));
    }
  }, []);

  useEffect(() => {
    if (openChannelId && !loadedMessages[openChannelId]) void loadMessages(openChannelId);
  }, [openChannelId, loadedMessages, loadMessages]);

  const toggleChannel = (channelId: string) => {
    setOpenChannelId((current) => (current === channelId ? null : channelId));
  };

  const toggleMember = (agentId: string) => {
    setMemberIds((current) => (current.includes(agentId) ? current.filter((id) => id !== agentId) : [...current, agentId]));
  };

  const createChannel = async (event: FormEvent) => {
    event.preventDefault();
    if (!name.trim() || !leadAgentId) return;
    setBusyKey('create');
    try {
      const summary = await api.createChannel({
        name: name.trim(),
        description: description.trim(),
        lead_agent_id: leadAgentId,
        member_agent_ids: Array.from(new Set([leadAgentId, ...memberIds])),
      });
      setChannels((current) => [summary, ...current.filter((item) => item.channel.id !== summary.channel.id)]);
      setName('');
      setDescription('');
      setMemberIds([]);
      setCreateOpen(false);
      setOpenChannelId(summary.channel.id);
      notify(`Channel “${summary.channel.name}” is ready.`, 'success');
    } catch (error) {
      notify(`Couldn’t create the channel: ${describeError(error)}`, 'error');
    } finally {
      setBusyKey(null);
    }
  };

  const postMessage = async (summary: ChannelSummaryDto, event: FormEvent) => {
    event.preventDefault();
    const channelId = summary.channel.id;
    const body = (drafts[channelId] ?? '').trim();
    if (!body) return;
    setBusyKey(`post:${channelId}`);
    try {
      const created = await api.postChannelMessage(channelId, { body });
      setMessagesByChannel((current) => ({ ...current, [channelId]: [...(current[channelId] ?? []), created] }));
      setDrafts((current) => ({ ...current, [channelId]: '' }));
      notify(`Posted to “${summary.channel.name}”.`, 'success');
    } catch (error) {
      if (error instanceof ApiError && error.status === 409) {
        notify('Rust anti-loop guard rejected that channel message before fan-out.', 'error');
      } else {
        notify(`Couldn’t post to the channel: ${describeError(error)}`, 'error');
      }
    } finally {
      setBusyKey(null);
    }
  };

  const heading = (
    <div className="mt-4 mb-1.5 flex items-center gap-1 px-1.5">
      <button type="button" onClick={() => setSectionOpen((value) => !value)} aria-expanded={sectionOpen} className="flex min-h-7 min-w-0 flex-1 items-center gap-1 rounded-md py-0.5 text-left hover:bg-hover max-md:min-h-11">
        {sectionOpen ? <ChevronDown className="size-3 shrink-0 text-ink-3" /> : <ChevronRight className="size-3 shrink-0 text-ink-3" />}
        <span className="eyebrow truncate">Sui Channels</span>
        {live && channels.length > 0 && <span className="ml-auto text-[11px] text-ink-3 tabular-nums">{channels.length}</span>}
      </button>
      {sectionOpen && live && (
        <button
          type="button"
          onClick={() => setCreateOpen((value) => !value)}
          aria-expanded={createOpen}
          className="ghost-button h-7 shrink-0 px-1.5 text-[11px] max-md:min-h-11 max-md:px-2.5"
          disabled={state.agents.length === 0}
          title={state.agents.length === 0 ? 'Summon a droplet before creating a channel' : 'Create a channel'}
        >
          <Plus className="size-3.5" /> New channel
        </button>
      )}
    </div>
  );

  if (!live) {
    return (
      <section aria-label="Sui Channels">
        {heading}
        {sectionOpen && (
          <div className="mx-0.5 rounded-[12px] border border-dashed border-line-strong bg-surface/70 p-3">
            <div className="flex items-center gap-2 text-[13px] font-semibold text-ink">
              <span className="grid size-8 place-items-center rounded-lg bg-accent-soft text-accent"><MessageCircle className="size-4" /></span>
              Team rooms appear here
            </div>
            <p className="hint mt-2">Connect to a live daemon to create channels, post to the lead, and watch anti-loop badges.</p>
          </div>
        )}
      </section>
    );
  }

  return (
    <section aria-label="Sui Channels">
      {heading}
      {sectionOpen && (
        <>
      {createOpen && (
        <form
          onSubmit={(event) => void createChannel(event)}
          onKeyDown={(event) => {
            if (event.key === 'Escape') {
              event.stopPropagation();
              setCreateOpen(false);
            }
          }}
          className="card mx-0.5 mb-2 p-2.5"
        >
          <label className="field-label text-[11.5px]">
            Channel name
            <input autoFocus required value={name} onChange={(event) => setName(event.target.value)} maxLength={80} placeholder="release-craft" className="field h-9 text-xs" />
          </label>
          <label className="field-label mt-2 text-[11.5px]">
            Purpose <span className="font-normal text-ink-3">optional</span>
            <input aria-label="Purpose" value={description} onChange={(event) => setDescription(event.target.value)} maxLength={160} placeholder="What this room is for" className="field h-9 text-xs" />
          </label>
          <label className="field-label mt-2 text-[11.5px]">
            Lead droplet
            <select value={leadAgentId} onChange={(event) => setLeadAgentId(event.target.value)} className="field h-9 text-xs">
              {state.agents.map((agent) => <option key={agent.id} value={agent.id}>{agent.name}</option>)}
            </select>
          </label>
          <fieldset className="mt-2">
            <legend className="text-[11.5px] font-medium text-ink-2">Members</legend>
            <div className="mt-1 grid grid-cols-2 gap-1">
              {state.agents.map((agent) => {
                const lead = agent.id === leadAgentId;
                const checked = lead || memberIds.includes(agent.id);
                return (
                  <label key={agent.id} title={agent.name} className="flex min-h-8 items-center gap-1.5 rounded-md px-1.5 text-xs text-ink-2 hover:bg-hover max-md:min-h-11">
                    <input type="checkbox" checked={checked} disabled={lead} onChange={() => toggleMember(agent.id)} className="size-3.5 accent-[var(--accent-bright)]" />
                    <span className="truncate">{agent.name}</span>
                  </label>
                );
              })}
            </div>
          </fieldset>
          <div className="mt-2.5 flex gap-1.5">
            <button type="submit" disabled={!name.trim() || !leadAgentId || busyKey === 'create'} className="cute-button h-8 px-2.5 text-xs max-md:min-h-11">
              {busyKey === 'create' ? 'Creating…' : 'Create channel'}
            </button>
            <button type="button" onClick={() => setCreateOpen(false)} className="outline-button h-8 px-2.5 text-xs max-md:min-h-11">Cancel</button>
          </div>
        </form>
      )}

      {loadError && (
        <div className="inset mx-0.5 mb-2 px-2.5 py-2 text-xs" role="alert">
          <div className="font-semibold text-bad">Channels didn’t load.</div>
          <p className="hint mt-0.5 break-words">{loadError}</p>
          <button type="button" onClick={() => void loadChannels(true)} disabled={loading} className="ghost-button mt-1.5 h-7 px-1.5 text-[11px] max-md:min-h-11 max-md:px-2.5">
            <RefreshCw className={cx('size-3.5', loading && 'animate-spin')} /> Retry
          </button>
        </div>
      )}

      <div className="flex flex-col gap-1">
        {channels.map((summary) => {
          const channel = summary.channel;
          const open = openChannelId === channel.id;
          const lead = leadAgent(summary, state.agents);
          const messages = messagesByChannel[channel.id] ?? [];
          const needsReply = messages.some((message) => message.reply_required && message.status === 'QUEUED');
          const draft = drafts[channel.id] ?? '';
          return (
            <article key={channel.id} className={cx('inset overflow-hidden transition-colors', open && 'border-accent-line bg-surface shadow-sm')}>
              <button type="button" onClick={() => toggleChannel(channel.id)} aria-expanded={open} className="flex min-h-12 w-full items-center gap-2 px-2 py-1.5 text-left hover:bg-hover">
                <span className="relative block size-8 shrink-0">
                  {lead ? <DropletView size="sm" config={lead.droplet_config} status={lead.status} className="absolute inset-0" label={`${lead.name} lead droplet`} /> : <MessageCircle className="m-1 size-5 text-ink-3" />}
                </span>
                <span className="min-w-0 flex-1">
                  <span className="flex min-w-0 items-center gap-1.5">
                    <Hash className="size-3 shrink-0 text-ink-3" aria-hidden />
                    <span className="truncate text-[13px] font-semibold text-ink" title={channel.name}>{channel.name}</span>
                    {needsReply && <span className="chip shrink-0 px-1.5 text-[10px]" data-tone="accent">reply needed</span>}
                  </span>
                  <span className="mt-0.5 block truncate text-[11px] text-ink-3">
                    {lead ? `Led by ${lead.name}` : 'Lead unknown'} · {summary.members.length} member{summary.members.length === 1 ? '' : 's'}
                  </span>
                </span>
                {open ? <ChevronDown className="size-3.5 shrink-0 text-ink-3" /> : <ChevronRight className="size-3.5 shrink-0 text-ink-3" />}
              </button>
              {open && (
                <div className="border-t border-line px-2 py-2">
                  {channel.description && <p className="hint mb-2 break-words">{channel.description}</p>}
                  {messageErrors[channel.id] && <div className="mb-2 text-xs text-warn" role="status">Couldn’t load channel messages: {messageErrors[channel.id]}</div>}
                  {!messageErrors[channel.id] && !loadedMessages[channel.id] && <div className="hint py-2" role="status">Gathering channel messages…</div>}
                  {loadedMessages[channel.id] && messages.length === 0 && <p className="hint py-1.5">No channel messages yet. The lead receives posts without an @mention.</p>}
                  {messages.length > 0 && (
                    <ol className="chat-scroll flex max-h-52 flex-col gap-1.5 overflow-y-auto pr-0.5" aria-label={`Messages in ${channel.name}`}>
                      {messages.slice(-8).map((message) => (
                        <li key={message.id} className="rounded-lg bg-surface px-2 py-1.5 ring-1 ring-line ring-inset">
                          <div className="flex flex-wrap items-center justify-between gap-x-2 gap-y-1">
                            <div className="min-w-0 text-[11px] text-ink-3">
                              <span className="font-semibold text-ink-2">{senderName(message, state.agents)}</span> · {timeAgo(message.created_at)}
                            </div>
                            <MessageBadges message={message} />
                          </div>
                          <p className="mt-1 text-xs leading-relaxed break-words whitespace-pre-wrap text-ink">{message.body}</p>
                        </li>
                      ))}
                    </ol>
                  )}
                  <form onSubmit={(event) => void postMessage(summary, event)} className="mt-2 flex items-end gap-1.5">
                    <label className="field-label min-w-0 flex-1 text-[11px]">
                      <span className="sr-only">Message channel {channel.name}</span>
                      <textarea
                        value={draft}
                        onChange={(event) => setDrafts((current) => ({ ...current, [channel.id]: event.target.value }))}
                        rows={1}
                        aria-label={`Message channel ${channel.name}`}
                        placeholder={`Post to #${channel.name}…`}
                        className="field min-h-9 resize-none py-1.5 text-xs"
                      />
                    </label>
                    <button type="submit" disabled={!draft.trim() || busyKey === `post:${channel.id}`} className="cute-button h-9 shrink-0 px-2.5 text-xs max-md:min-h-11" aria-label={`Post to ${channel.name}`}>
                      <SendHorizonal className="size-3.5" /> Post
                    </button>
                  </form>
                </div>
              )}
            </article>
          );
        })}
        {!loading && channels.length === 0 && !loadError && (
          <div className="mx-0.5 rounded-[12px] border border-dashed border-line-strong bg-surface/70 p-3">
            <div className="flex items-center gap-2 text-[13px] font-semibold text-ink">
              <span className="grid size-8 place-items-center rounded-lg bg-accent-soft text-accent"><Users className="size-4" /></span>
              No channels yet
            </div>
            <p className="hint mt-2">Create a room when several droplets need to coordinate on the same outcome.</p>
            <button type="button" onClick={() => setCreateOpen(true)} disabled={state.agents.length === 0} className="outline-button mt-2.5 h-8 px-2.5 text-xs max-md:min-h-11">
              <Plus className="size-3.5" /> Create channel
            </button>
          </div>
        )}
        {loading && channels.length === 0 && (
          <div className="mx-0.5 rounded-[12px] border border-line bg-surface/70 p-3" role="status">
            <div className="flex items-center gap-2 text-[13px] font-medium text-ink-2">
              <RefreshCw className="size-4 animate-spin text-accent" /> Gathering channels…
            </div>
          </div>
        )}
      </div>
        </>
      )}
    </section>
  );
}

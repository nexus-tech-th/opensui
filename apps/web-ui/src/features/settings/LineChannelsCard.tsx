import { useEffect, useMemo, useRef, useState } from 'react';
import { Bot, ChevronDown, ChevronUp, Copy, History, Plus, Save, Search, ShieldCheck, Trash2, Webhook } from 'lucide-react';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type {
  CreateLineChannelRequest,
  ExternalChatGroupRecord,
  ExternalChatMessageRecord,
  LineApprovalActorPolicy,
  LineChannelRecord,
  LineConfirmationMode,
  LineRoutingMode,
  ProjectSummary,
  UpdateExternalChatGroupRequest,
  UpdateLineChannelRequest,
} from '../../types/protocol';
import { confirmationModeLabel, confirmationModeTone, groupDeduplicatedMessageCount, joinListInput, lineSecretStored, parseListInput } from '../projects/project-line';
import { useLineChannelsData } from './useLineChannelsData';

function actorPolicyLabel(policy: LineApprovalActorPolicy): string {
  return policy === 'requester_or_allowed' ? 'Requester or Allowed' : 'Owner & Allowed Only (Default)';
}

function routingModeLabel(mode: LineRoutingMode): string {
  return mode === 'dedicated' ? 'Dedicated: 1 Agent = 1 LINE OA' : 'Group Hub: 1 Group OA → N Agents';
}

function webhookUrl(channel: LineChannelRecord): string {
  const path = channel.webhook_url ?? channel.webhook_path ?? `/webhooks/line/${channel.id}`;
  return path.startsWith('/') || /^https?:\/\//i.test(path) ? path : `/${path}`;
}

async function copyText(value: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(value);
    return true;
  } catch {
    return false;
  }
}

function VaultBadge({ stored, label }: { stored: boolean; label: string }) {
  return <span className="chip" data-tone={stored ? 'good' : 'bad'} aria-label={`${label}: ${stored ? 'Stored' : 'Missing'}`}>Vault: {stored ? 'Stored' : 'Missing'}</span>;
}

interface ChannelFormState {
  name: string;
  routingMode: LineRoutingMode;
  agentId: string;
  botUserId: string;
  botDisplayName: string;
  mentionAliases: string;
  ownerUserIds: string;
  allowedApproverUserIds: string;
  allowedGroupIds: string;
  approvalActorPolicy: LineApprovalActorPolicy;
  defaultConfirmationMode: LineConfirmationMode;
}

function initialChannelForm(channel?: LineChannelRecord | null): ChannelFormState {
  return {
    name: channel?.name ?? '',
    routingMode: channel?.routing_mode ?? 'dedicated',
    agentId: channel?.agent_id ?? '',
    botUserId: channel?.bot_user_id ?? '',
    botDisplayName: channel?.bot_display_name ?? '',
    mentionAliases: joinListInput(channel?.mention_aliases),
    ownerUserIds: joinListInput(channel?.owner_user_ids),
    allowedApproverUserIds: joinListInput(channel?.allowed_approver_user_ids),
    allowedGroupIds: joinListInput(channel?.allowed_group_ids),
    approvalActorPolicy: channel?.approval_actor_policy ?? 'owner_and_allowed_only',
    defaultConfirmationMode: channel?.default_confirmation_mode ?? 'always_confirm',
  };
}

function ChannelEditor({
  channel,
  busy,
  onCreate,
  onUpdate,
  onDelete,
}: {
  channel: LineChannelRecord | null;
  busy: boolean;
  onCreate: (input: CreateLineChannelRequest) => Promise<LineChannelRecord | null>;
  onUpdate: (channelId: string, input: UpdateLineChannelRequest) => Promise<LineChannelRecord | null>;
  onDelete: (channelId: string) => Promise<boolean>;
}) {
  const { state } = useWorkspace();
  const [form, setForm] = useState<ChannelFormState>(() => initialChannelForm(channel));
  const [validation, setValidation] = useState<string | null>(null);
  const secretRef = useRef<HTMLInputElement>(null);
  const tokenRef = useRef<HTMLInputElement>(null);
  const editing = Boolean(channel);

  const patch = (part: Partial<ChannelFormState>) => setForm((current) => ({ ...current, ...part }));

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    const secretInput = secretRef.current;
    const tokenInput = tokenRef.current;
    const channelSecret = secretInput?.value ?? '';
    const channelAccessToken = tokenInput?.value ?? '';
    if (secretInput) secretInput.value = '';
    if (tokenInput) tokenInput.value = '';

    const name = form.name.trim();
    if (!name) {
      setValidation('Name this LINE OA channel.');
      return;
    }
    if (form.routingMode === 'dedicated' && !form.agentId) {
      setValidation('Dedicated routing needs one bound droplet.');
      return;
    }
    if (parseListInput(form.ownerUserIds).length === 0) {
      setValidation('Add at least one owner LINE user ID.');
      return;
    }
    if (!editing && (!channelSecret || !channelAccessToken)) {
      setValidation('A new LINE OA channel needs both write-only secrets. They were cleared locally and must be pasted again.');
      return;
    }
    setValidation(null);
    const botUserId = form.botUserId.trim();
    const botDisplayName = form.botDisplayName.trim();
    const shared = {
      name,
      routing_mode: form.routingMode,
      mention_aliases: parseListInput(form.mentionAliases),
      owner_user_ids: parseListInput(form.ownerUserIds),
      allowed_approver_user_ids: parseListInput(form.allowedApproverUserIds),
      allowed_group_ids: parseListInput(form.allowedGroupIds),
      approval_actor_policy: form.approvalActorPolicy,
      default_confirmation_mode: form.defaultConfirmationMode,
    };
    if (editing && channel) {
      const body: UpdateLineChannelRequest = {
        ...shared,
        agent_id: form.routingMode === 'dedicated' ? form.agentId : null,
        bot_user_id: botUserId || null,
        bot_display_name: botDisplayName || null,
      };
      if (channelSecret) body.channel_secret = channelSecret;
      if (channelAccessToken) body.channel_access_token = channelAccessToken;
      await onUpdate(channel.id, body);
      return;
    }
    const created = await onCreate({
      ...shared,
      ...(botUserId ? { bot_user_id: botUserId } : {}),
      ...(botDisplayName ? { bot_display_name: botDisplayName } : {}),
      ...(form.routingMode === 'dedicated' && form.agentId ? { agent_id: form.agentId } : {}),
      channel_secret: channelSecret,
      channel_access_token: channelAccessToken,
    });
    if (created) setForm(initialChannelForm(null));
  };

  return (
    <form className="inset grid min-w-0 gap-3 p-3" aria-label={editing ? `Edit LINE OA channel ${channel?.name}` : 'Add LINE OA channel'} onSubmit={(event) => void submit(event)}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h3 className="section-title">{editing ? 'Edit LINE OA channel' : 'Add LINE OA channel'}</h3>
        <span className="chip" data-tone="warn"><ShieldCheck className="size-3" /> secrets write-only</span>
      </div>
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="field-label">Channel name
          <input value={form.name} onChange={(event) => patch({ name: event.target.value })} placeholder="Team Group Hub OA" className="field" />
        </label>
        <label className="field-label">Routing mode
          <select value={form.routingMode} onChange={(event) => patch({ routingMode: event.target.value as LineRoutingMode })} className="field">
            <option value="dedicated">Dedicated: 1 Agent = 1 LINE OA</option>
            <option value="group_hub">Group Hub: 1 Group OA → N Agents</option>
          </select>
        </label>
      </div>
      {form.routingMode === 'dedicated' && (
        <label className="field-label">Bound droplet
          <select value={form.agentId} onChange={(event) => patch({ agentId: event.target.value })} className="field">
            <option value="">Choose a droplet…</option>
            {state.agents.filter((agent) => !agent.hidden_at).map((agent) => <option key={agent.id} value={agent.id}>{agent.name} — {agent.role_title}</option>)}
          </select>
        </label>
      )}
      {form.routingMode === 'group_hub' && (
        <p className="rounded-xl bg-accent-soft px-3 py-2 text-[12.5px] text-ink-2">Sender mention aliases decide which droplet answers in the shared group. If nobody is mentioned, project routing and the confirmation policy decide what happens next.</p>
      )}
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="field-label">Bot user ID
          <input value={form.botUserId} onChange={(event) => patch({ botUserId: event.target.value })} placeholder="Uxxxxxxxx" className="field font-mono" />
        </label>
        <label className="field-label">Bot display name
          <input value={form.botDisplayName} onChange={(event) => patch({ botDisplayName: event.target.value })} placeholder="OpenSUI Hub" className="field" />
        </label>
      </div>
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="field-label">Mention aliases
          <input value={form.mentionAliases} onChange={(event) => patch({ mentionAliases: event.target.value })} placeholder="@mizu, @agent1" className="field" />
        </label>
        <label className="field-label">Allowed group IDs
          <input aria-label="Allowed group IDs" value={form.allowedGroupIds} onChange={(event) => patch({ allowedGroupIds: event.target.value })} placeholder="Cgroup1, Cgroup2" className="field font-mono" />
          <span className="mt-1 block text-[11.5px] leading-snug font-normal text-ink-3">Leave empty to allow any group that invites this bot. Approval buttons still stay Owner/Allowed Approvers Only by default.</span>
        </label>
      </div>
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="field-label">Owner LINE user IDs
          <input value={form.ownerUserIds} onChange={(event) => patch({ ownerUserIds: event.target.value })} placeholder="Uowner1, Uowner2" className="field font-mono" />
        </label>
        <label className="field-label">Allowed approver user IDs
          <input value={form.allowedApproverUserIds} onChange={(event) => patch({ allowedApproverUserIds: event.target.value })} placeholder="Uapprover1, Uapprover2" className="field font-mono" />
        </label>
      </div>
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="field-label">Approval actor policy
          <select value={form.approvalActorPolicy} onChange={(event) => patch({ approvalActorPolicy: event.target.value as LineApprovalActorPolicy })} className="field">
            <option value="owner_and_allowed_only">Owner & Allowed Only (Default)</option>
            <option value="requester_or_allowed">Requester or Allowed</option>
          </select>
        </label>
        <label className="field-label">Start confirmation policy
          <select value={form.defaultConfirmationMode} onChange={(event) => patch({ defaultConfirmationMode: event.target.value as LineConfirmationMode })} className="field">
            <option value="always_confirm">Always Confirm</option>
            <option value="confirm_when_unsure">Ask when unsure</option>
            <option value="auto_start">Auto-start</option>
          </select>
        </label>
      </div>
      <div className="grid gap-3 sm:grid-cols-2">
        <label className="field-label">Channel secret {editing && <span className="text-[10.5px] text-ink-3">leave blank to keep</span>}
          <input ref={secretRef} type="password" autoComplete="new-password" spellCheck={false} placeholder={editing ? 'Paste only to rotate' : 'Paste once — never shown again'} className="field font-mono" />
        </label>
        <label className="field-label">Channel access token {editing && <span className="text-[10.5px] text-ink-3">leave blank to keep</span>}
          <input ref={tokenRef} type="password" autoComplete="new-password" spellCheck={false} placeholder={editing ? 'Paste only to rotate' : 'Paste once — never shown again'} className="field font-mono" />
        </label>
      </div>
      <p className="hint flex items-start gap-1.5"><ShieldCheck className="mt-0.5 size-3.5 shrink-0" /> Both secrets go straight to the daemon vault. This form clears them before the request leaves the browser and never renders them back.</p>
      {validation && <p role="alert" className="rounded-xl bg-warn-soft px-3 py-2 text-[13px] font-medium text-warn">{validation}</p>}
      <div className="flex flex-wrap items-center justify-end gap-2">
        {editing && channel && (
          <button
            type="button"
            disabled={busy}
            onClick={() => {
              if (window.confirm(`Delete LINE OA channel “${channel.name}”? Groups and recorded history stay in the control-plane audit.`)) void onDelete(channel.id);
            }}
            className="outline-button min-h-11 mr-auto"
            data-tone="bad"
          >
            <Trash2 className="size-4" /> Delete channel
          </button>
        )}
        <button type="submit" disabled={busy} className="cute-button min-h-11"><Save className="size-4" /> {busy ? 'Saving…' : editing ? 'Save channel' : 'Create channel'}</button>
      </div>
      {state.connectionMode === 'demo' && <p className="hint">Demo mode stores only the fact that a secret was provided, never the text.</p>}
    </form>
  );
}

function ChannelSummary({
  channel,
  selected,
  onEdit,
}: {
  channel: LineChannelRecord;
  selected: boolean;
  onEdit: () => void;
}) {
  const { state, notify } = useWorkspace();
  const agent = state.agents.find((item) => item.id === channel.agent_id);
  const copyWebhook = async () => {
    const url = webhookUrl(channel);
    const copied = await copyText(url);
    notify(copied ? 'Webhook path copied. Prefix it with your public HTTPS tunnel or reverse-proxy origin before pasting it into LINE.' : 'Could not copy the webhook URL.', copied ? 'success' : 'error');
  };
  return (
    <article className={cx('card min-w-0 p-3', selected && 'border-accent-line bg-accent-soft/25')} aria-label={`LINE OA channel ${channel.name}`}>
      <div className="flex min-w-0 items-start gap-2">
        <span className="chip grid size-9 shrink-0 place-items-center rounded-[10px]! p-0!" data-tone={channel.routing_mode === 'group_hub' ? 'iris' : 'accent'}>
          {channel.routing_mode === 'group_hub' ? <Webhook className="size-4" /> : <Bot className="size-4" />}
        </span>
        <div className="min-w-0 flex-1">
          <h3 className="truncate text-[13.5px] font-semibold text-ink">{channel.name}</h3>
          <p className="mt-0.5 truncate text-[11.5px] text-ink-3">{routingModeLabel(channel.routing_mode)}</p>
        </div>
        <button type="button" onClick={onEdit} className="outline-button h-8 px-2.5 max-md:min-h-11">Edit</button>
      </div>
      <div className="mt-2 flex flex-wrap gap-1.5">
        {agent && <span className="chip" data-tone="accent"><span className="size-2 rounded-full" style={{ background: agent.droplet_config.accent_color }} />{agent.name}</span>}
        <span className="chip" data-tone="warn">{actorPolicyLabel(channel.approval_actor_policy)}</span>
        <span className="chip" data-tone={confirmationModeTone(channel.default_confirmation_mode)}>{confirmationModeLabel(channel.default_confirmation_mode)}</span>
      </div>
      <div className="mt-2 flex flex-wrap gap-1.5">
        {channel.mention_aliases.map((alias) => <span key={alias} className="chip">{alias}</span>)}
      </div>
      <div className="mt-2 flex flex-wrap gap-1.5">
        <VaultBadge stored={lineSecretStored(channel, 'secret')} label="Vault secret" />
        <VaultBadge stored={lineSecretStored(channel, 'token')} label="Vault token" />
      </div>
      <div className="mt-3 flex flex-wrap items-center gap-2">
        <code className="min-w-0 flex-1 truncate rounded-lg bg-sunken px-2 py-1 font-mono text-[11px] text-ink-3">{webhookUrl(channel)}</code>
        <button type="button" onClick={() => void copyWebhook()} className="outline-button h-8 px-2.5 max-md:min-h-11"><Copy className="size-3.5" /> Copy webhook URL</button>
      </div>
      <p className="hint mt-1.5">LINE requires a public HTTPS URL in production. Prefix this daemon path with your HTTPS tunnel or reverse-proxy origin before pasting it into the LINE console.</p>
    </article>
  );
}

function GroupTranscript({
  group,
  searchMessages,
}: {
  group: ExternalChatGroupRecord;
  searchMessages: (groupId: string, q?: string, limit?: number) => Promise<ExternalChatMessageRecord[]>;
}) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  const [messages, setMessages] = useState<ExternalChatMessageRecord[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = async (q = query) => {
    setLoading(true);
    try {
      setMessages(await searchMessages(group.id, q, 30));
      setError(null);
    } catch (loadError) {
      setError(loadError instanceof Error ? loadError.message : 'Transcript search failed');
    } finally {
      setLoading(false);
    }
  };

  const toggle = () => {
    const next = !open;
    setOpen(next);
    if (next) void load('');
  };

  return (
    <div className="mt-3 border-t border-line pt-3">
      <button type="button" onClick={toggle} aria-expanded={open} className="ghost-button -ml-2 min-h-11 px-2 text-accent!">
        {open ? <ChevronUp className="size-4" /> : <ChevronDown className="size-4" />} Inspect shared transcript
      </button>
      {open && (
        <div className="inset mt-1 p-2.5">
          <form className="flex gap-2" onSubmit={(event) => {
            event.preventDefault();
            void load(query);
          }}>
            <label className="sr-only" htmlFor={`group-search-${group.id}`}>Search shared group messages</label>
            <input id={`group-search-${group.id}`} value={query} onChange={(event) => setQuery(event.target.value)} placeholder="Search recorded group history…" className="field min-w-0 flex-1" />
            <button type="submit" className="outline-button min-h-11"><Search className="size-4" /> Search</button>
          </form>
          {loading && <p className="hint mt-2">Searching the deduplicated transcript…</p>}
          {error && <p role="alert" className="mt-2 rounded-xl bg-bad-soft px-3 py-2 text-[13px] text-bad">{error}</p>}
          {!loading && !error && (
            <ol className="mt-2 grid gap-2" aria-label={`Transcript for ${group.title}`}>
              {messages.map((message) => (
                <li key={message.id} className="card p-2.5">
                  <div className="flex flex-wrap items-center gap-2 text-[11px] text-ink-3">
                    <span className="font-semibold text-ink-2">{message.sender_display_name ?? message.sender_external_id ?? 'LINE member'}</span>
                    <span>{timeAgo(message.created_at)}</span>
                    {(message.mentions ?? []).length > 0 && <span className="chip" data-tone="accent">mentions {(message.mentions ?? []).length}</span>}
                  </div>
                  <p className="mt-1 text-[13px] whitespace-pre-wrap break-words text-ink">{message.content_text}</p>
                </li>
              ))}
              {messages.length === 0 && <li className="hint px-1 py-3">No recorded messages match this search.</li>}
            </ol>
          )}
        </div>
      )}
    </div>
  );
}

function GroupHistoryCard({
  group,
  projects,
  busy,
  onUpdate,
  searchMessages,
}: {
  group: ExternalChatGroupRecord;
  projects: ProjectSummary[];
  busy: boolean;
  onUpdate: (groupId: string, patch: UpdateExternalChatGroupRequest) => Promise<unknown>;
  searchMessages: (groupId: string, q?: string, limit?: number) => Promise<ExternalChatMessageRecord[]>;
}) {
  const { state } = useWorkspace();
  const [retention, setRetention] = useState(String(group.retention_days));
  useEffect(() => setRetention(String(group.retention_days)), [group.id, group.retention_days]);
  const visibleAgents = state.agents.filter((agent) => !agent.hidden_at);
  const toggleAgent = (agentId: string, checked: boolean) => {
    const next = checked
      ? Array.from(new Set([...group.allowed_agent_ids, agentId]))
      : group.allowed_agent_ids.filter((id) => id !== agentId);
    void onUpdate(group.id, { allowed_agent_ids: next });
  };
  const saveRetention = () => {
    const days = Number.parseInt(retention, 10);
    if (Number.isFinite(days) && days >= 1 && days !== group.retention_days) void onUpdate(group.id, { retention_days: days });
    else setRetention(String(group.retention_days));
  };
  return (
    <article className="card min-w-0 p-3" aria-label={`Shared LINE group ${group.title}`}>
      <div className="flex min-w-0 flex-wrap items-start gap-2">
        <span className="chip grid size-9 shrink-0 place-items-center rounded-[10px]! p-0!" data-tone="iris"><History className="size-4" /></span>
        <div className="min-w-0 flex-1">
          <h3 className="truncate text-[13.5px] font-semibold text-ink">{group.title}</h3>
          <p className="truncate font-mono text-[11px] text-ink-3">{group.external_group_id}</p>
        </div>
        <span className="chip">{groupDeduplicatedMessageCount(group)} deduplicated messages</span>
      </div>
      <div className="mt-3 grid gap-3 lg:grid-cols-[minmax(0,1fr)_150px_130px]">
        <label className="field-label">Default project
          <select value={group.default_project_id ?? ''} disabled={busy} onChange={(event) => void onUpdate(group.id, { default_project_id: event.target.value || null })} className="field" aria-label={`Default project for ${group.title}`}>
            <option value="">No default project</option>
            {projects.map((project) => <option key={project.id} value={project.id}>{project.name}</option>)}
          </select>
        </label>
        <label className="field-label">Multi-project group
          <span className="chip min-h-9 justify-center" data-tone={group.multi_project ? 'iris' : undefined}>
            <input type="checkbox" checked={group.multi_project} disabled={busy} onChange={(event) => void onUpdate(group.id, { multi_project: event.target.checked })} aria-label={`Multi-project group ${group.title}`} className="size-4 accent-[var(--accent)]" />
            {group.multi_project ? 'Enabled' : 'Disabled'}
          </span>
        </label>
        <label className="field-label">Retention days
          <input type="number" min={1} value={retention} disabled={busy} onChange={(event) => setRetention(event.target.value)} onBlur={saveRetention} onKeyDown={(event) => {
            if (event.key === 'Enter') {
              event.preventDefault();
              saveRetention();
            }
          }} aria-label={`Retention days for ${group.title}`} className="field" />
        </label>
      </div>
      <fieldset className="mt-3">
        <legend className="eyebrow">Agents allowed to read shared history</legend>
        <div className="mt-2 flex flex-wrap gap-2">
          {visibleAgents.map((agent) => {
            const checked = group.allowed_agent_ids.includes(agent.id);
            return (
              <label key={agent.id} className={cx('chip min-h-9', checked && 'border-transparent text-ink')} style={checked ? { background: `${agent.droplet_config.accent_color}18`, borderColor: `${agent.droplet_config.accent_color}55` } : undefined}>
                <input type="checkbox" checked={checked} disabled={busy} onChange={(event) => toggleAgent(agent.id, event.target.checked)} aria-label={`Allow ${agent.name} history access in ${group.title}`} className="size-3.5 accent-[var(--accent)]" />
                {agent.name}
              </label>
            );
          })}
          {visibleAgents.length === 0 && <span className="hint">No droplets are available.</span>}
        </div>
      </fieldset>
      <GroupTranscript group={group} searchMessages={searchMessages} />
    </article>
  );
}

export function LineChannelsCard() {
  const controller = useLineChannelsData();
  const [editingId, setEditingId] = useState<string | null>(null);
  const editing = controller.channels.find((channel) => channel.id === editingId) ?? null;
  const sortedChannels = useMemo(() => [...controller.channels].sort((a, b) => a.created_at.localeCompare(b.created_at)), [controller.channels]);

  useEffect(() => {
    if (editingId && !controller.channels.some((channel) => channel.id === editingId)) setEditingId(null);
  }, [controller.channels, editingId]);

  return (
    <section id="line-oa-channels" className="card scroll-mt-4 p-4" aria-labelledby="line-oa-title">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 id="line-oa-title" className="section-title flex items-center gap-2"><Webhook className="size-4 text-ink-3" /> LINE OA multi-agent channels</h2>
          <p className="hint mt-1 max-w-2xl">Dedicated one-droplet bots or a shared group hub that routes mentions to many droplets — with write-only vault secrets and human confirmation policies.</p>
        </div>
        <button type="button" onClick={() => setEditingId(null)} className="outline-button min-h-11"><Plus className="size-4" /> New channel</button>
      </div>

      {controller.error && <p role="alert" className="panel-error mt-3 px-3 py-2 text-[13px] text-ink">Some LINE channel data could not be loaded. {controller.error}</p>}
      {controller.unsupported && <p className="inset mt-3 p-3 text-[13px] text-ink-2">This daemon does not expose the LINE OA channels API yet. No demo channels are shown in live mode.</p>}
      {controller.loading && <p className="inset mt-3 p-3 text-[13px] text-ink-2">Loading LINE OA channels…</p>}

      <div className="mt-4 grid min-w-0 items-start gap-4 xl:grid-cols-[390px_minmax(0,1fr)]">
        <div className="grid min-w-0 gap-3" aria-label="Configured LINE OA channels">
          {sortedChannels.map((channel) => (
            <ChannelSummary key={channel.id} channel={channel} selected={editingId === channel.id} onEdit={() => setEditingId(channel.id)} />
          ))}
          {sortedChannels.length === 0 && !controller.loading && <p className="inset p-3 text-[13px] text-ink-2">No LINE OA channels yet. Add a dedicated bot or a group hub on the right.</p>}
        </div>
        <ChannelEditor
          key={editing?.id ?? 'new'}
          channel={editing}
          busy={Boolean(controller.busy['line-channel:create'] || (editing && controller.busy[`line-channel:${editing.id}`]))}
          onCreate={controller.createChannel}
          onUpdate={controller.updateChannel}
          onDelete={controller.deleteChannel}
        />
      </div>

      <div className="mt-5 border-t border-line pt-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div>
            <h3 className="section-title flex items-center gap-2"><History className="size-4 text-ink-3" /> Shared group chat history manager</h3>
            <p className="hint mt-1">Choose which project each group belongs to, which droplets may read its deduplicated transcript, and how long history is retained.</p>
          </div>
          <span className="chip">{controller.groups.length} groups</span>
        </div>
        <div className="mt-3 grid min-w-0 gap-3">
          {controller.groups.map((group) => (
            <GroupHistoryCard key={group.id} group={group} projects={controller.projects} busy={Boolean(controller.busy[`line-group:${group.id}`])} onUpdate={controller.updateGroup} searchMessages={controller.searchGroupMessages} />
          ))}
          {controller.groups.length === 0 && !controller.loading && <p className="inset p-3 text-[13px] text-ink-2">No external groups have been observed yet. Once LINE webhooks arrive, their deduplicated history controls appear here.</p>}
        </div>
      </div>
    </section>
  );
}

import { useCallback, useEffect, useRef, useState } from 'react';
import {
  createDemoExternalChatGroups,
  createDemoExternalChatMessages,
  createDemoLineChannels,
  createDemoProjects,
} from '../../lib/demo-data';
import { api, ApiError } from '../../lib/api';
import { isoNow, uid } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type {
  CreateLineChannelRequest,
  ExternalChatGroupRecord,
  ExternalChatMessageRecord,
  LineChannelRecord,
  ProjectSummary,
  UpdateExternalChatGroupRequest,
  UpdateLineChannelRequest,
} from '../../types/protocol';

function describe(error: unknown): string {
  return error instanceof Error && error.message ? error.message : 'LINE channel request failed';
}

function missing(error: unknown): boolean {
  return error instanceof ApiError && error.status === 404;
}

function describeMutation(error: unknown): string {
  if (error instanceof ApiError) {
    if (error.status === 400 || error.status === 422) return 'The daemon rejected those channel settings. Check required fields and LINE IDs; secret-bearing error details are not echoed.';
    if (error.status === 401 || error.status === 403) return 'The daemon refused this channel change. Check the current permission ceiling.';
    if (error.status === 404) return 'That channel or shared group is no longer available. Refresh the channel list.';
    if (error.status === 409) return 'That channel change conflicts with the daemon’s current state. Refresh and try again.';
  }
  return describe(error);
}

function scrubChannelSecrets(channel: LineChannelRecord): LineChannelRecord {
  const scrubbed = { ...channel } as LineChannelRecord & { channel_secret?: string; channel_access_token?: string };
  delete scrubbed.channel_secret;
  delete scrubbed.channel_access_token;
  return scrubbed;
}

export function useLineChannelsData() {
  const { state, notify } = useWorkspace();
  const [channels, setChannels] = useState<LineChannelRecord[]>([]);
  const [groups, setGroups] = useState<ExternalChatGroupRecord[]>([]);
  const [projects, setProjects] = useState<ProjectSummary[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [unsupported, setUnsupported] = useState(false);
  const [busy, setBusy] = useState<Record<string, boolean>>({});
  const busyRef = useRef(new Set<string>());
  const demoSeededRef = useRef(false);
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const markBusy = useCallback((key: string, value: boolean) => {
    if (value) busyRef.current.add(key);
    else busyRef.current.delete(key);
    setBusy((current) => ({ ...current, [key]: value }));
  }, []);

  const load = useCallback(async () => {
    if (state.connectionMode === 'connecting' || state.connectionMode === 'locked') return;
    if (state.connectionMode === 'demo') {
      if (!demoSeededRef.current) {
        demoSeededRef.current = true;
        setChannels(createDemoLineChannels());
        setGroups(createDemoExternalChatGroups());
        setProjects(createDemoProjects());
      }
      setError(null);
      setUnsupported(false);
      return;
    }

    setLoading(true);
    const [channelsResult, groupsResult, projectsResult] = await Promise.allSettled([
      api.listLineChannels(),
      api.listExternalChatGroups(),
      api.listProjects(),
    ]);
    if (!mountedRef.current) return;
    const errors: string[] = [];
    const channelsMissing = channelsResult.status === 'rejected' && missing(channelsResult.reason);
    if (channelsResult.status === 'fulfilled') setChannels((channelsResult.value.channels ?? []).map(scrubChannelSecrets));
    else if (!channelsMissing) errors.push(describe(channelsResult.reason));
    if (groupsResult.status === 'fulfilled') setGroups(groupsResult.value.groups ?? []);
    else if (missing(groupsResult.reason)) {
      if (!channelsMissing) errors.push('Shared group history is not available on this daemon.');
    } else errors.push(describe(groupsResult.reason));
    if (projectsResult.status === 'fulfilled') setProjects(projectsResult.value.projects ?? []);
    else if (missing(projectsResult.reason)) {
      if (!channelsMissing) errors.push('Team projects are not available on this daemon.');
    } else errors.push(describe(projectsResult.reason));
    setUnsupported(channelsMissing);
    setError(errors.join(' · ') || null);
    setLoading(false);
  }, [state.connectionMode]);

  useEffect(() => {
    void load();
  }, [load]);

  const runMutation = useCallback(async <T,>(key: string, success: string, task: () => Promise<T>): Promise<T | null> => {
    if (busyRef.current.has(key)) return null;
    markBusy(key, true);
    try {
      const result = await task();
      notify(success, 'success');
      return result;
    } catch (error) {
      notify(`LINE channel change failed: ${describeMutation(error)}`, 'error');
      return null;
    } finally {
      markBusy(key, false);
    }
  }, [markBusy, notify]);

  const createChannel = useCallback(async (input: CreateLineChannelRequest): Promise<LineChannelRecord | null> =>
    runMutation('line-channel:create', `LINE OA channel “${input.name}” saved.`, async () => {
      if (state.connectionMode === 'live') {
        const reply = await api.createLineChannel(input);
        const channel = scrubChannelSecrets(reply.channel);
        setChannels((current) => [channel, ...current.filter((item) => item.id !== channel.id)]);
        return channel;
      }
      const now = isoNow();
      const id = uid('line_chan');
      return {
        id,
        name: input.name,
        routing_mode: input.routing_mode,
        agent_id: input.agent_id ?? null,
        bot_user_id: input.bot_user_id ?? null,
        bot_display_name: input.bot_display_name ?? null,
        mention_aliases: input.mention_aliases,
        owner_user_ids: input.owner_user_ids,
        allowed_approver_user_ids: input.allowed_approver_user_ids,
        allowed_group_ids: input.allowed_group_ids,
        approval_actor_policy: input.approval_actor_policy,
        default_confirmation_mode: input.default_confirmation_mode,
        has_channel_secret: Boolean(input.channel_secret),
        has_access_token: Boolean(input.channel_access_token),
        enabled: true,
        webhook_path: `/webhooks/line/${id}`,
        created_at: now,
        updated_at: now,
      } satisfies LineChannelRecord;
    }).then((channel) => {
      if (channel && state.connectionMode !== 'live') setChannels((current) => [channel, ...current]);
      return channel;
    }), [runMutation, state.connectionMode]);

  const updateChannel = useCallback(async (channelId: string, input: UpdateLineChannelRequest): Promise<LineChannelRecord | null> =>
    runMutation(`line-channel:${channelId}`, `LINE OA channel “${input.name ?? channelId}” updated.`, async () => {
      if (state.connectionMode === 'live') {
        const reply = await api.updateLineChannel(channelId, input);
        const updatedChannel = scrubChannelSecrets(reply.channel);
        setChannels((current) => current.map((channel) => channel.id === channelId ? updatedChannel : channel));
        return updatedChannel;
      }
      const existing = channels.find((channel) => channel.id === channelId);
      if (!existing) throw new Error('Channel is no longer available');
      const {
        channel_secret: _secret,
        channel_access_token: _token,
        ...safe
      } = input;
      const updated: LineChannelRecord = {
        ...existing,
        ...safe,
        has_channel_secret: existing.has_channel_secret || Boolean(input.channel_secret),
        has_access_token: existing.has_access_token || Boolean(input.channel_access_token),
        updated_at: isoNow(),
      };
      setChannels((current) => current.map((channel) => channel.id === channelId ? updated : channel));
      return updated;
    }), [channels, runMutation, state.connectionMode]);

  const deleteChannel = useCallback(async (channelId: string): Promise<boolean> => {
    const result = await runMutation(`line-channel:${channelId}:delete`, 'LINE OA channel deleted.', async () => {
      if (state.connectionMode === 'live') await api.deleteLineChannel(channelId);
      setChannels((current) => current.filter((channel) => channel.id !== channelId));
      return true;
    });
    return result === true;
  }, [runMutation, state.connectionMode]);

  const updateGroup = useCallback(async (groupId: string, input: UpdateExternalChatGroupRequest): Promise<ExternalChatGroupRecord | null> =>
    runMutation(`line-group:${groupId}`, 'Shared group history settings saved.', async () => {
      if (state.connectionMode === 'live') {
        const reply = await api.updateExternalChatGroup(groupId, input);
        setGroups((current) => current.map((group) => group.id === groupId ? reply.group : group));
        return reply.group;
      }
      const existing = groups.find((group) => group.id === groupId);
      if (!existing) throw new Error('Group is no longer available');
      const updated: ExternalChatGroupRecord = { ...existing, ...input, updated_at: isoNow() };
      setGroups((current) => current.map((group) => group.id === groupId ? updated : group));
      return updated;
    }), [groups, runMutation, state.connectionMode]);

  const searchGroupMessages = useCallback(async (groupId: string, q = '', limit = 30): Promise<ExternalChatMessageRecord[]> => {
    if (state.connectionMode === 'live') {
      const reply = await api.listExternalChatGroupMessages(groupId, { q, limit });
      return reply.messages ?? [];
    }
    const needle = q.trim().toLowerCase();
    return createDemoExternalChatMessages()
      .filter((message) => message.group_id === groupId)
      .filter((message) => !needle || `${message.sender_display_name ?? ''} ${message.content_text}`.toLowerCase().includes(needle))
      .slice(0, limit);
  }, [state.connectionMode]);

  return {
    channels,
    groups,
    projects,
    loading,
    error,
    unsupported,
    busy,
    reload: load,
    createChannel,
    updateChannel,
    deleteChannel,
    updateGroup,
    searchGroupMessages,
  };
}

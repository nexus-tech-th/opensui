import React, { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react';
import {
  DEMO_AGENTS,
  DEMO_ATTENTION,
  DEMO_MESSAGES_BY_THREAD,
  DEMO_MISSIONS,
  DEMO_QUOTAS,
  DEMO_THREADS,
  DEMO_WORKERS_BY_THREAD,
} from '../data/demoData';
import {
  checkDaemonHealth,
  clearDaemonCredentials,
  fetchAgents,
  fetchAttention,
  fetchThreadMessages,
  fetchThreads,
  loadDaemonCredentials,
  normalizeDaemonUrl,
  parsePairingPayload,
  postResolveAttention,
  postThreadMessage,
  saveDaemonCredentials,
} from '../lib/opensuiClient';
import type {
  AttentionItem,
  ChatMessage,
  ConnectionSettings,
  DelegatedWorker,
  DropletVisual,
  MessageMode,
  MissionItem,
  MobileAgent,
  MobileThread,
  OpenSuiContextValue,
  ProviderQuota,
  ThemeMode,
} from '../types';

const OpenSuiContext = createContext<OpenSuiContextValue | null>(null);

function formatClockLabel(): string {
  const now = new Date();
  const hours = String(now.getHours()).padStart(2, '0');
  const minutes = String(now.getMinutes()).padStart(2, '0');
  return `${hours}:${minutes}`;
}

export function OpenSuiProvider({
  children,
}: {
  children: React.ReactNode;
}): React.JSX.Element {
  const [themeMode, setThemeMode] = useState<ThemeMode>('day');
  const [connection, setConnection] = useState<ConnectionSettings>({
    mode: 'demo',
    daemonUrl: '',
    hasToken: false,
    reachable: false,
  });
  const [agents, setAgents] = useState<MobileAgent[]>(DEMO_AGENTS);
  const [threads, setThreads] = useState<MobileThread[]>(DEMO_THREADS);
  const [messagesByThread, setMessagesByThread] =
    useState<Record<string, ChatMessage[]>>(DEMO_MESSAGES_BY_THREAD);
  const [workersByThread, setWorkersByThread] =
    useState<Record<string, DelegatedWorker[]>>(DEMO_WORKERS_BY_THREAD);
  const [attention, setAttention] = useState<AttentionItem[]>(DEMO_ATTENTION);
  const [missions] = useState<MissionItem[]>(DEMO_MISSIONS);
  const [quotas] = useState<ProviderQuota[]>(DEMO_QUOTAS);
  const [refreshing, setRefreshing] = useState<boolean>(false);

  // Keep bearer token out of React state so it is never serialized into devtools or snapshots.
  const tokenRef = useRef<string>('');
  const connectionRef = useRef<ConnectionSettings>(connection);
  connectionRef.current = connection;

  const pullLiveSnapshot = useCallback(async (daemonUrl: string, token: string): Promise<{
    ok: boolean;
    message: string;
    version?: string;
  }> => {
    const health = await checkDaemonHealth(daemonUrl, token);
    if (!health.ok) {
      setConnection((prev) => ({
        ...prev,
        mode: 'live',
        daemonUrl,
        hasToken: token.trim().length > 0,
        reachable: false,
        lastCheckedLabel: formatClockLabel(),
        errorNote: health.error ?? 'Daemon is unreachable.',
      }));
      return { ok: false, message: health.error ?? 'Daemon is unreachable.' };
    }

    const [agentsRes, threadsRes, attentionRes] = await Promise.allSettled([
      fetchAgents(daemonUrl, token),
      fetchThreads(daemonUrl, token),
      fetchAttention(daemonUrl, token),
    ]);

    const errors: string[] = [];

    if (agentsRes.status === 'fulfilled') {
      if (agentsRes.value.length > 0) {
        setAgents(agentsRes.value);
      }
    } else {
      errors.push('agents');
    }

    let loadedThreads: MobileThread[] = [];
    if (threadsRes.status === 'fulfilled') {
      loadedThreads = threadsRes.value;
      if (loadedThreads.length > 0) {
        setThreads(loadedThreads);
      }
    } else {
      errors.push('threads');
    }

    if (attentionRes.status === 'fulfilled') {
      setAttention(attentionRes.value);
    } else {
      errors.push('attention');
    }

    if (loadedThreads.length > 0) {
      const messageResults = await Promise.allSettled(
        loadedThreads.map(async (thread) => ({
          threadId: thread.id,
          messages: await fetchThreadMessages(daemonUrl, token, thread.id),
        })),
      );

      setMessagesByThread((prev) => {
        const next: Record<string, ChatMessage[]> = { ...prev };
        for (const result of messageResults) {
          if (result.status === 'fulfilled') {
            next[result.value.threadId] = result.value.messages;
          }
        }
        return next;
      });
    }

    setConnection({
      mode: 'live',
      daemonUrl,
      hasToken: token.trim().length > 0,
      daemonVersion: health.version,
      reachable: true,
      lastCheckedLabel: formatClockLabel(),
      errorNote:
        errors.length > 0 ? `Connected, but failed to sync: ${errors.join(', ')}.` : undefined,
    });

    return {
      ok: true,
      version: health.version,
      message: health.version
        ? `Connected to OpenSUI daemon v${health.version}.`
        : 'Connected to OpenSUI daemon.',
    };
  }, []);

  useEffect(() => {
    let active = true;
    void (async () => {
      const saved = await loadDaemonCredentials();
      if (!active || !saved.daemonUrl || !saved.token) return;
      const normalized = normalizeDaemonUrl(saved.daemonUrl);
      if (!normalized.ok) return;

      tokenRef.current = saved.token;
      setConnection({
        mode: 'live',
        daemonUrl: normalized.value,
        hasToken: true,
        reachable: false,
      });
      await pullLiveSnapshot(normalized.value, saved.token);
    })();
    return () => {
      active = false;
    };
  }, [pullLiveSnapshot]);

  const refreshAll = useCallback(async (): Promise<void> => {
    setRefreshing(true);
    try {
      const current = connectionRef.current;
      if (current.mode === 'live' && current.daemonUrl && tokenRef.current) {
        await pullLiveSnapshot(current.daemonUrl, tokenRef.current);
      } else {
        await new Promise<void>((resolve) => {
          setTimeout(resolve, 350);
        });
        setConnection((prev) => ({
          ...prev,
          lastCheckedLabel: formatClockLabel(),
        }));
      }
    } finally {
      setRefreshing(false);
    }
  }, [pullLiveSnapshot]);

  const sendMessage = useCallback(
    async (threadId: string, content: string, mode: MessageMode): Promise<void> => {
      const trimmed = content.trim();
      if (!trimmed) return;

      const userMessage: ChatMessage = {
        id: `local-user-${Date.now()}`,
        threadId,
        sender: 'user',
        senderName: 'You',
        createdAtLabel: formatClockLabel(),
        content: trimmed,
      };

      setMessagesByThread((prev) => ({
        ...prev,
        [threadId]: [...(prev[threadId] ?? []), userMessage],
      }));

      const current = connectionRef.current;
      if (current.mode === 'live' && current.daemonUrl && tokenRef.current) {
        try {
          const serverMsg = await postThreadMessage(
            current.daemonUrl,
            tokenRef.current,
            threadId,
            trimmed,
            mode,
          );
          if (serverMsg) {
            setMessagesByThread((prev) => ({
              ...prev,
              [threadId]: [...(prev[threadId] ?? []), serverMsg],
            }));
          }
        } catch (err) {
          const message =
            err instanceof Error ? err.message : 'Could not deliver message to daemon.';
          const systemNotice: ChatMessage = {
            id: `local-err-${Date.now()}`,
            threadId,
            sender: 'system',
            senderName: 'System',
            createdAtLabel: formatClockLabel(),
            content: `Delivery failed (${mode}): ${message}`,
          };
          setMessagesByThread((prev) => ({
            ...prev,
            [threadId]: [...(prev[threadId] ?? []), systemNotice],
          }));
        }
        return;
      }

      // Demo mode response so interactive testing feels responsive and alive.
      const thread = threads.find((t) => t.id === threadId);
      const agent = agents.find((a) => a.id === thread?.agentId);
      const reply: ChatMessage = {
        id: `demo-reply-${Date.now() + 1}`,
        threadId,
        sender: 'agent',
        senderName: agent?.name ?? 'Kori',
        accentColor: agent?.droplet.primaryColor ?? '#38BDF8',
        createdAtLabel: formatClockLabel(),
        content:
          mode === 'steer'
            ? `Steering the active run now with: "${trimmed}". I will keep the worktree sandbox intact.`
            : `Queued behind the current verification step: "${trimmed}". I will post results once tests finish.`,
        toolSummary: mode === 'steer' ? 'Demo · Steered live turn' : 'Demo · Added to turn queue',
      };

      setTimeout(() => {
        setMessagesByThread((prev) => ({
          ...prev,
          [threadId]: [...(prev[threadId] ?? []), reply],
        }));
      }, 420);
    },
    [agents, threads],
  );

  const togglePlanMode = useCallback((threadId: string): void => {
    setThreads((prev) =>
      prev.map((thread) =>
        thread.id === threadId
          ? {
              ...thread,
              interactionMode: thread.interactionMode === 'plan' ? 'default' : 'plan',
            }
          : thread,
      ),
    );
  }, []);

  const updateAgentDroplet = useCallback((agentId: string, droplet: DropletVisual): void => {
    setAgents((prev) =>
      prev.map((agent) => (agent.id === agentId ? { ...agent, droplet } : agent)),
    );
  }, []);

  const resolveAttention = useCallback(
    async (
      id: string,
      decision: 'approved' | 'rejected',
      secretValue?: string,
    ): Promise<void> => {
      const target = attention.find((item) => item.id === id);
      const targetThreadId = target?.threadId;
      const current = connectionRef.current;

      if (current.mode === 'live' && current.daemonUrl && tokenRef.current) {
        try {
          await postResolveAttention(
            current.daemonUrl,
            tokenRef.current,
            id,
            decision,
            secretValue,
          );
        } catch (err) {
          const message =
            err instanceof Error ? err.message : 'Failed to resolve item on daemon.';
          setConnection((prev) => ({
            ...prev,
            errorNote: message,
          }));
          if (targetThreadId) {
            setMessagesByThread((prev) => ({
              ...prev,
              [targetThreadId]: [
                ...(prev[targetThreadId] ?? []),
                {
                  id: `attn-err-${Date.now()}`,
                  threadId: targetThreadId,
                  sender: 'system',
                  senderName: 'System',
                  createdAtLabel: formatClockLabel(),
                  content: `Could not resolve "${target.title}": ${message}`,
                },
              ],
            }));
          }
          return;
        }
      }

      const resolution: AttentionItem['resolution'] =
        secretValue !== undefined && decision === 'approved' ? 'submitted' : decision;

      setAttention((prev) =>
        prev.map((item) =>
          item.id === id ? { ...item, resolved: true, resolution } : item,
        ),
      );

      if (target && targetThreadId) {
        const verb =
          resolution === 'submitted'
            ? 'Secret submitted securely via vault'
            : decision === 'approved'
              ? 'Approved'
              : 'Changes requested / rejected';
        const note: ChatMessage = {
          id: `attn-note-${Date.now()}`,
          threadId: targetThreadId,
          sender: 'system',
          senderName: 'System',
          createdAtLabel: formatClockLabel(),
          content: `${verb}: ${target.title}.`,
        };
        setMessagesByThread((prev) => ({
          ...prev,
          [targetThreadId]: [...(prev[targetThreadId] ?? []), note],
        }));
      }
    },
    [attention],
  );

  const connectToDaemon = useCallback(
    async (
      url: string,
      bearerToken: string,
    ): Promise<{ ok: boolean; message: string }> => {
      const normalized = normalizeDaemonUrl(url);
      if (!normalized.ok) {
        return { ok: false, message: normalized.error };
      }
      const trimmedToken = bearerToken.trim();
      if (!trimmedToken) {
        return { ok: false, message: 'Bearer token is required to pair.' };
      }

      const health = await checkDaemonHealth(normalized.value, trimmedToken);
      if (!health.ok) {
        return {
          ok: false,
          message: health.error ?? 'Could not reach OpenSUI daemon.',
        };
      }

      await saveDaemonCredentials(normalized.value, trimmedToken);
      tokenRef.current = trimmedToken;

      const snapshot = await pullLiveSnapshot(normalized.value, trimmedToken);
      return { ok: snapshot.ok, message: snapshot.message };
    },
    [pullLiveSnapshot],
  );

  const disconnectToDemo = useCallback(async (): Promise<void> => {
    await clearDaemonCredentials();
    tokenRef.current = '';
    setConnection({
      mode: 'demo',
      daemonUrl: '',
      hasToken: false,
      reachable: false,
      lastCheckedLabel: formatClockLabel(),
    });
    setAgents(DEMO_AGENTS);
    setThreads(DEMO_THREADS);
    setMessagesByThread(DEMO_MESSAGES_BY_THREAD);
    setWorkersByThread(DEMO_WORKERS_BY_THREAD);
    setAttention(DEMO_ATTENTION);
  }, []);

  const applyPairingPayload = useCallback(
    async (rawQr: string): Promise<{ ok: boolean; message: string }> => {
      const parsed = parsePairingPayload(rawQr);
      if (!parsed.ok) {
        return { ok: false, message: parsed.error };
      }
      const result = await connectToDaemon(parsed.value.daemonUrl, parsed.value.token);
      if (result.ok && parsed.value.sasCode) {
        return {
          ok: true,
          message: `${result.message} Verify SAS ${parsed.value.sasCode} on desktop.`,
        };
      }
      return result;
    },
    [connectToDaemon],
  );

  const value = useMemo<OpenSuiContextValue>(
    () => ({
      themeMode,
      setThemeMode,
      connection,
      agents,
      threads,
      messagesByThread,
      workersByThread,
      attention,
      missions,
      quotas,
      refreshing,
      refreshAll,
      sendMessage,
      togglePlanMode,
      updateAgentDroplet,
      resolveAttention,
      connectToDaemon,
      disconnectToDemo,
      applyPairingPayload,
    }),
    [
      themeMode,
      connection,
      agents,
      threads,
      messagesByThread,
      workersByThread,
      attention,
      missions,
      quotas,
      refreshing,
      refreshAll,
      sendMessage,
      togglePlanMode,
      updateAgentDroplet,
      resolveAttention,
      connectToDaemon,
      disconnectToDemo,
      applyPairingPayload,
    ],
  );

  return <OpenSuiContext.Provider value={value}>{children}</OpenSuiContext.Provider>;
}

export function useOpenSui(): OpenSuiContextValue {
  const ctx = useContext(OpenSuiContext);
  if (!ctx) {
    throw new Error('useOpenSui must be used within an OpenSuiProvider.');
  }
  return ctx;
}

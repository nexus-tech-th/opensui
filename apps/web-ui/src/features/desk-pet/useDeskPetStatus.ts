/**
 * A deliberately small data feed for the desk pet: agents, the inbox, and live events. It never
 * seeds demo data — when the daemon is away, the pet simply sleeps.
 */
import { useCallback, useEffect, useRef, useState } from 'react';
import { api, isUnauthorizedError, websocketUrl } from '../../lib/api';
import { ensureRuntimeConfig } from '../../lib/runtime-config';
import { TAURI_EVENT_AGENTS_PAUSED, useTauriEvent } from '../../lib/tauri';
import type { Agent, AttentionItem, WsServerEvent } from '../../types/protocol';
import { deriveDeskPet, type DeskPetConnection, type DeskPetPresentation } from './mood';

const LIVE_POLL_MS = 30_000;
const AWAY_POLL_MS = 6_000;
export const CELEBRATION_MS = 4_000;

interface Feed {
  connection: DeskPetConnection;
  agents: Agent[];
  attention: AttentionItem[];
  attentionUnknown: boolean;
}

const INITIAL: Feed = { connection: 'connecting', agents: [], attention: [], attentionUnknown: false };

export function applyDeskPetEvent(feed: Feed, event: WsServerEvent): Feed {
  switch (event.type) {
    case 'agent_status_changed':
      return {
        ...feed,
        agents: feed.agents.map((agent) => (agent.id === event.agent_id ? { ...agent, status: event.status } : agent)),
      };
    case 'attention_raised': {
      const others = feed.attention.filter((item) => item.id !== event.item.id);
      return { ...feed, attention: event.item.resolved_at ? others : [...others, event.item] };
    }
    case 'attention_resolved':
      return { ...feed, attention: feed.attention.filter((item) => item.id !== event.attention_id) };
    default:
      return feed;
  }
}

export function useDeskPetStatus(): DeskPetPresentation & { refresh: () => Promise<void> } {
  const [feed, setFeed] = useState<Feed>(INITIAL);
  const [celebrating, setCelebrating] = useState(false);
  const celebrationTimer = useRef<number | undefined>(undefined);
  const openBefore = useRef<number | null>(null);

  const celebrate = useCallback(() => {
    window.clearTimeout(celebrationTimer.current);
    setCelebrating(true);
    celebrationTimer.current = window.setTimeout(() => setCelebrating(false), CELEBRATION_MS);
  }, []);

  const refresh = useCallback(async () => {
    await ensureRuntimeConfig(true);
    await api.bootstrapAuthSession().catch(() => undefined);
    const [agents, attention] = await Promise.allSettled([api.listAgents(), api.listAttention()]);
    setFeed((previous) => {
      const results = [agents, attention];
      if (results.some((result) => result.status === 'rejected' && isUnauthorizedError(result.reason))) {
        return { ...INITIAL, connection: 'locked' };
      }
      if (agents.status === 'rejected') return { ...previous, connection: 'offline' };
      if (!Array.isArray(agents.value)) return { ...previous, connection: 'offline' };
      const inbox = attention.status === 'fulfilled' && Array.isArray(attention.value) ? attention.value : null;
      return {
        connection: 'live',
        agents: agents.value,
        attention: inbox ?? previous.attention,
        attentionUnknown: inbox === null,
      };
    });
  }, []);

  useEffect(() => {
    void refresh();
    return () => window.clearTimeout(celebrationTimer.current);
  }, [refresh]);

  useEffect(() => {
    const timer = window.setInterval(() => void refresh(), feed.connection === 'live' ? LIVE_POLL_MS : AWAY_POLL_MS);
    return () => window.clearInterval(timer);
  }, [feed.connection, refresh]);

  useEffect(() => {
    if (feed.connection !== 'live') return;
    let closed = false;
    let socket: WebSocket | null = null;
    let retry: number | undefined;
    let attempt = 0;
    let missedEvents = false;
    const connect = async () => {
      const config = await ensureRuntimeConfig(attempt > 0);
      await api.bootstrapAuthSession().catch(() => undefined);
      if (closed) return;
      socket = new WebSocket(websocketUrl(config));
      socket.onopen = () => {
        attempt = 0;
        if (missedEvents) {
          missedEvents = false;
          void refresh();
        }
      };
      socket.onmessage = (message) => {
        let event: WsServerEvent;
        try {
          event = JSON.parse(message.data as string) as WsServerEvent;
        } catch {
          return;
        }
        if (event.type === 'delegation_updated' && event.task.work_state === 'result_available') celebrate();
        setFeed((previous) => applyDeskPetEvent(previous, event));
      };
      socket.onclose = () => {
        if (closed) return;
        missedEvents = true;
        attempt += 1;
        retry = window.setTimeout(() => void connect(), Math.min(15_000, 1_000 * 2 ** (attempt - 1)));
      };
    };
    void connect();
    return () => {
      closed = true;
      window.clearTimeout(retry);
      socket?.close();
    };
  }, [feed.connection, refresh, celebrate]);

  // Clearing the last open request is worth a little party.
  useEffect(() => {
    if (feed.connection !== 'live' || feed.attentionUnknown) return;
    const open = feed.attention.filter((item) => !item.resolved_at).length;
    if (openBefore.current !== null && openBefore.current > 0 && open === 0) celebrate();
    openBefore.current = open;
  }, [feed, celebrate]);

  useTauriEvent(TAURI_EVENT_AGENTS_PAUSED, () => void refresh());

  return { ...deriveDeskPet({ ...feed, celebrating }), refresh };
}

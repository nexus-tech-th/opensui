import { isActiveStatus } from '../../lib/utils';
import type { Agent, AgentStatus, AttentionItem } from '../../types/protocol';

export type DeskPetConnection = 'connecting' | 'live' | 'offline' | 'locked';
export type DeskPetMood = 'connecting' | 'offline' | 'locked' | 'needs_you' | 'celebrating' | 'working' | 'paused' | 'idle';

export interface DeskPetInput {
  connection: DeskPetConnection;
  agents: Agent[];
  attention: AttentionItem[];
  /** The inbox could not be read, so "nothing needs you" would be a guess. */
  attentionUnknown?: boolean;
  celebrating: boolean;
}

export interface DeskPetPresentation {
  mood: DeskPetMood;
  /** The droplet the pet currently takes after. */
  focus: Agent | null;
  status: AgentStatus;
  attentionCount: number;
  caption: string;
}

const THINKING: AgentStatus[] = ['PLANNING', 'ROUTINE_CHECKING', 'COMPACTING', 'FAILOVER_SWITCHING'];
const WAITING_ON_YOU: AgentStatus[] = ['NEEDS_YOU', 'NEEDS_REVIEW'];

export function deriveDeskPet(input: DeskPetInput): DeskPetPresentation {
  const { connection, agents, attention, attentionUnknown = false, celebrating } = input;
  const asleep = (mood: DeskPetMood, caption: string): DeskPetPresentation => ({
    mood,
    focus: agents[0] ?? null,
    status: mood === 'connecting' ? 'ROUTINE_CHECKING' : 'PAUSED',
    attentionCount: 0,
    caption,
  });
  if (connection === 'connecting') return asleep('connecting', 'Looking for the daemon…');
  if (connection === 'offline') return asleep('offline', 'Daemon offline — napping');
  if (connection === 'locked') return asleep('locked', 'Locked — open OpenSUI to unlock');

  const open = attention.filter((item) => !item.resolved_at);
  const waiting = agents.find((agent) => WAITING_ON_YOU.includes(agent.status));
  if (open.length > 0 || waiting) {
    const focus = agents.find((agent) => agent.id === open[0]?.agent_id) ?? waiting ?? agents[0] ?? null;
    return {
      mood: 'needs_you',
      focus,
      status: 'NEEDS_YOU',
      attentionCount: open.length,
      caption: open.length > 0 ? `${open.length} need${open.length === 1 ? 's' : ''} you` : `${waiting!.name} needs you`,
    };
  }
  const worker = agents.find((agent) => isActiveStatus(agent.status) || THINKING.includes(agent.status));
  if (celebrating) {
    return { mood: 'celebrating', focus: worker ?? agents[0] ?? null, status: 'IDLE', attentionCount: 0, caption: 'Yay, nice work! ✨' };
  }
  const unsure = attentionUnknown ? ' · inbox unavailable' : '';
  if (worker) {
    return {
      mood: 'working',
      focus: worker,
      status: worker.status,
      attentionCount: 0,
      caption: `${worker.name} · ${worker.status.toLowerCase().replaceAll('_', ' ')}${unsure}`,
    };
  }
  if (agents.length > 0 && agents.every((agent) => agent.status === 'PAUSED')) {
    return { mood: 'paused', focus: agents[0], status: 'PAUSED', attentionCount: 0, caption: `Everyone’s napping${unsure}` };
  }
  return {
    mood: 'idle',
    focus: agents[0] ?? null,
    status: 'IDLE',
    attentionCount: 0,
    caption: attentionUnknown ? 'Inbox unavailable' : agents.length ? 'All quiet' : 'No droplets yet',
  };
}

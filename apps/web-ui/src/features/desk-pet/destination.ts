import type { DeskPetMood, DeskPetPresentation } from './mood';

/** Moods in which the pet cannot see the workspace, with the one word that says why it naps. */
export const AWAY_LABELS: Partial<Record<DeskPetMood, string>> = {
  connecting: 'Connecting…',
  offline: 'Offline',
  locked: 'Locked',
};

export interface DeskPetDestination {
  /** Route in the main app; empty for its home screen. */
  hash: string;
  /** The word on the peek's link. */
  action: string;
  /** The full accessible name of that link. */
  label: string;
}

/**
 * Where a click through the pet should land: the inbox while something waits on the person,
 * otherwise the chat of the droplet the pet currently takes after.
 */
export function deskPetDestination(pet: Pick<DeskPetPresentation, 'mood' | 'focus'>): DeskPetDestination {
  if (pet.mood === 'needs_you') return { hash: '#/needs-you', action: 'Review', label: 'Review in Needs You' };
  if (!AWAY_LABELS[pet.mood] && pet.focus) {
    return { hash: `#/chat/${encodeURIComponent(pet.focus.id)}`, action: 'Chat', label: `Open chat with ${pet.focus.name}` };
  }
  return { hash: '', action: 'Open', label: 'Open OpenSUI' };
}

/** The pause button's tooltip, which also explains why it is disabled. */
export function pauseHint(pet: Pick<DeskPetPresentation, 'mood' | 'focus'>): string {
  if (pet.mood === 'connecting') return 'Still connecting to the daemon';
  if (pet.mood === 'offline') return 'Daemon offline, so there is nothing to pause';
  if (pet.mood === 'locked') return 'Unlock OpenSUI to pause agents';
  if (pet.mood === 'paused') return 'Every agent is already paused';
  return pet.focus ? 'Pause all agents' : 'No agents to pause yet';
}

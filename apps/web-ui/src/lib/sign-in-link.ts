import { useSyncExternalStore } from 'react';

export type SignInLinkProblem = 'link_expired';

const CODE_PATTERN = /^[A-Za-z0-9_-]{16,256}$/;
let pendingCode: string | null = null;
// Incremented for every explicit sign-in-code teardown. A redemption carries the generation
// it started in, so a retryable failure can restore its code only if no sign-out/revoke-all
// teardown has happened since the only copy was taken.
let signInTeardownGeneration = 0;
let problem: SignInLinkProblem | null = null;
let redeemedSinceLink = false;
const listeners = new Set<() => void>();

function emit(): void {
  for (const listener of [...listeners]) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => listeners.delete(listener);
}

/**
 * Consume `#signin=` before the hash router starts. The code is memory-only; malformed links
 * become the same expired/used problem as a rejected redemption, with no code retained.
 */
export function captureSignInLink(hash: string = window.location.hash): void {
  if (!hash.startsWith('#signin=')) return;
  const value = hash.slice('#signin='.length);
  window.history.replaceState(null, '', `${window.location.pathname}${window.location.search}`);
  if (CODE_PATTERN.test(value)) {
    pendingCode = value;
    problem = null;
  } else {
    pendingCode = null;
    problem = 'link_expired';
  }
  redeemedSinceLink = false;
  emit();
}

export interface PendingSignInCodeHandle {
  code: string;
  generation: number;
}

export function takePendingSignInCode(): PendingSignInCodeHandle | null {
  const code = pendingCode;
  if (code === null) return null;
  pendingCode = null;
  return { code, generation: signInTeardownGeneration };
}

export function restorePendingSignInCode(handle: PendingSignInCodeHandle): void {
  if (handle.generation !== signInTeardownGeneration) return;
  if (!pendingCode && CODE_PATTERN.test(handle.code)) pendingCode = handle.code;
}

export function clearPendingSignInCode(): void {
  signInTeardownGeneration += 1;
  if (pendingCode === null) return;
  pendingCode = null;
  emit();
}

export function hasPendingSignInCode(): boolean {
  return pendingCode !== null;
}

export function recordSignInLinkProblem(next: SignInLinkProblem): void {
  if (problem === next) return;
  problem = next;
  emit();
}

export function clearSignInLinkProblem(): void {
  if (problem === null) return;
  problem = null;
  emit();
}

export function getSignInLinkProblem(): SignInLinkProblem | null {
  return problem;
}

export function markSignInLinkRedeemed(): void {
  redeemedSinceLink = true;
  clearSignInLinkProblem();
}

/** One-shot flag consumed by the workspace after live hydration, so the toast appears once. */
export function takeSignInLinkRedeemed(): boolean {
  const redeemed = redeemedSinceLink;
  redeemedSinceLink = false;
  return redeemed;
}

export function useSignInLinkProblem(): SignInLinkProblem | null {
  return useSyncExternalStore(subscribe, getSignInLinkProblem, () => null);
}

export function resetSignInLinkForTests(): void {
  pendingCode = null;
  signInTeardownGeneration = 0;
  problem = null;
  redeemedSinceLink = false;
  emit();
}

import { useCallback, useLayoutEffect, useRef, useState } from 'react';
import { prefersReducedMotion } from './useReducedMotion';

export const NEAR_BOTTOM_PX = 120;
/** How long our own smooth scroll may report "not at the bottom" without it counting. */
const SETTLE_MS = 700;

export function isNearBottom(element: { scrollHeight: number; scrollTop: number; clientHeight: number }): boolean {
  return element.scrollHeight - element.scrollTop - element.clientHeight <= NEAR_BOTTOM_PX;
}

interface StickInput {
  /** Switching conversations always lands at the newest message. */
  conversationKey: string;
  messageIds: string[];
  /** Changes whenever the content grows, including streamed text. */
  revision: string;
  /** Rises when the viewer sends something, which should bring them to it. */
  outgoing: number;
}

/**
 * Follows the conversation only while the reader is already at the bottom. A reader who has
 * scrolled up stays put and gets an unread count instead.
 */
export function useStickToBottom({ conversationKey, messageIds, revision, outgoing }: StickInput) {
  const ref = useRef<HTMLDivElement>(null);
  const pinned = useRef(true);
  const settlingUntil = useRef(0);
  const previous = useRef<{ key: string; ids: Set<string>; outgoing: number } | null>(null);
  const [unseen, setUnseen] = useState(0);

  const scrollToBottom = useCallback((smooth: boolean) => {
    const element = ref.current;
    pinned.current = true;
    setUnseen(0);
    if (!element) return;
    const behavior: ScrollBehavior = smooth && !prefersReducedMotion() ? 'smooth' : 'auto';
    if (behavior === 'smooth') settlingUntil.current = Date.now() + SETTLE_MS;
    if (typeof element.scrollTo === 'function') element.scrollTo({ top: element.scrollHeight, behavior });
    else element.scrollTop = element.scrollHeight;
  }, []);

  useLayoutEffect(() => {
    const before = previous.current;
    previous.current = { key: conversationKey, ids: new Set(messageIds), outgoing };
    const switched = !before || before.key !== conversationKey;
    if (switched) {
      scrollToBottom(false);
      return;
    }
    const arrived = messageIds.filter((id) => !before.ids.has(id)).length;
    // History that appears all at once is a load, not new mail.
    if (before.ids.size === 0 || outgoing > before.outgoing || pinned.current) {
      scrollToBottom(before.ids.size > 0 && arrived > 0);
    } else if (arrived > 0) {
      setUnseen((count) => count + arrived);
    }
    // `revision` stands in for the message list; the ids are read from the same render.
  }, [conversationKey, revision, outgoing, scrollToBottom]);

  const onScroll = useCallback(() => {
    const element = ref.current;
    if (!element) return;
    if (isNearBottom(element)) {
      pinned.current = true;
      setUnseen(0);
    } else if (Date.now() > settlingUntil.current) {
      pinned.current = false;
    }
  }, []);

  /** Any deliberate wheel or touch gesture ends the grace period for our own scrolling. */
  const onUserScrollIntent = useCallback(() => {
    settlingUntil.current = 0;
  }, []);

  return { ref, unseen, scrollToBottom, onScroll, onUserScrollIntent };
}

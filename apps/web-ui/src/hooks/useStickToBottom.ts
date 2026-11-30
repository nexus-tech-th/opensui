import { useCallback, useLayoutEffect, useRef, useState } from 'react';
import { prefersReducedMotion } from './useReducedMotion';

export const NEAR_BOTTOM_PX = 120;
/** How long our own smooth scroll may report "not at the bottom" without it counting. */
const SETTLE_MS = 700;
const ID_SEPARATOR = '\u001f';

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
 * scrolled up stays put, gets an unread count for new messages, and always keeps a way back down.
 */
export function useStickToBottom({ conversationKey, messageIds, revision, outgoing }: StickInput) {
  const ref = useRef<HTMLDivElement>(null);
  const pinned = useRef(true);
  const settlingUntil = useRef(0);
  const previous = useRef<{ key: string; ids: Set<string>; outgoing: number; revision: string } | null>(null);
  const [unseen, setUnseen] = useState(0);
  const [unseenActivity, setUnseenActivity] = useState(false);
  const [awayFromBottom, setAwayFromBottom] = useState(false);
  const idsKey = messageIds.join(ID_SEPARATOR);

  const scrollToBottom = useCallback((smooth: boolean) => {
    const element = ref.current;
    pinned.current = true;
    setUnseen(0);
    setUnseenActivity(false);
    setAwayFromBottom(false);
    if (!element) return;
    const behavior: ScrollBehavior = smooth && !prefersReducedMotion() ? 'smooth' : 'auto';
    if (behavior === 'smooth') settlingUntil.current = Date.now() + SETTLE_MS;
    if (typeof element.scrollTo === 'function') element.scrollTo({ top: element.scrollHeight, behavior });
    else element.scrollTop = element.scrollHeight;
  }, []);

  useLayoutEffect(() => {
    const before = previous.current;
    previous.current = { key: conversationKey, ids: new Set(messageIds), outgoing, revision };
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
      setUnseenActivity(true);
    } else if (before.revision !== revision) {
      // Streaming text does not have a sensible "message count", but it is still new activity.
      setUnseenActivity(true);
    }
    // `idsKey` stands in for the message id array, which is often rebuilt by the caller.
  }, [conversationKey, idsKey, revision, outgoing, scrollToBottom]);

  // Layout can move the bottom without any new message: the composer grows (a queued-message
  // pill appears, a draft wraps), a card expands, fonts or images settle. While the reader is
  // pinned, keep them pinned; a reader who scrolled up is never moved.
  useLayoutEffect(() => {
    const element = ref.current;
    if (!element || typeof ResizeObserver === 'undefined') return;
    const repin = () => {
      if (!pinned.current) return;
      element.scrollTop = element.scrollHeight;
    };
    const observer = new ResizeObserver(repin);
    observer.observe(element);
    for (const child of Array.from(element.children)) observer.observe(child);
    return () => observer.disconnect();
  }, [conversationKey]);

  const onScroll = useCallback(() => {
    const element = ref.current;
    if (!element) return;
    if (isNearBottom(element)) {
      pinned.current = true;
      setUnseen(0);
      setUnseenActivity(false);
      setAwayFromBottom(false);
    } else if (Date.now() > settlingUntil.current) {
      pinned.current = false;
      setAwayFromBottom(true);
    }
  }, []);

  /** Any deliberate wheel or touch gesture ends the grace period for our own scrolling. */
  const onUserScrollIntent = useCallback(() => {
    settlingUntil.current = 0;
  }, []);

  return { ref, unseen, unseenActivity, awayFromBottom, scrollToBottom, onScroll, onUserScrollIntent };
}

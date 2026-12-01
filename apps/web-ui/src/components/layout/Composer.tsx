import { useCallback, useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { ArrowUp, AtSign, AudioLines, Check, ChevronDown, CornerDownRight, ListOrdered, Mic, MicOff, RotateCcw } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { MessageMode } from '../../types/protocol';
import { useDropletOccluder } from '../sui-droplet-3d';
import { QueueDrawer } from './QueueDrawer';
import { useOrganizedThread } from './threadOrganization';
import { PlanModeToggle } from './ThreadOrganizeMenu';

interface RecognitionResultLike {
  isFinal: boolean;
  0: { transcript: string };
}

interface RecognitionEventLike {
  resultIndex: number;
  results: ArrayLike<RecognitionResultLike>;
}

interface SpeechRecognitionLike {
  lang: string;
  interimResults: boolean;
  continuous: boolean;
  onresult: ((event: RecognitionEventLike) => void) | null;
  onend: (() => void) | null;
  onerror: ((event: { error?: string }) => void) | null;
  start: () => void;
  stop: () => void;
}

type SpeechRecognitionCtor = new () => SpeechRecognitionLike;

export const VOICE_UNAVAILABLE = 'Voice drafting isn’t supported in this browser';

function speechRecognition(): SpeechRecognitionCtor | null {
  const speechWindow = window as unknown as { SpeechRecognition?: SpeechRecognitionCtor; webkitSpeechRecognition?: SpeechRecognitionCtor };
  return speechWindow.SpeechRecognition ?? speechWindow.webkitSpeechRecognition ?? null;
}

const modes: Array<{ key: MessageMode; label: string; hint: string; icon: typeof Mic }> = [
  { key: 'queue', label: 'Queue', hint: 'Waits its turn, first in first out', icon: ListOrdered },
  { key: 'steer', label: 'Steer', hint: 'Redirects the turn that is running now', icon: CornerDownRight },
  { key: 'restart', label: 'Restart', hint: 'Starts a fresh provider session', icon: RotateCcw },
];

function ModeMenu({ mode, onSelect }: { mode: MessageMode; onSelect: (mode: MessageMode) => void }) {
  const [open, setOpen] = useState(false);
  const panelRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuId = 'composer-mode-menu';
  useDismissable(open, () => setOpen(false), panelRef, triggerRef);
  useDropletOccluder(panelRef, open);
  const active = modes.find((item) => item.key === mode) ?? modes[0];

  useEffect(() => {
    if (!open) return;
    panelRef.current?.querySelector<HTMLElement>(`[data-mode="${mode}"]`)?.focus({ preventScroll: true });
  }, [open, mode]);

  const menuKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    // Menu pattern: Tab leaves the menu and closes it. The items are not tab stops, so the
    // browser's own focus move lands on the control after the trigger, never behind the panel.
    if (event.key === 'Tab') {
      setOpen(false);
      return;
    }
    const keys = ['ArrowDown', 'ArrowUp', 'Home', 'End'];
    if (!keys.includes(event.key)) return;
    const options = Array.from(panelRef.current?.querySelectorAll<HTMLElement>('[role="menuitemradio"]') ?? []);
    if (options.length === 0) return;
    event.preventDefault();
    event.stopPropagation();
    const current = options.indexOf(document.activeElement as HTMLElement);
    const next = event.key === 'Home'
      ? 0
      : event.key === 'End'
        ? options.length - 1
        : current < 0
          ? event.key === 'ArrowUp'
            ? options.length - 1
            : 0
          : (current + (event.key === 'ArrowDown' ? 1 : -1) + options.length) % options.length;
    options[next]?.focus();
  };

  const choose = (next: MessageMode) => {
    onSelect(next);
    setOpen(false);
  };

  return (
    <div className="relative shrink-0">
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen((value) => !value)}
        aria-label={`Message mode: ${active.label}`}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? menuId : undefined}
        title={active.hint}
        data-tone={mode === 'restart' ? 'warn' : mode === 'steer' ? 'accent' : undefined}
        className="chip-button h-9 shrink-0 gap-1.5 px-2.5 max-md:min-h-11"
      >
        <active.icon className="size-3.5" />
        <span>{active.label}</span>
        <ChevronDown className={cx('size-3.5 text-ink-3 transition-transform', open && 'rotate-180')} />
      </button>
      {open && (
        <div ref={panelRef} id={menuId} role="menu" aria-label="Message mode" onKeyDown={menuKeyDown} className="popover-panel absolute bottom-11 left-1/2 z-50 w-72 max-w-[calc(100vw-2rem)] -translate-x-1/2 p-1.5">
          <div className="eyebrow px-2 py-1">Send mode</div>
          {modes.map((item) => {
            const selected = item.key === mode;
            return (
              <button
                key={item.key}
                type="button"
                role="menuitemradio"
                aria-checked={selected}
                tabIndex={-1}
                data-mode={item.key}
                onClick={() => choose(item.key)}
                className={cx(
                  'ghost-button h-auto min-h-11 w-full justify-start gap-2 px-2 py-1.5 text-left text-ink',
                  selected && 'bg-accent-soft text-ink',
                )}
              >
                <item.icon className={cx('mt-0.5 size-4 shrink-0', item.key === 'restart' ? 'text-warn' : 'text-ink-3')} />
                <span className="min-w-0 flex-1">
                  <span className="block text-[13px] font-medium">{item.label}</span>
                  <span className="block text-[11px] font-normal text-ink-3">{item.hint}</span>
                </span>
                {selected && <Check className="size-4 shrink-0 text-accent" />}
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

function MentionMenu({
  onPick,
  panelRef,
  listId,
  activeIndex,
  onActiveIndex,
  onKeyDown,
}: {
  onPick: (name: string) => void;
  panelRef: React.RefObject<HTMLDivElement | null>;
  listId: string;
  activeIndex: number;
  onActiveIndex: (index: number) => void;
  onKeyDown: (event: ReactKeyboardEvent<HTMLDivElement>) => void;
}) {
  const { state } = useWorkspace();
  const listRef = useRef<HTMLDivElement>(null);
  useDropletOccluder(panelRef);
  const active = state.agents[activeIndex];
  const activeId = active ? `${listId}-option-${active.id}` : undefined;

  useEffect(() => {
    listRef.current?.focus({ preventScroll: true });
  }, []);

  useEffect(() => {
    listRef.current
      ?.querySelector<HTMLElement>(`[data-option-index="${activeIndex}"]`)
      ?.scrollIntoView?.({ block: 'nearest' });
  }, [activeIndex]);

  return (
    <div ref={panelRef} className="popover-panel absolute bottom-11 left-0 z-40 max-h-64 w-72 max-w-[calc(100vw-2rem)] overflow-y-auto p-1.5">
      <div className="eyebrow px-2 py-1">Mention a teammate</div>
      <div
        id={listId}
        role="listbox"
        aria-label="Droplet choices"
        aria-activedescendant={activeId}
        tabIndex={-1}
        ref={listRef}
        onKeyDown={onKeyDown}
        className="rounded-lg outline-none"
      >
        {state.agents.length === 0 && <div className="hint px-2 py-2">No droplets to mention yet.</div>}
        {state.agents.map((item, index) => {
          const id = `${listId}-option-${item.id}`;
          const selected = index === activeIndex;
          return (
            <button
              key={item.id}
              id={id}
              role="option"
              aria-selected={selected}
              data-option-index={index}
              type="button"
              tabIndex={-1}
              title={`@${item.name} — ${item.role_title}`}
              onMouseEnter={() => onActiveIndex(index)}
              onFocus={() => onActiveIndex(index)}
              onClick={() => onPick(item.name)}
              className={cx('ghost-button h-9 w-full justify-start gap-2 px-2 text-[13px] text-ink max-md:h-11', selected && 'bg-accent-soft text-ink')}
            >
              <span className="size-2.5 shrink-0 rounded-full" style={{ background: item.droplet_config.primary_color }} />
              <span className="min-w-0 flex-1 truncate text-left">@{item.name}</span>
              <span className="max-w-24 shrink-0 truncate pl-2 text-[11px] font-normal text-ink-3">{item.role_title}</span>
            </button>
          );
        })}
      </div>
    </div>
  );
}

export function Composer() {
  const { state, sendMessage, setThreadDraft, notify } = useWorkspace();
  const [mode, setMode] = useState<MessageMode>('queue');
  const [mentionsOpen, setMentionsOpen] = useState(false);
  const [activeMentionIndex, setActiveMentionIndex] = useState(0);
  const [listening, setListening] = useState(false);
  const recognitionRef = useRef<SpeechRecognitionLike | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const caretRef = useRef<{ start: number; end: number } | null>(null);
  const mentionPanelRef = useRef<HTMLDivElement>(null);
  const mentionTriggerRef = useRef<HTMLButtonElement>(null);
  const seenSeed = useRef(state.composerSeed?.nonce ?? 0);
  useDismissable(mentionsOpen, () => setMentionsOpen(false), mentionPanelRef, mentionTriggerRef);

  const agent = state.agents.find((item) => item.id === state.selectedAgentId);
  const selectedThread = state.threads.find((item) => item.id === state.selectedThreadId);
  const thread = useOrganizedThread(selectedThread);
  const draftThreadId = thread?.id ?? 'no-thread';
  const content = state.draftsByThread[draftThreadId] ?? '';
  const setContent = (next: string | ((current: string) => string)) => {
    const value = typeof next === 'function' ? next(state.draftsByThread[draftThreadId] ?? '') : next;
    setThreadDraft(draftThreadId, value);
  };
  const rememberCaret = (element: HTMLTextAreaElement) => {
    caretRef.current = { start: element.selectionStart ?? element.value.length, end: element.selectionEnd ?? element.value.length };
  };
  const inFlight = state.pendingSends.filter((send) => send.threadId === thread?.id && send.status === 'sending').length;
  const turnRunning = inFlight > 0 || thread?.work_state === 'working' || thread?.work_state === 'waiting_for_children';
  const voiceSupported = speechRecognition() !== null;
  const mentionListId = 'composer-mention-listbox';
  const statusId = 'composer-contextual-status';

  const resizeTextarea = useCallback(() => {
    const element = textareaRef.current;
    if (!element) return;
    element.style.height = 'auto';
    if (element.scrollHeight === 0) {
      element.style.height = '';
      element.style.overflowY = '';
      return;
    }
    const maxHeight = 144;
    element.style.height = `${Math.min(element.scrollHeight, maxHeight)}px`;
    element.style.overflowY = element.scrollHeight > maxHeight ? 'auto' : 'hidden';
  }, []);

  useLayoutEffect(() => {
    resizeTextarea();
  }, [content, resizeTextarea]);

  useEffect(() => {
    window.addEventListener('resize', resizeTextarea);
    return () => window.removeEventListener('resize', resizeTextarea);
  }, [resizeTextarea]);

  useEffect(() => () => recognitionRef.current?.stop(), []);

  useEffect(() => {
    if (mentionsOpen) setActiveMentionIndex(0);
  }, [mentionsOpen]);

  useEffect(() => {
    const seed = state.composerSeed;
    if (!seed || seed.nonce === seenSeed.current) return;
    seenSeed.current = seed.nonce;
    setContent((current) => (current.trim() ? `${current.trimEnd()}\n${seed.text}` : seed.text));
    textareaRef.current?.focus();
  }, [state.composerSeed]);

  const insertMention = (name: string) => {
    const remembered = caretRef.current;
    const start = remembered?.start ?? content.length;
    const end = remembered?.end ?? start;
    let nextCaret = start + `@${name} `.length;
    setContent((current) => {
      const before = current.slice(0, Math.min(start, current.length));
      const after = current.slice(Math.min(end, current.length));
      const completesTypedAt = before.endsWith('@');
      const leadingSpace = before.length > 0 && !/\s$/.test(before) && !completesTypedAt ? ' ' : '';
      const mention = `${completesTypedAt ? '' : '@'}${name} `;
      nextCaret = before.length + leadingSpace.length + mention.length;
      return `${before}${leadingSpace}${mention}${after.replace(/^ +/, '')}`;
    });
    setMentionsOpen(false);
    const restoreCaret = () => {
      textareaRef.current?.focus();
      textareaRef.current?.setSelectionRange(nextCaret, nextCaret);
    };
    if (typeof window.requestAnimationFrame === 'function') window.requestAnimationFrame(restoreCaret);
    else restoreCaret();
  };

  const mentionKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const count = state.agents.length;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      event.stopPropagation();
      if (count > 0) {
        const delta = event.key === 'ArrowDown' ? 1 : -1;
        setActiveMentionIndex((current) => (current + delta + count) % count);
      }
      return;
    }
    if (event.key === 'Enter' || event.key === 'Tab') {
      const active = state.agents[activeMentionIndex];
      if (active) {
        event.preventDefault();
        event.stopPropagation();
        insertMention(active.name);
      }
      return;
    }
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      setMentionsOpen(false);
      mentionTriggerRef.current?.focus();
    }
  };

  const toggleVoice = () => {
    const Ctor = speechRecognition();
    // No recogniser means no dictation: we never put words in the viewer's mouth.
    if (!Ctor) return;
    if (listening) {
      recognitionRef.current?.stop();
      setListening(false);
      return;
    }
    const base = content.trimEnd();
    const recognition = new Ctor();
    recognitionRef.current = recognition;
    recognition.lang = navigator.language || 'en-US';
    recognition.interimResults = true;
    recognition.continuous = false;
    recognition.onresult = (event) => {
      let transcript = '';
      for (let index = 0; index < event.results.length; index += 1) transcript += event.results[index][0].transcript;
      if (transcript.trim()) setContent(base ? `${base} ${transcript.trim()}` : transcript.trim());
    };
    recognition.onend = () => setListening(false);
    recognition.onerror = (event) => {
      setListening(false);
      if (event?.error && event.error !== 'aborted') notify(`Voice capture stopped: ${event.error}`, 'error');
    };
    try {
      recognition.start();
      setListening(true);
    } catch {
      notify('Voice capture could not start in this browser.', 'error');
    }
  };

  const submit = () => {
    if (!content.trim() || !thread) return;
    const text = content;
    if (listening) recognitionRef.current?.stop();
    caretRef.current = { start: 0, end: 0 };
    setContent('');
    // Not awaited: a running turn must never block the next queue or steer message.
    void sendMessage(text, mode);
  };

  const activeMode = modes.find((item) => item.key === mode) ?? modes[0];
  const voiceTitle = voiceSupported ? 'Voice-to-Draft only; nothing is sent until you press Send' : VOICE_UNAVAILABLE;
  const planMode = thread?.interaction_mode === 'plan';

  const selectMode = (nextMode: MessageMode) => {
    setMode(nextMode);
    const focusComposer = () => textareaRef.current?.focus();
    if (typeof window.requestAnimationFrame === 'function') window.requestAnimationFrame(focusComposer);
    else focusComposer();
  };

  const statusLine = mode === 'restart'
    ? activeMode.hint
    : planMode
      ? 'Plan mode — read-only planning; write and shell tools stay locked.'
      : listening
        ? 'Listening — review the voice draft before sending.'
        : inFlight > 0
          ? `${inFlight} message${inFlight === 1 ? '' : 's'} in flight — you can still queue or steer.`
          : turnRunning
            ? 'A turn is running — Queue waits; Steer redirects it.'
            : state.connectionMode === 'demo'
              ? 'Demo — messages get sample replies; nothing runs.'
              : null;

  const sendTitle = !thread
    ? 'Open a chat thread before sending'
    : !content.trim()
      ? 'Write a message before sending'
      : state.connectionMode === 'demo'
        ? 'Send a demo message (Ctrl/Cmd+Enter)'
        : `Send as ${activeMode.label} (Ctrl/Cmd+Enter)`;

  return (
    <footer className="z-20 shrink-0 px-3 pt-1 pb-2 md:px-6 md:pb-3">
      {thread && <QueueDrawer key={thread.id} threadId={thread.id} />}
      <div className="composer-shell card relative mx-auto max-w-[780px] rounded-2xl border-line-strong p-2 shadow-pop transition-[border-color,box-shadow]">
        <div className="grid grid-cols-[minmax(0,1fr)_auto] gap-x-2">
          <textarea
            ref={textareaRef}
            value={content}
            onChange={(event) => {
              rememberCaret(event.target);
              setContent(event.target.value);
            }}
            onSelect={(event) => rememberCaret(event.currentTarget)}
            onKeyDown={(event) => {
              if ((event.metaKey || event.ctrlKey) && event.key === 'Enter' && !event.nativeEvent.isComposing) {
                event.preventDefault();
                submit();
              }
            }}
            rows={1}
            aria-label="Message"
            aria-describedby={statusLine ? statusId : undefined}
            placeholder={agent ? `Message ${agent.name}, or @mention…` : 'Summon a droplet first…'}
            // Grows with the draft up to the shared cap, then scrolls.
            className="col-start-1 row-start-1 block max-h-36 min-h-11 w-full resize-none overflow-hidden bg-transparent px-2 py-2 text-sm leading-[1.6] text-ink placeholder:text-ink-3 md:min-h-[52px]"
          />
          <div className="col-span-2 row-start-2 mt-1 flex flex-wrap items-center gap-1.5">
            <div className="relative shrink-0">
              <button
                ref={mentionTriggerRef}
                type="button"
                onClick={() => setMentionsOpen((open) => !open)}
                className="ghost-button size-8 max-md:size-11"
                aria-label="Mention a droplet"
                aria-haspopup="listbox"
                aria-expanded={mentionsOpen}
                aria-controls={mentionsOpen ? mentionListId : undefined}
                title="Mention a droplet"
              >
                <AtSign className="size-[17px]" />
              </button>
              {mentionsOpen && (
                <MentionMenu
                  onPick={insertMention}
                  panelRef={mentionPanelRef}
                  listId={mentionListId}
                  activeIndex={activeMentionIndex}
                  onActiveIndex={setActiveMentionIndex}
                  onKeyDown={mentionKeyDown}
                />
              )}
            </div>
            <span title={voiceTitle} className="shrink-0">
              <button
                type="button"
                onClick={toggleVoice}
                disabled={!voiceSupported}
                className={cx('ghost-button size-8 max-md:size-11', listening && 'animate-pulse-soft bg-bad-soft text-bad')}
                aria-label={voiceSupported ? (listening ? 'Stop voice drafting' : 'Start voice drafting') : VOICE_UNAVAILABLE}
                aria-pressed={voiceSupported ? listening : undefined}
              >
                {!voiceSupported ? <MicOff className="size-[17px]" /> : listening ? <AudioLines className="size-[17px]" /> : <Mic className="size-[17px]" />}
              </button>
            </span>
            <ModeMenu mode={mode} onSelect={selectMode} />
            {thread && <PlanModeToggle thread={thread} />}
          </div>
          <button type="button" onClick={submit} disabled={!content.trim() || !thread} className="cute-button col-start-2 row-start-1 size-11 shrink-0 self-end px-0! sm:h-9 sm:w-auto sm:px-3.5!" aria-label="Send message" title={sendTitle}>
            <ArrowUp className="size-[18px]" strokeWidth={2.4} />
            <span className="hidden sm:inline">Send</span>
          </button>
        </div>
      </div>
      {statusLine && (
        <div id={statusId} className="mx-auto mt-1 max-w-[780px] px-2 text-[11px] leading-snug text-ink-3">
          <span role="status" className={cx(mode === 'restart' && 'font-medium text-warn')}>
            {statusLine}
          </span>
        </div>
      )}
    </footer>
  );
}

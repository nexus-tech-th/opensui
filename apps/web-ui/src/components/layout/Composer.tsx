import { useEffect, useRef, useState } from 'react';
import { ArrowUp, AtSign, AudioLines, CornerDownRight, ListOrdered, Mic, MicOff, RotateCcw } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { cx } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { MessageMode } from '../../types/protocol';
import { useDropletOccluder } from '../sui-droplet-3d';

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
  { key: 'restart', label: 'Restart', hint: 'Starts over with a fresh provider context', icon: RotateCcw },
];

function MentionMenu({ onPick, panelRef }: { onPick: (name: string) => void; panelRef: React.RefObject<HTMLDivElement | null> }) {
  const { state } = useWorkspace();
  useDropletOccluder(panelRef);
  return (
    <div ref={panelRef} role="menu" aria-label="Mention a droplet" className="popover-panel absolute bottom-11 left-0 z-40 max-h-64 w-64 overflow-y-auto p-1.5">
      <div className="eyebrow px-2 py-1">Mention a teammate</div>
      {state.agents.length === 0 && <div className="hint px-2 py-2">No droplets to mention yet.</div>}
      {state.agents.map((item) => (
        <button key={item.id} role="menuitem" type="button" onClick={() => onPick(item.name)} className="ghost-button h-9 w-full justify-start gap-2 px-2 text-[13px] text-ink max-md:h-11">
          <span className="size-2.5 shrink-0 rounded-full" style={{ background: item.droplet_config.primary_color }} />
          @{item.name}
          <span className="ml-auto truncate pl-2 text-[11px] font-normal text-ink-3">{item.role_title}</span>
        </button>
      ))}
    </div>
  );
}

export function Composer() {
  const { state, sendMessage, setThreadDraft, notify } = useWorkspace();
  const [mode, setMode] = useState<MessageMode>('queue');
  const [mentionsOpen, setMentionsOpen] = useState(false);
  const [listening, setListening] = useState(false);
  const recognitionRef = useRef<SpeechRecognitionLike | null>(null);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const mentionPanelRef = useRef<HTMLDivElement>(null);
  const mentionTriggerRef = useRef<HTMLButtonElement>(null);
  const seenSeed = useRef(state.composerSeed?.nonce ?? 0);
  useDismissable(mentionsOpen, () => setMentionsOpen(false), mentionPanelRef, mentionTriggerRef);

  const agent = state.agents.find((item) => item.id === state.selectedAgentId);
  const thread = state.threads.find((item) => item.id === state.selectedThreadId);
  const draftThreadId = thread?.id ?? 'no-thread';
  const content = state.draftsByThread[draftThreadId] ?? '';
  const setContent = (next: string | ((current: string) => string)) => {
    const value = typeof next === 'function' ? next(state.draftsByThread[draftThreadId] ?? '') : next;
    setThreadDraft(draftThreadId, value);
  };
  const inFlight = state.pendingSends.filter((send) => send.threadId === thread?.id && send.status === 'sending').length;
  const turnRunning = inFlight > 0 || thread?.work_state === 'working' || thread?.work_state === 'waiting_for_children';
  const voiceSupported = speechRecognition() !== null;

  useEffect(() => () => recognitionRef.current?.stop(), []);

  useEffect(() => {
    const seed = state.composerSeed;
    if (!seed || seed.nonce === seenSeed.current) return;
    seenSeed.current = seed.nonce;
    setContent((current) => (current.trim() ? `${current.trimEnd()}\n${seed.text}` : seed.text));
    textareaRef.current?.focus();
  }, [state.composerSeed]);

  const insertMention = (name: string) => {
    setContent((current) => `${current}${current.endsWith(' ') || current.length === 0 ? '' : ' '}@${name} `);
    setMentionsOpen(false);
    textareaRef.current?.focus();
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
    setContent('');
    // Not awaited: a running turn must never block the next queue or steer message.
    void sendMessage(text, mode);
  };

  const activeMode = modes.find((item) => item.key === mode) ?? modes[0];
  const voiceTitle = voiceSupported ? 'Voice-to-Draft only; nothing is sent until you press Send' : VOICE_UNAVAILABLE;

  const statusLine =
    inFlight > 0
      ? `${inFlight} message${inFlight === 1 ? '' : 's'} in flight — you can still queue or steer.`
      : turnRunning
        ? 'A turn is running — queue behind it or steer it.'
        : 'Voice drafts always wait for your review.';

  return (
    <footer className="z-20 shrink-0 px-3 pt-1 pb-2 md:px-6 md:pb-3">
      <div className="composer-shell card relative mx-auto max-w-[780px] rounded-2xl border-line-strong p-2 shadow-pop transition-[border-color,box-shadow]">
        <textarea
          ref={textareaRef}
          value={content}
          onChange={(event) => setContent(event.target.value)}
          onKeyDown={(event) => {
            if ((event.metaKey || event.ctrlKey) && event.key === 'Enter') {
              event.preventDefault();
              submit();
            }
          }}
          rows={1}
          aria-label="Message"
          placeholder={agent ? `พิมพ์สั่งงาน หรือ @เรียกหยดน้ำ เช่น @${agent.name}…` : 'Summon a droplet first…'}
          // Grows with the draft where the browser can; elsewhere it stays two lines and scrolls.
          className="block max-h-36 min-h-11 w-full resize-none bg-transparent px-2 pt-1 text-sm leading-[1.6] text-ink [field-sizing:content] placeholder:text-ink-3 md:min-h-[52px]"
        />
        <div className="flex items-center gap-1">
          <div className="relative">
            <button
              ref={mentionTriggerRef}
              type="button"
              onClick={() => setMentionsOpen((open) => !open)}
              className="ghost-button size-8 max-md:size-10"
              aria-label="Mention a droplet"
              aria-haspopup="menu"
              aria-expanded={mentionsOpen}
              title="Mention a droplet"
            >
              <AtSign className="size-[17px]" />
            </button>
            {mentionsOpen && <MentionMenu onPick={insertMention} panelRef={mentionPanelRef} />}
          </div>
          <span title={voiceTitle}>
            <button
              type="button"
              onClick={toggleVoice}
              disabled={!voiceSupported}
              className={cx('ghost-button size-8 max-md:size-10', listening && 'animate-pulse-soft bg-bad-soft text-bad')}
              aria-label={voiceSupported ? (listening ? 'Stop voice drafting' : 'Start voice drafting') : VOICE_UNAVAILABLE}
              aria-pressed={voiceSupported ? listening : undefined}
            >
              {!voiceSupported ? <MicOff className="size-[17px]" /> : listening ? <AudioLines className="size-[17px]" /> : <Mic className="size-[17px]" />}
            </button>
          </span>
          <div className="segmented ml-1" role="group" aria-label="Message mode">
            {modes.map((item) => (
              <button key={item.key} type="button" onClick={() => setMode(item.key)} aria-pressed={mode === item.key} title={item.hint} className="max-md:h-8! max-md:px-2.5!">
                <item.icon className="size-3.5 max-[419px]:hidden" />
                {item.label}
              </button>
            ))}
          </div>
          <span className="ml-auto hidden min-w-0 truncate pr-1.5 text-[11px] text-ink-3 lg:block">⌘/Ctrl ↵ to send</span>
          <button type="button" onClick={submit} disabled={!content.trim() || !thread} className="cute-button size-8 shrink-0 px-0! max-lg:ml-auto max-md:size-10" aria-label="Send message" title="Send (Ctrl/Cmd+Enter)">
            <ArrowUp className="size-[18px]" strokeWidth={2.4} />
          </button>
        </div>
      </div>
      <div className="mx-auto mt-1.5 flex max-w-[780px] items-center justify-between gap-3 px-2 text-[11px] text-ink-3">
        <span role="status" className="min-w-0 truncate">
          {statusLine}
        </span>
        <span className="hidden shrink-0 sm:inline">{activeMode.hint}</span>
      </div>
    </footer>
  );
}

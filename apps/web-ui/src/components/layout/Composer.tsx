import { useEffect, useRef, useState } from 'react';
import { AtSign, AudioLines, CornerDownRight, ListOrdered, Mic, MicOff, RotateCcw, SendHorizonal } from 'lucide-react';
import { useDismissable } from '../../hooks/useDismissable';
import { cx, hexToRgba } from '../../lib/utils';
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
    <div ref={panelRef} role="menu" aria-label="Mention a droplet" className="popover-panel absolute bottom-12 left-0 z-40 max-h-64 w-60 overflow-y-auto rounded-3xl p-2">
      <div className="px-2 py-1 text-[10px] font-black tracking-wide text-sky-700 uppercase">Quick mention</div>
      {state.agents.length === 0 && <div className="px-2 py-2 text-xs font-bold text-slate-500">No droplets to mention yet.</div>}
      {state.agents.map((item) => (
        <button key={item.id} role="menuitem" type="button" onClick={() => onPick(item.name)} className="flex w-full items-center gap-2 rounded-2xl px-2 py-2 text-left text-sm font-bold text-slate-700 transition hover:bg-sky-50">
          <span className="size-3 shrink-0 rounded-full" style={{ background: item.droplet_config.primary_color, boxShadow: `0 0 0 4px ${hexToRgba(item.droplet_config.primary_color, 0.16)}` }} />
          @{item.name}
          <span className="ml-auto truncate text-[10px] text-slate-400">{item.role_title}</span>
        </button>
      ))}
    </div>
  );
}

export function Composer() {
  const { state, sendMessage, notify } = useWorkspace();
  const [content, setContent] = useState('');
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

  return (
    <footer className="mobile-safe-bottom z-20 shrink-0 px-3 pt-2 pb-3 md:px-5">
      <div className="glass-panel relative mx-auto max-w-4xl rounded-[1.65rem] p-2.5">
        <div className="flex flex-wrap items-end gap-2 sm:flex-nowrap">
          <div className="relative">
            <button
              ref={mentionTriggerRef}
              type="button"
              onClick={() => setMentionsOpen((open) => !open)}
              className="icon-button size-10"
              aria-label="Mention a droplet"
              aria-haspopup="menu"
              aria-expanded={mentionsOpen}
              title="Mention a droplet"
            >
              <AtSign className="size-5" />
            </button>
            {mentionsOpen && <MentionMenu onPick={insertMention} panelRef={mentionPanelRef} />}
          </div>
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
            rows={2}
            aria-label="Message"
            placeholder={agent ? `พิมพ์สั่งงาน หรือ @เรียกหยดน้ำ เช่น @${agent.name}…` : 'Summon a droplet first…'}
            className="order-first max-h-36 min-h-12 w-full basis-full resize-none rounded-3xl border border-white/60 bg-white/55 px-4 py-3 text-sm font-semibold text-slate-700 shadow-inner transition placeholder:text-slate-400 focus:border-sky-300 focus:bg-white/80 sm:order-none sm:w-auto sm:flex-1 sm:basis-0"
          />
          <span title={voiceTitle}>
            <button
              type="button"
              onClick={toggleVoice}
              disabled={!voiceSupported}
              className={cx('icon-button size-10', listening && 'animate-pulse-soft border-rose-300 bg-rose-100 text-rose-500')}
              aria-label={voiceSupported ? (listening ? 'Stop voice drafting' : 'Start voice drafting') : VOICE_UNAVAILABLE}
              aria-pressed={voiceSupported ? listening : undefined}
            >
              {!voiceSupported ? <MicOff className="size-5" /> : listening ? <AudioLines className="size-5" /> : <Mic className="size-5" />}
            </button>
          </span>
          <div className="hidden items-center rounded-full border border-white/60 bg-white/45 p-1 sm:flex" role="group" aria-label="Message mode">
            {modes.map((item) => (
              <button
                key={item.key}
                type="button"
                onClick={() => setMode(item.key)}
                aria-pressed={mode === item.key}
                title={item.hint}
                className={cx('flex h-8 items-center gap-1 rounded-full px-2.5 text-[11px] font-black transition', mode === item.key ? 'bg-sky-500 text-white shadow' : 'text-slate-500 hover:bg-white/70')}
              >
                <item.icon className="size-3.5" />
                {item.label}
              </button>
            ))}
          </div>
          <select
            value={mode}
            onChange={(event) => setMode(event.target.value as MessageMode)}
            className="ml-auto h-10 rounded-full border border-white/60 bg-white/55 px-2 text-xs font-black text-slate-600 sm:hidden"
            aria-label="Message mode"
          >
            {modes.map((item) => (
              <option key={item.key} value={item.key}>{item.label}</option>
            ))}
          </select>
          <button type="button" onClick={submit} disabled={!content.trim() || !thread} className="cute-button flex size-11 items-center justify-center" aria-label="Send message" title="Send (Ctrl/Cmd+Enter)">
            <SendHorizonal className="size-5" />
          </button>
        </div>
        <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 px-2 text-[10px] font-bold text-slate-400">
          <span role="status">
            {inFlight > 0
              ? `${inFlight} message${inFlight === 1 ? '' : 's'} in flight — you can still queue or steer.`
              : turnRunning
                ? 'A turn is running — queue behind it or steer it.'
                : 'Voice drafts always wait for your review.'}
          </span>
          <span>{activeMode.hint}</span>
        </div>
      </div>
    </footer>
  );
}

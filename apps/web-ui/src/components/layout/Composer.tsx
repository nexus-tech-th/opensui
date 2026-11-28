import { useRef, useState } from 'react';
import { AtSign, AudioLines, CornerDownRight, GitBranch, Mic, SendHorizonal } from 'lucide-react';
import { cx, hexToRgba } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { QueueMode } from '../../types/protocol';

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
  onerror: (() => void) | null;
  start: () => void;
  stop: () => void;
}

type SpeechRecognitionCtor = new () => SpeechRecognitionLike;

const modes: Array<{ key: QueueMode; label: string; hint: string }> = [
  { key: 'QUEUE', label: 'Queue', hint: 'Crash-safe FIFO' },
  { key: 'STEER', label: 'Steer', hint: 'Redirect active turn' },
  { key: 'RESTART', label: 'Branch', hint: 'Clean side worktree' },
];

export function Composer() {
  const { state, sendMessage } = useWorkspace();
  const [content, setContent] = useState('');
  const [mode, setMode] = useState<QueueMode>('QUEUE');
  const [mentionsOpen, setMentionsOpen] = useState(false);
  const [listening, setListening] = useState(false);
  const recognitionRef = useRef<SpeechRecognitionLike | null>(null);
  const agent = state.agents.find((item) => item.id === state.selectedAgentId);

  const insertMention = (name: string) => {
    setContent((current) => `${current}${current.endsWith(' ') || current.length === 0 ? '' : ' '}@${name} `);
    setMentionsOpen(false);
  };

  const startVoiceDraft = () => {
    const speechWindow = window as unknown as { SpeechRecognition?: SpeechRecognitionCtor; webkitSpeechRecognition?: SpeechRecognitionCtor };
    const Ctor = speechWindow.SpeechRecognition ?? speechWindow.webkitSpeechRecognition;
    if (!Ctor) {
      setContent((current) => `${current}${current ? ' ' : ''}Voice draft: please review the verification evidence, then summarize the safest next step.`);
      return;
    }
    if (listening) {
      recognitionRef.current?.stop();
      setListening(false);
      return;
    }
    const recognition = new Ctor();
    recognitionRef.current = recognition;
    recognition.lang = navigator.language || 'en-US';
    recognition.interimResults = true;
    recognition.continuous = false;
    recognition.onresult = (event) => {
      let transcript = '';
      for (let index = event.resultIndex; index < event.results.length; index += 1) {
        transcript += event.results[index][0].transcript;
      }
      if (transcript.trim()) setContent((current) => `${current.replace(/\s*Voice draft:.*$/u, '')}${current ? ' ' : ''}${transcript.trim()}`);
    };
    recognition.onend = () => setListening(false);
    recognition.onerror = () => setListening(false);
    recognition.start();
    setListening(true);
  };

  const submit = () => {
    if (!content.trim() || state.sending) return;
    const text = content;
    setContent('');
    void sendMessage(text, mode);
  };

  return (
    <footer className="mobile-safe-bottom z-20 shrink-0 px-3 pt-2 pb-3 md:px-5">
      <div className="glass-panel mx-auto max-w-4xl rounded-[1.65rem] p-2.5">
        <div className="flex items-end gap-2">
          <div className="relative">
            <button type="button" onClick={() => setMentionsOpen((open) => !open)} className="icon-button size-10" title="Mention a droplet">
              <AtSign className="size-5" />
            </button>
            {mentionsOpen && (
              <div className="glass-panel absolute bottom-12 left-0 z-40 w-56 rounded-3xl p-2 shadow-xl">
                <div className="px-2 py-1 text-[10px] font-black tracking-wide text-sky-700 uppercase">Quick mention</div>
                {state.agents.map((item) => (
                  <button key={item.id} type="button" onClick={() => insertMention(item.name)} className="flex w-full items-center gap-2 rounded-2xl px-2 py-2 text-left text-sm font-bold text-slate-700 transition hover:bg-white/60">
                    <span className="size-3 rounded-full" style={{ background: item.droplet_config.primary_color, boxShadow: `0 0 0 4px ${hexToRgba(item.droplet_config.primary_color, 0.16)}` }} />
                    @{item.name}
                    <span className="ml-auto text-[10px] text-slate-400">{item.role_title}</span>
                  </button>
                ))}
              </div>
            )}
          </div>
          <textarea
            value={content}
            onChange={(event) => setContent(event.target.value)}
            onKeyDown={(event) => {
              if ((event.metaKey || event.ctrlKey) && event.key === 'Enter') submit();
            }}
            rows={2}
            placeholder={agent ? `พิมพ์สั่งงาน หรือ @เรียกหยดน้ำ เช่น @${agent.name}…` : 'Summon a droplet first…'}
            className="max-h-36 min-h-12 flex-1 resize-none rounded-3xl border border-white/60 bg-white/55 px-4 py-3 text-sm font-semibold text-slate-700 shadow-inner outline-none transition placeholder:text-slate-400 focus:border-sky-300 focus:bg-white/80"
          />
          <button
            type="button"
            onClick={startVoiceDraft}
            className={cx('icon-button size-10', listening && 'border-rose-300 bg-rose-100 text-rose-500 animate-pulse-soft')}
            title="Voice-to-Draft only; nothing executes until you press Send"
          >
            {listening ? <AudioLines className="size-5" /> : <Mic className="size-5" />}
          </button>
          <div className="hidden items-center rounded-full border border-white/60 bg-white/45 p-1 sm:flex">
            {modes.map((item) => (
              <button
                key={item.key}
                type="button"
                onClick={() => setMode(item.key)}
                title={item.hint}
                className={cx(
                  'flex h-8 items-center gap-1 rounded-full px-2.5 text-[11px] font-black transition',
                  mode === item.key ? 'bg-sky-500 text-white shadow' : 'text-slate-500 hover:bg-white/70',
                )}
              >
                {item.key === 'RESTART' ? <GitBranch className="size-3.5" /> : <CornerDownRight className="size-3.5" />}
                {item.label}
              </button>
            ))}
          </div>
          <select
            value={mode}
            onChange={(event) => setMode(event.target.value as QueueMode)}
            className="h-10 rounded-full border border-white/60 bg-white/55 px-2 text-xs font-black text-slate-600 outline-none sm:hidden"
            aria-label="Message mode"
          >
            {modes.map((item) => <option key={item.key} value={item.key}>{item.label}</option>)}
          </select>
          <button type="button" onClick={submit} disabled={!content.trim() || state.sending || !agent} className="cute-button flex size-11 items-center justify-center" title="Send (Ctrl/Cmd+Enter)">
            <SendHorizonal className="size-5" />
          </button>
        </div>
        <div className="mt-1.5 flex flex-wrap items-center justify-between gap-2 px-2 text-[10px] font-bold text-slate-400">
          <span>Voice-to-Draft always requires human review before sending.</span>
          <span>{mode === 'QUEUE' ? 'Crash-safe FIFO queue' : mode === 'STEER' ? 'Steers the active turn' : 'Branches a clean side thread'}</span>
        </div>
      </div>
    </footer>
  );
}

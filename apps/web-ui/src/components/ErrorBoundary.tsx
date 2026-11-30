import { Component, useLayoutEffect, useRef, type ErrorInfo, type ReactNode } from 'react';
import { Copy, RefreshCw, X } from 'lucide-react';
import { defaultDroplet } from '../lib/demo-data';
import { useDialogFocus } from '../hooks/useDialogFocus';
import { CssDroplet } from './sui-droplet-3d/CssDroplet';

interface Props {
  children: ReactNode;
  label?: string;
  fallback?: ReactNode;
  /** For boundaries around overlays: the fallback floats above the shell instead of flowing under it. */
  overlay?: boolean;
  /** Offers a way out, such as closing the dialog that failed. */
  onDismiss?: () => void;
}

interface State {
  error: Error | null;
  copied: 'idle' | 'copied' | 'failed';
  resetNonce: number;
  label: string | undefined;
}

/** `MainStage` labels its boundary with the raw view key; the card speaks the view's name. */
const VIEW_NAMES: Record<string, string> = {
  attention: 'Needs You',
  projects: 'Projects',
  missions: 'Missions',
  playbooks: 'Playbooks',
  apps: 'Applications',
  quota: 'Quota & cost',
  connect: 'Connect & security',
  settings: 'Settings',
};

/** A drowsy droplet, drawn flat: if 3D is what failed, the apology must still render. */
const SLEEPY_DROPLET = { ...defaultDroplet, resting_expression: 'calm_zen' as const };

const SECRET_PATTERN =
  /(?:authorization|auth)\s*[:=]\s*["']?(?:(?:bearer|basic|token|digest)\s+)?[^\s,;"']+|(?:bearer|basic)\s+[a-z0-9._~+\/=-]+|(?:token|secret|password|csrf|api[-_]?key)["']?\s*[:=]\s*["']?[^\s,;"']+|[a-z0-9_+\/=-]{24,}/gi;

function sanitize(text: string): string {
  return text.replace(SECRET_PATTERN, '[redacted]').slice(0, 4_000);
}

/** A calm containment wall: one sick panel must never white-screen the whole workspace. */
export class ErrorBoundary extends Component<Props, State> {
  override state: State = { error: null, copied: 'idle', resetNonce: 0, label: this.props.label };

  static getDerivedStateFromError(error: Error): Partial<State> {
    return { error, copied: 'idle' };
  }

  /** One boundary can host several views in turn. A crash must not follow the viewer to the next one. */
  static getDerivedStateFromProps(props: Props, state: State): Partial<State> | null {
    if (props.label === state.label) return null;
    return { label: props.label, error: null, copied: 'idle', resetNonce: 0 };
  }

  override componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error(`[OpenSUI] ${this.props.label ?? 'panel'} render failure`, sanitize(`${error.message}\n${info.componentStack ?? ''}`));
  }

  private reload = () => {
    this.setState((state) => ({ error: null, copied: 'idle', resetNonce: state.resetNonce + 1 }));
  };

  private dismiss = () => {
    this.props.onDismiss?.();
    this.reload();
  };

  private copy = () => {
    const error = this.state.error;
    if (!error) return;
    const summary = sanitize(`OpenSUI ${this.props.label ?? 'panel'} error\n${error.name}: ${error.message}\n${error.stack ?? ''}`);
    if (!navigator.clipboard) {
      this.setState({ copied: 'failed' });
      return;
    }
    void navigator.clipboard
      .writeText(summary)
      .then(() => this.setState({ copied: 'copied' }))
      .catch(() => this.setState({ copied: 'failed' }));
  };

  override render(): ReactNode {
    const { error, copied, resetNonce } = this.state;
    if (!error) return <span key={resetNonce} className="contents">{this.props.children}</span>;
    if (this.props.fallback) return this.props.fallback;
    const { label, overlay, onDismiss } = this.props;
    const name = label ? VIEW_NAMES[label] ?? label : 'This panel';
    const body = (
        <section className="card w-full max-w-md p-5 text-center">
          <span className="relative mx-auto block size-14" aria-hidden>
            <CssDroplet config={SLEEPY_DROPLET} status="PAUSED" />
          </span>
          <div className="eyebrow mt-2">A little ripple hit this panel</div>
          <h2 className="mt-1 text-lg font-semibold text-balance break-words text-ink">{name} needs a reload</h2>
          <p className="mt-2 text-sm text-pretty text-ink-2">The rest of OpenSUI is still safe. Reload just this panel and keep going.</p>
          <p
            tabIndex={0}
            aria-label="Error summary"
            className="chat-scroll mt-3 max-h-24 overflow-y-auto rounded-lg bg-sunken px-2.5 py-1.5 text-left font-mono text-[11.5px] leading-relaxed [overflow-wrap:anywhere] text-ink-2"
          >
            {sanitize(error.message || error.name)}
          </p>
          <div className="mt-4 flex flex-wrap justify-center gap-2">
            <button type="button" onClick={this.reload} className="cute-button h-9 px-4" data-crash-primary>
              <RefreshCw className="size-4" aria-hidden /> Reload panel
            </button>
            <button type="button" onClick={this.copy} className="outline-button h-9">
              <Copy className="size-4" aria-hidden />
              {copied === 'copied' ? 'Copied' : copied === 'failed' ? 'Couldn’t copy' : 'Copy error summary'}
            </button>
            {/* A panel that fails again after its own reload needs a fresh page. */}
            {resetNonce > 0 && (
              <button type="button" onClick={() => window.location.reload()} className="outline-button h-9">
                Reload the app
              </button>
            )}
            {onDismiss && (
              <button type="button" onClick={this.dismiss} className="ghost-button h-9 px-3">
                <X className="size-4" aria-hidden /> Close
              </button>
            )}
          </div>
        </section>
    );
    if (overlay) {
      return <CrashOverlay label={`${name} needs a reload`} onClose={onDismiss ? this.dismiss : undefined}>{body}</CrashOverlay>;
    }
    return <div role="alert" className="error-fallback grid min-h-40 flex-1 place-items-center overflow-y-auto p-4">{body}</div>;
  }
}

/** The crash fallback for overlay hosts (Droplet Studio) is a real modal: focus starts on Reload,
 * Tab stays inside, Escape closes when the host allows it, and focus returns afterwards. */
function CrashOverlay({ label, onClose, children }: { label: string; onClose?: () => void; children: ReactNode }) {
  const frame = useRef<HTMLDivElement>(null);
  const primary = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    primary.current = frame.current?.querySelector<HTMLElement>('[data-crash-primary]') ?? null;
  }, []);
  useDialogFocus(true, onClose ?? (() => undefined), frame, primary);
  return (
    <div
      ref={frame}
      role="alertdialog"
      aria-modal="true"
      aria-label={label}
      className="fixed inset-0 z-[75] grid place-items-center overflow-y-auto bg-slate-950/45 p-4 backdrop-blur-[3px]"
    >
      {children}
    </div>
  );
}

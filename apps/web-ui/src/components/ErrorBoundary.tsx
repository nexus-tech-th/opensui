import { Component, type ErrorInfo, type ReactNode } from 'react';
import { Copy, RefreshCw } from 'lucide-react';

interface Props {
  children: ReactNode;
  label?: string;
  fallback?: ReactNode;
}

interface State {
  error: Error | null;
  copied: boolean;
  resetNonce: number;
}

const SECRET_PATTERN =
  /(?:authorization|auth)\s*[:=]\s*["']?(?:(?:bearer|basic|token|digest)\s+)?[^\s,;"']+|(?:bearer|basic)\s+[a-z0-9._~+\/=-]+|(?:token|secret|password|csrf|api[-_]?key)["']?\s*[:=]\s*["']?[^\s,;"']+|[a-z0-9_+\/=-]{24,}/gi;

function sanitize(text: string): string {
  return text.replace(SECRET_PATTERN, '[redacted]').slice(0, 4_000);
}

/** A calm containment wall: one sick panel must never white-screen the whole workspace. */
export class ErrorBoundary extends Component<Props, State> {
  override state: State = { error: null, copied: false, resetNonce: 0 };

  static getDerivedStateFromError(error: Error): Partial<State> {
    return { error, copied: false };
  }

  override componentDidCatch(error: Error, info: ErrorInfo): void {
    console.error(`[OpenSUI] ${this.props.label ?? 'panel'} render failure`, sanitize(`${error.message}\n${info.componentStack ?? ''}`));
  }

  private reload = () => {
    this.setState((state) => ({ error: null, copied: false, resetNonce: state.resetNonce + 1 }));
  };

  private copy = () => {
    const error = this.state.error;
    if (!error) return;
    const summary = sanitize(`OpenSUI ${this.props.label ?? 'panel'} error\n${error.name}: ${error.message}\n${error.stack ?? ''}`);
    void navigator.clipboard?.writeText(summary).then(() => this.setState({ copied: true })).catch(() => undefined);
  };

  override render(): ReactNode {
    const { error, resetNonce } = this.state;
    if (!error) return <span key={resetNonce} className="contents">{this.props.children}</span>;
    if (this.props.fallback) return this.props.fallback;
    return (
      <div role="alert" className="grid min-h-40 flex-1 place-items-center p-4">
        <section className="card max-w-md p-5 text-center">
          <div className="eyebrow">A little ripple hit this panel</div>
          <h2 className="mt-1 text-lg font-semibold text-ink">{this.props.label ?? 'Panel'} needs a reload</h2>
          <p className="mt-2 text-sm text-ink-2">The rest of OpenSUI is still safe. Reload just this panel and keep going.</p>
          <p className="mt-3 max-h-20 overflow-hidden break-words rounded-lg bg-sunken px-2 py-1.5 font-mono text-[11px] text-ink-3">
            {sanitize(error.message || error.name)}
          </p>
          <div className="mt-4 flex flex-wrap justify-center gap-2">
            <button type="button" onClick={this.reload} className="cute-button h-9 px-4">
              <RefreshCw className="size-4" /> Reload Panel
            </button>
            <button type="button" onClick={this.copy} className="outline-button h-9">
              <Copy className="size-4" /> {this.state.copied ? 'Copied' : 'Copy Error Summary'}
            </button>
          </div>
        </section>
      </div>
    );
  }
}

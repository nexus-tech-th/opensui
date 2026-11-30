import { CloudOff, RefreshCw } from 'lucide-react';
import { cx } from '../../lib/utils';
import { PANEL_LABELS, type PanelKey } from '../../state/workspace-data';
import { useWorkspace } from '../../state/workspace';

interface InlineErrorProps {
  title: string;
  detail?: string;
  busy?: boolean;
  onRetry?: () => void;
  className?: string;
}

export function InlineError({ title, detail, busy = false, onRetry, className }: InlineErrorProps) {
  return (
    <div role="alert" className={cx('panel-error flex flex-wrap items-center gap-3 p-3', className)}>
      <CloudOff className="size-[18px] shrink-0 text-warn" aria-hidden />
      <div className="min-w-40 flex-1">
        <div className="text-[13px] font-semibold break-words text-ink">{title}</div>
        {/* Daemon errors carry long paths and URLs: wrap them, and scroll rather than push the page. */}
        {detail && <div className="max-h-24 overflow-y-auto text-xs [overflow-wrap:anywhere] text-ink-2">{detail}</div>}
      </div>
      {onRetry && (
        <button type="button" onClick={onRetry} disabled={busy} aria-busy={busy} className="icon-button h-8 px-3">
          <RefreshCw className={cx('size-3.5', busy && 'animate-spin')} aria-hidden />
          {busy ? 'Retrying…' : 'Retry'}
        </button>
      )}
    </div>
  );
}

/** Degrades exactly one panel when its endpoint fails. Renders nothing when the panel is healthy. */
export function PanelError({ panel, className }: { panel: PanelKey; className?: string }) {
  const { state, retryPanel } = useWorkspace();
  const error = state.panelErrors[panel];
  if (!error) return null;
  return (
    <InlineError
      title={`Couldn’t load ${PANEL_LABELS[panel]}`}
      detail={error}
      busy={state.retryingPanels[panel]}
      onRetry={() => void retryPanel(panel)}
      className={className}
    />
  );
}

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
    <div role="alert" className={cx('panel-error flex flex-wrap items-center gap-3 rounded-3xl p-3', className)}>
      <CloudOff className="size-5 shrink-0 text-amber-600" aria-hidden />
      <div className="min-w-40 flex-1">
        <div className="text-sm font-black text-slate-800">{title}</div>
        {detail && <div className="text-xs font-semibold break-words text-slate-600">{detail}</div>}
      </div>
      {onRetry && (
        <button type="button" onClick={onRetry} disabled={busy} className="icon-button h-8 rounded-full px-3 text-xs font-black">
          <RefreshCw className={cx('mr-1 size-3.5', busy && 'animate-spin')} aria-hidden />
          Retry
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

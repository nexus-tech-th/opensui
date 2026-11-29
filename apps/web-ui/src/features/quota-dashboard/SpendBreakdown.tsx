import { formatCompactNumber, formatPct, formatUsd } from '../../lib/utils';
import { providerColor } from '../../lib/wire';
import type { QuotaCostsResponse, QuotaProviderCostDto } from '../../types/protocol';

interface SpendRow extends QuotaProviderCostDto {
  sharePct: number;
  tokenTotal: number;
  cacheHitPct: number | null;
}

function clampNumber(value: number): number {
  return Number.isFinite(value) ? Math.max(0, value) : 0;
}

function widthPct(value: number): string {
  return `${Math.round(Math.max(0, Math.min(100, value)) * 10) / 10}%`;
}

function rowsFor(costs: QuotaCostsResponse): { rows: SpendRow[]; unattributedUsd: number; unattributedSharePct: number; denominator: number } {
  const rows = costs.by_provider.map((row) => ({
    ...row,
    input_tokens: clampNumber(row.input_tokens),
    output_tokens: clampNumber(row.output_tokens),
    cached_tokens: clampNumber(row.cached_tokens),
    cost_usd: clampNumber(row.cost_usd),
  }));
  const providerTotal = rows.reduce((sum, row) => sum + row.cost_usd, 0);
  const reportedTotal = clampNumber(costs.total_usd_month);
  const denominator = Math.max(reportedTotal, providerTotal);
  const unattributedUsd = reportedTotal > providerTotal ? reportedTotal - providerTotal : 0;
  return {
    rows: rows.map((row) => {
      const tokenTotal = row.input_tokens + row.output_tokens + row.cached_tokens;
      const inputSide = row.input_tokens + row.cached_tokens;
      return {
        ...row,
        sharePct: denominator > 0 ? (row.cost_usd / denominator) * 100 : 0,
        tokenTotal,
        cacheHitPct: inputSide > 0 ? (row.cached_tokens / inputSide) * 100 : null,
      };
    }),
    unattributedUsd,
    unattributedSharePct: denominator > 0 ? (unattributedUsd / denominator) * 100 : 0,
    denominator,
  };
}

function tokenSegmentLabel(row: SpendRow): string {
  if (row.tokenTotal === 0) return `${row.provider_id} has no tokens recorded this month`;
  const share = (value: number) => formatPct((value / row.tokenTotal) * 100);
  return `${row.provider_id} token mix: ${share(row.input_tokens)} input, ${share(row.output_tokens)} output, ${share(row.cached_tokens)} cached`;
}

export function SpendBreakdown({ costs }: { costs: QuotaCostsResponse }) {
  const { rows, unattributedUsd, unattributedSharePct, denominator } = rowsFor(costs);
  const spendLabel = rows.length === 0
    ? 'No provider spend recorded this month'
    : `Monthly spend share: ${rows.map((row) => `${row.provider_id} ${formatPct(row.sharePct)}`).join(', ')}${unattributedUsd > 0 ? `, unattributed ${formatPct(unattributedSharePct)}` : ''}.`;

  return (
    <div className="card p-4" aria-labelledby="spend-breakdown-title">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h3 id="spend-breakdown-title" className="section-title">Proportional Spend Breakdown</h3>
          <div className="hint mt-0.5">Provider share of this month’s spend, with the token mix underneath.</div>
        </div>
        <span className="chip" data-tone="accent">{formatUsd(costs.total_usd_month)} this month</span>
      </div>

      <div
        className="mt-3 flex h-4 overflow-hidden rounded-full bg-sunken ring-1 ring-line ring-inset"
        role="img"
        aria-label={spendLabel}
      >
        {rows.map((row) => row.sharePct > 0 && (
          <div
            key={row.provider_id}
            data-spend-segment={row.provider_id}
            className="h-full min-w-0 flex-none"
            style={{ width: widthPct(row.sharePct), background: providerColor(row.provider_id) }}
            title={`${row.provider_id}: ${formatUsd(row.cost_usd)} (${formatPct(row.sharePct)})`}
          />
        ))}
        {unattributedSharePct > 0 && (
          <div
            data-spend-segment="unattributed"
            className="h-full min-w-0 flex-none bg-line-strong"
            style={{ width: widthPct(unattributedSharePct) }}
            title={`unattributed: ${formatUsd(unattributedUsd)} (${formatPct(unattributedSharePct)})`}
          />
        )}
      </div>
      {denominator === 0 && <div className="hint mt-2">No paid usage recorded yet; local or zero-cost providers still appear below.</div>}

      <div className="mt-3 overflow-x-auto">
        <table className="w-full min-w-[620px] border-collapse text-xs">
          <thead>
            <tr className="text-left text-[10.5px] font-medium tracking-[0.05em] text-ink-3 uppercase">
              <th scope="col" className="border-b border-line py-1.5 pr-3">Provider</th>
              <th scope="col" className="border-b border-line px-3 py-1.5 text-right">Spend</th>
              <th scope="col" className="border-b border-line px-3 py-1.5 text-right">Share</th>
              <th scope="col" className="border-b border-line px-3 py-1.5 text-right">Input</th>
              <th scope="col" className="border-b border-line px-3 py-1.5 text-right">Cached</th>
              <th scope="col" className="border-b border-line px-3 py-1.5 text-right">Output</th>
              <th scope="col" className="border-b border-line py-1.5 pl-3 text-right">Cache hit efficiency</th>
            </tr>
          </thead>
          <tbody>
            {rows.map((row) => (
              <tr key={`${row.provider_id}-numbers`}>
                <th scope="row" className="border-b border-line py-2 pr-3 text-left font-semibold text-ink">
                  <span className="flex items-center gap-2">
                    <span className="size-2.5 shrink-0 rounded-[3px]" style={{ background: providerColor(row.provider_id) }} aria-hidden />
                    <span className="truncate">{row.provider_id}</span>
                  </span>
                </th>
                <td className="border-b border-line px-3 py-2 text-right font-mono font-semibold tabular-nums text-ink">{formatUsd(row.cost_usd)}</td>
                <td className="border-b border-line px-3 py-2 text-right font-mono tabular-nums text-ink-2">{formatPct(row.sharePct)}</td>
                <td className="border-b border-line px-3 py-2 text-right font-mono tabular-nums text-ink-2">{formatCompactNumber(row.input_tokens)}</td>
                <td className="border-b border-line px-3 py-2 text-right font-mono tabular-nums text-ink-2">{formatCompactNumber(row.cached_tokens)}</td>
                <td className="border-b border-line px-3 py-2 text-right font-mono tabular-nums text-ink-2">{formatCompactNumber(row.output_tokens)}</td>
                <td className="border-b border-line py-2 pl-3 text-right">
                  <span className="chip" data-tone={row.cacheHitPct === null ? undefined : row.cacheHitPct >= 50 ? 'good' : row.cacheHitPct > 0 ? 'accent' : 'warn'}>
                    {row.cacheHitPct === null ? 'no input tokens' : `${formatPct(row.cacheHitPct)} cache hit efficiency`}
                  </span>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>

      <div className="mt-4 border-t border-line pt-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h4 className="text-[13px] font-semibold text-ink">Token mix</h4>
          <div className="flex flex-wrap gap-2 text-[11px] font-medium text-ink-3">
            <span className="flex items-center gap-1"><span className="size-2 rounded-full bg-accent-bright" aria-hidden /> input</span>
            <span className="flex items-center gap-1"><span className="size-2 rounded-full bg-iris" aria-hidden /> output</span>
            <span className="flex items-center gap-1"><span className="size-2 rounded-full bg-good" aria-hidden /> cached</span>
          </div>
        </div>
        <div className="mt-2.5 grid gap-2.5">
          {rows.map((row) => {
            const segments = [
              { key: 'input', value: row.input_tokens, color: 'var(--accent-bright)' },
              { key: 'output', value: row.output_tokens, color: 'var(--iris-dot)' },
              { key: 'cached', value: row.cached_tokens, color: 'var(--good-dot)' },
            ];
            return (
              <div key={`${row.provider_id}-tokens`} className="grid gap-1.5 sm:grid-cols-[150px_minmax(0,1fr)] sm:items-center">
                <div className="flex min-w-0 items-center gap-2 text-xs font-semibold text-ink">
                  <span className="size-2.5 shrink-0 rounded-[3px]" style={{ background: providerColor(row.provider_id) }} aria-hidden />
                  <span className="truncate">{row.provider_id}</span>
                </div>
                <div>
                  <div className="flex h-2.5 overflow-hidden rounded-full bg-sunken ring-1 ring-line ring-inset" role="img" aria-label={tokenSegmentLabel(row)}>
                    {row.tokenTotal > 0 && segments.map((segment) => segment.value > 0 && (
                      <div
                        key={segment.key}
                        data-token-segment={`${row.provider_id}:${segment.key}`}
                        className="h-full min-w-0 flex-none"
                        style={{ width: widthPct((segment.value / row.tokenTotal) * 100), background: segment.color }}
                      />
                    ))}
                  </div>
                  <div className="mt-1 font-mono text-[10.5px] tabular-nums text-ink-3">
                    {row.tokenTotal > 0 ? (
                      <>
                        in {formatCompactNumber(row.input_tokens)} ({formatPct((row.input_tokens / row.tokenTotal) * 100)}) · out {formatCompactNumber(row.output_tokens)} ({formatPct((row.output_tokens / row.tokenTotal) * 100)}) · cached {formatCompactNumber(row.cached_tokens)} ({formatPct((row.cached_tokens / row.tokenTotal) * 100)}) · total {formatCompactNumber(row.tokenTotal)}
                      </>
                    ) : 'no tokens recorded'}
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}

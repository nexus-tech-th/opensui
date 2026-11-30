import type { ReactNode } from 'react';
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

function rowsFor(costs: QuotaCostsResponse): { rows: SpendRow[]; unattributedUsd: number; unattributedSharePct: number; overAttributedUsd: number; overAttributedSharePct: number | null; denominator: number } {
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
  const overAttributedUsd = providerTotal > reportedTotal ? providerTotal - reportedTotal : 0;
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
    overAttributedUsd,
    // Relative to the reported total it exceeds, so "$50 over $100" reads as 50%, not 33%. With no
    // reported total the ratio is undefined, so there is no percentage to show.
    overAttributedSharePct: reportedTotal > 0 ? (overAttributedUsd / reportedTotal) * 100 : null,
    denominator,
  };
}

function tokenSegmentLabel(row: SpendRow): string {
  if (row.tokenTotal === 0) return `${row.provider_id} has no tokens recorded this month`;
  const share = (value: number) => formatPct((value / row.tokenTotal) * 100);
  return `${row.provider_id} token mix: ${share(row.input_tokens)} input, ${share(row.output_tokens)} output, ${share(row.cached_tokens)} cached`;
}

function MobileCellLabel({ children }: { children: ReactNode }) {
  return <span className="text-xs font-medium text-ink-3 xl:hidden">{children}</span>;
}

export function SpendBreakdown({ costs }: { costs: QuotaCostsResponse }) {
  const { rows, unattributedUsd, unattributedSharePct, overAttributedUsd, overAttributedSharePct, denominator } = rowsFor(costs);
  const spendLabel = rows.length === 0
    ? 'No provider spend recorded this month'
    : `Monthly spend share: ${rows.map((row) => `${row.provider_id} ${formatPct(row.sharePct)}`).join(', ')}${unattributedUsd > 0 ? `, unattributed ${formatPct(unattributedSharePct)}` : ''}.`;

  return (
    <div className="card p-4" aria-labelledby="spend-breakdown-title">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h3 id="spend-breakdown-title" className="section-title">Proportional spend breakdown</h3>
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
            style={{ width: widthPct(unattributedSharePct), backgroundImage: 'repeating-linear-gradient(135deg, var(--line-strong) 0 5px, transparent 5px 11px)' }}
            title={`Unattributed: ${formatUsd(unattributedUsd)} (${formatPct(unattributedSharePct)})`}
          />
        )}
      </div>
      {unattributedUsd > 0 && (
        <div className="mt-2 flex items-start gap-2 rounded-lg bg-sunken px-2.5 py-2 text-xs leading-relaxed text-ink-2">
          <span className="mt-1 h-2.5 w-4 shrink-0 rounded-sm" style={{ backgroundImage: 'repeating-linear-gradient(135deg, var(--line-strong) 0 5px, transparent 5px 11px)' }} aria-hidden />
          <span>
            <span className="font-semibold text-ink">Unattributed spend:</span> {formatUsd(unattributedUsd)} ({formatPct(unattributedSharePct)}) is included in the monthly total, but the daemon has not assigned it to a provider row.
          </span>
        </div>
      )}
      {overAttributedUsd > 0 && (
        <div className="mt-2 flex items-start gap-2 rounded-lg bg-warn-soft px-2.5 py-2 text-xs leading-relaxed text-ink-2">
          <span className="mt-1.5 size-2 shrink-0 rounded-full bg-warn" aria-hidden />
          <span>
            <span className="font-semibold text-ink">Provider total mismatch:</span> provider rows add up to {formatUsd(overAttributedUsd)} {overAttributedSharePct === null ? 'while the daemon reports no monthly total' : `more than the reported monthly total (${formatPct(overAttributedSharePct)} over it)`}, so shares use the provider total.
          </span>
        </div>
      )}
      {denominator === 0 && <div className="hint mt-2">No paid usage recorded yet; local or zero-cost providers still appear below.</div>}

      <div className="mt-3 overflow-x-auto">
        <table className="w-full border-collapse text-xs xl:min-w-[620px]">
          <thead className="max-xl:hidden">
            <tr className="text-left text-[11px] font-semibold text-ink-3">
              <th scope="col" className="border-b border-line py-1.5 pr-3">Provider</th>
              <th scope="col" className="border-b border-line px-3 py-1.5 text-right">Spend</th>
              <th scope="col" className="border-b border-line px-3 py-1.5 text-right">Share</th>
              <th scope="col" className="border-b border-line px-3 py-1.5 text-right">Input</th>
              <th scope="col" className="border-b border-line px-3 py-1.5 text-right">Cached</th>
              <th scope="col" className="border-b border-line px-3 py-1.5 text-right">Output</th>
              <th scope="col" className="border-b border-line py-1.5 pl-3 text-right">Cache hit rate</th>
            </tr>
          </thead>
          <tbody className="max-xl:grid max-xl:gap-2.5">
            {rows.map((row) => (
              <tr key={`${row.provider_id}-numbers`} className="max-xl:block max-xl:rounded-xl max-xl:border max-xl:border-line max-xl:bg-sunken max-xl:p-3">
                <th scope="row" className="border-b border-line py-2 pr-3 text-left font-semibold text-ink max-xl:block max-xl:border-b-0 max-xl:p-0">
                  <span className="flex min-w-0 items-center gap-2">
                    <span className="size-2.5 shrink-0 rounded-[3px]" style={{ background: providerColor(row.provider_id) }} aria-hidden />
                    <span className="min-w-0 break-words">{row.provider_id}</span>
                  </span>
                </th>
                <td className="border-b border-line px-3 py-2 text-right font-semibold tabular-nums text-ink max-xl:flex max-xl:items-center max-xl:justify-between max-xl:gap-3 max-xl:border-b-0 max-xl:px-0 max-xl:py-1.5 max-xl:text-left">
                  <MobileCellLabel>Spend</MobileCellLabel>
                  <span className="whitespace-nowrap">{formatUsd(row.cost_usd)}</span>
                </td>
                <td className="border-b border-line px-3 py-2 text-right tabular-nums text-ink-2 max-xl:flex max-xl:items-center max-xl:justify-between max-xl:gap-3 max-xl:border-b-0 max-xl:px-0 max-xl:py-1.5 max-xl:text-left">
                  <MobileCellLabel>Share</MobileCellLabel>
                  <span className="whitespace-nowrap">{formatPct(row.sharePct)}</span>
                </td>
                <td className="border-b border-line px-3 py-2 text-right tabular-nums text-ink-2 max-xl:flex max-xl:items-center max-xl:justify-between max-xl:gap-3 max-xl:border-b-0 max-xl:px-0 max-xl:py-1.5 max-xl:text-left">
                  <MobileCellLabel>Input</MobileCellLabel>
                  <span className="whitespace-nowrap">{formatCompactNumber(row.input_tokens)}</span>
                </td>
                <td className="border-b border-line px-3 py-2 text-right tabular-nums text-ink-2 max-xl:flex max-xl:items-center max-xl:justify-between max-xl:gap-3 max-xl:border-b-0 max-xl:px-0 max-xl:py-1.5 max-xl:text-left">
                  <MobileCellLabel>Cached</MobileCellLabel>
                  <span className="whitespace-nowrap">{formatCompactNumber(row.cached_tokens)}</span>
                </td>
                <td className="border-b border-line px-3 py-2 text-right tabular-nums text-ink-2 max-xl:flex max-xl:items-center max-xl:justify-between max-xl:gap-3 max-xl:border-b-0 max-xl:px-0 max-xl:py-1.5 max-xl:text-left">
                  <MobileCellLabel>Output</MobileCellLabel>
                  <span className="whitespace-nowrap">{formatCompactNumber(row.output_tokens)}</span>
                </td>
                <td className="border-b border-line py-2 pl-3 text-right max-xl:flex max-xl:items-center max-xl:justify-between max-xl:gap-3 max-xl:border-b-0 max-xl:p-0 max-xl:pt-1.5 max-xl:text-left">
                  <MobileCellLabel>Cache hit rate</MobileCellLabel>
                  <span className="chip" data-tone={row.cacheHitPct === null || row.cacheHitPct === 0 ? undefined : row.cacheHitPct >= 50 ? 'good' : 'accent'}>
                    {row.cacheHitPct === null ? 'No input tokens' : `${formatPct(row.cacheHitPct)} hit rate`}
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
            <span className="flex items-center gap-1"><span className="size-2 rounded-full bg-accent-bright" aria-hidden /> Input</span>
            <span className="flex items-center gap-1"><span className="size-2 rounded-full bg-iris" aria-hidden /> Output</span>
            <span className="flex items-center gap-1"><span className="size-2 rounded-full bg-good" aria-hidden /> Cached</span>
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
              <div key={`${row.provider_id}-tokens`} className="grid gap-1.5 lg:grid-cols-[150px_minmax(0,1fr)] lg:items-center">
                <div className="flex min-w-0 items-center gap-2 text-xs font-semibold text-ink">
                  <span className="size-2.5 shrink-0 rounded-[3px]" style={{ background: providerColor(row.provider_id) }} aria-hidden />
                  <span className="min-w-0 break-words">{row.provider_id}</span>
                </div>
                <div className="min-w-0">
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
                  <div className="mt-1 flex flex-wrap gap-x-3 gap-y-1 text-[10.5px] tabular-nums text-ink-3">
                    {row.tokenTotal > 0 ? (
                      <>
                        <span>Input {formatCompactNumber(row.input_tokens)} ({formatPct((row.input_tokens / row.tokenTotal) * 100)})</span>
                        <span>Output {formatCompactNumber(row.output_tokens)} ({formatPct((row.output_tokens / row.tokenTotal) * 100)})</span>
                        <span>Cached {formatCompactNumber(row.cached_tokens)} ({formatPct((row.cached_tokens / row.tokenTotal) * 100)})</span>
                        <span className="text-ink-2">Total {formatCompactNumber(row.tokenTotal)}</span>
                      </>
                    ) : 'No tokens recorded'}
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

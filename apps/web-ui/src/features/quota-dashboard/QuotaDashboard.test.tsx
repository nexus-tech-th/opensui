import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it } from 'vitest';
import { installFakeDaemon, json, renderWithWorkspace, type FakeDaemon } from '../../test/fake-daemon';
import { QuotaDashboard } from './QuotaDashboard';

let daemon: FakeDaemon;

beforeEach(() => {
  daemon = installFakeDaemon();
});

async function renderLive() {
  const harness = renderWithWorkspace(<QuotaDashboard />);
  await harness.ready('live');
  return harness;
}

function quotaLimit(accountId: string, usedPct: number) {
  return {
    provider_id: 'claude-code',
    account_id: accountId,
    label: accountId,
    account_email: null,
    used_pct: usedPct,
    remaining_pct: 100 - usedPct,
    human_reserve_pct: 20,
    effective_human_reserve_pct: 20,
    burn_rate_pct_per_hour: 1,
    reset_at: null,
    status: 'ok',
    active_model: 'claude-opus-5-5',
  };
}

describe('QuotaDashboard live probe', () => {
  it('probes quota now and reports the daemon probed_at time plus real ok/total account counts', async () => {
    daemon.on('GET /api/quota/limits', () => json({ providers: [quotaLimit('acct-a', 20), quotaLimit('acct-b', 40)], global_human_reserve_pct: 20 }));
    daemon.on('POST /api/quota/probe', () => json({
      probed_at: '2026-11-28T10:15:00.000Z',
      account_count: 2,
      ok_count: 2,
      accounts: [
        { account_id: 'acct-a', provider: 'claude-code', ok: true, error: null },
        { account_id: 'acct-b', provider: 'claude-code', ok: true, error: null },
      ],
    }));
    await renderLive();

    const probe = screen.getByRole('button', { name: 'Probe Quota Now' }) as HTMLButtonElement;
    expect(probe.disabled).toBe(false);
    await act(async () => {
      fireEvent.click(probe);
    });

    await waitFor(() => expect(daemon.callsTo('POST', '/api/quota/probe')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/quota/probe')[0].body).toEqual({});
    expect((await screen.findByText(/^Last probe /)).textContent).toContain('2026-11-28 10:15:00 UTC');
    expect(screen.getByText('2/2 accounts OK')).toBeTruthy();
  });

  it('surfaces per-account probe failures honestly instead of reporting clean success', async () => {
    daemon.on('POST /api/quota/probe', () => json({
      probed_at: '2026-11-28T10:20:00.000Z',
      account_count: 2,
      ok_count: 1,
      accounts: [
        { account_id: 'acct-a', provider: 'claude-code', ok: true, error: null },
        { account_id: 'acct-b', provider: 'codex', ok: false, error: 'rate limited by upstream' },
      ],
    }));
    await renderLive();

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Probe Quota Now' }));
    });
    expect(await screen.findByText('1/2 accounts OK')).toBeTruthy();
    expect(screen.getByRole('alert').textContent).toContain('rate limited by upstream');
  });

  it('reports offline queued probes honestly instead of claiming completed measurement', async () => {
    await renderLive();
    daemon.setOffline(true);

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Probe Quota Now' }));
    });
    expect(await screen.findByText(/Probe queued offline/)).toBeTruthy();
    expect(screen.queryByText(/^Last probe /)).toBeNull();
  });
});

describe('QuotaDashboard spend visualization', () => {
  it('draws proportional monthly spend segments and honest token/cache-efficiency readouts', async () => {
    daemon.on('GET /api/quota/costs', () => json({
      total_usd_today: 4,
      total_usd_month: 100,
      by_provider: [
        { provider_id: 'claude-code', input_tokens: 100, output_tokens: 50, cached_tokens: 300, cost_usd: 75 },
        { provider_id: 'codex', input_tokens: 50, output_tokens: 25, cached_tokens: 0, cost_usd: 25 },
      ],
    }));
    await renderLive();

    const chart = screen.getByRole('img', { name: /Monthly spend share:/ });
    expect(chart.getAttribute('aria-label')).toContain('claude-code 75%');
    expect(chart.getAttribute('aria-label')).toContain('codex 25%');
    expect(document.querySelector<HTMLElement>('[data-spend-segment="claude-code"]')?.style.width).toBe('75%');
    expect(document.querySelector<HTMLElement>('[data-spend-segment="codex"]')?.style.width).toBe('25%');

    expect(document.querySelector<HTMLElement>('[data-token-segment="claude-code:input"]')?.style.width).toBe('22.2%');
    expect(document.querySelector<HTMLElement>('[data-token-segment="claude-code:output"]')?.style.width).toBe('11.1%');
    expect(document.querySelector<HTMLElement>('[data-token-segment="claude-code:cached"]')?.style.width).toBe('66.7%');
    expect(screen.getByText('75% cache hit efficiency')).toBeTruthy();
    expect(screen.getByText('0% cache hit efficiency')).toBeTruthy();
    expect(screen.getAllByText(/\b100\b/).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/\b300\b/).length).toBeGreaterThan(0);
  });
});

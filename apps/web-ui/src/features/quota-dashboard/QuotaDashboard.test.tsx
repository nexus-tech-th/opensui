import { act, fireEvent, screen, waitFor } from '@testing-library/react';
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

function quotaLimit(accountId: string, usedPct: number, overrides: Record<string, unknown> = {}) {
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
    ...overrides,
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

    const probe = screen.getByRole('button', { name: 'Probe quota now' }) as HTMLButtonElement;
    expect(probe.disabled).toBe(false);
    await act(async () => {
      fireEvent.click(probe);
    });

    await waitFor(() => expect(daemon.callsTo('POST', '/api/quota/probe')).toHaveLength(1));
    expect(daemon.callsTo('POST', '/api/quota/probe')[0].body).toEqual({});
    expect((await screen.findByText(/^Last probe /)).textContent).toContain('2026-11-28 10:15 UTC');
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
      fireEvent.click(screen.getByRole('button', { name: 'Probe quota now' }));
    });
    expect(await screen.findByText('1/2 accounts OK')).toBeTruthy();
    expect(screen.getByRole('alert').textContent).toContain('rate limited by upstream');
  });

  it('reports offline queued probes honestly instead of claiming completed measurement', async () => {
    await renderLive();
    daemon.setOffline(true);

    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Probe quota now' }));
    });
    expect(await screen.findByText(/Probe queued offline/)).toBeTruthy();
    expect(screen.queryByText(/^Last probe /)).toBeNull();
  });
});

describe('QuotaDashboard quota meters', () => {
  it('uses sentence-case statuses and honest fallback copy for invalid or unknown measurements', async () => {
    daemon.on('GET /api/quota/limits', () => json({
      providers: [
        quotaLimit('near-ceiling', 73, { status: 'near_autonomous_ceiling', reset_at: 'not-a-date' }),
        quotaLimit('mystery', 42, { status: 'unknown' }),
      ],
      global_human_reserve_pct: 20,
    }));
    await renderLive();

    expect(screen.getByText('Near autonomous ceiling')).toBeTruthy();
    expect(screen.getByText('Reset time unavailable')).toBeTruthy();
    expect(screen.getByText('Not measured yet')).toBeTruthy();
    expect(document.body.textContent).not.toContain('NaN');
    expect(screen.getByRole('progressbar', { name: 'mystery quota used' }).getAttribute('aria-valuenow')).toBeNull();
  });

  it('marks reserve use as severe and keeps long provider, model, and account text breakable', async () => {
    const label = 'A very long provider account name that must not crush the card layout';
    daemon.on('GET /api/quota/limits', () => json({
      providers: [quotaLimit('over-ceiling', 92, {
        label,
        status: 'exhausted',
        active_model: 'claude-opus-5-5-with-an-unusually-long-model-identifier',
        account_email: 'averylongworkspaceaccountname@example-company.com',
      })],
      global_human_reserve_pct: 20,
    }));
    await renderLive();

    // 92% used against an 80% ceiling: 12 of the 20 reserve points are spent, and the copy says so.
    expect(screen.getByText('Using your reserve: 8% of 20% left')).toBeTruthy();
    expect(screen.getByText('Exhausted').closest('.chip')?.getAttribute('data-tone')).toBe('bad');
    expect(screen.getByRole('heading', { name: label }).className).toContain('break-words');
    expect(screen.getByRole('progressbar', { name: `${label} quota used` }).children).toHaveLength(4);
  });
});

describe('QuotaDashboard panel states', () => {
  it('shows honest loading copy, then warm empty states when no telemetry exists', async () => {
    const harness = renderWithWorkspace(<QuotaDashboard />);

    expect(screen.getByText('Measuring provider quota…')).toBeTruthy();
    expect(screen.getByText('Loading the cost ledger…')).toBeTruthy();

    await harness.ready('live');
    expect(await screen.findByText('No quota telemetry yet')).toBeTruthy();
    expect(screen.getByText('No spend recorded yet')).toBeTruthy();
  });

  it('keeps a quota endpoint failure scoped to its panel and can recover with retry', async () => {
    let fail = true;
    daemon.on('GET /api/quota/limits', () => fail
      ? json({ error: 'quota database locked' }, 500)
      : json({ providers: [], global_human_reserve_pct: 20 }));
    await renderLive();

    expect(await screen.findByText('Couldn’t load quota limits')).toBeTruthy();
    expect(screen.getByText('No spend recorded yet')).toBeTruthy();

    fail = false;
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    });
    expect(await screen.findByText('No quota telemetry yet')).toBeTruthy();
  });
});

describe('Smart router simulator', () => {
  it('previews a route decision with the provider, reason, reserve, and fallback path', async () => {
    daemon.on('POST /api/router/route', () => json({
      provider_id: 'codex',
      model_id: 'gpt-5-codex',
      reason: 'Codex has the cheapest healthy quota window for this implementation task.',
      fallback_chain: ['claude-code', 'gemini'],
      reserved_human_headroom_pct: 20,
    }));
    await renderLive();

    expect(screen.getByText('Ready when you are')).toBeTruthy();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: 'Preview smart route' }));
    });

    expect(await screen.findByText('Recommended route')).toBeTruthy();
    expect(screen.getByText('gpt-5-codex')).toBeTruthy();
    expect(screen.getByText('20% kept for you')).toBeTruthy();
    expect(screen.getByText('Fallback 1')).toBeTruthy();
    expect(screen.getByText('Fallback 2')).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/router/route')[0].body).toEqual({ task_kind: 'implementation', prompt_tokens: 24000, require_reasoning: false });
  });

  it('validates prompt tokens before calling the router', async () => {
    await renderLive();

    fireEvent.change(screen.getByLabelText('Prompt tokens'), { target: { value: '12.5' } });
    const preview = screen.getByRole('button', { name: 'Preview smart route' }) as HTMLButtonElement;
    expect(preview.disabled).toBe(true);
    expect(screen.getByText('Enter a whole number of tokens (0 or more).')).toBeTruthy();
    expect(daemon.callsTo('POST', '/api/router/route')).toHaveLength(0);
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
    expect(screen.getByText('75% hit rate')).toBeTruthy();
    expect(screen.getByText('0% hit rate')).toBeTruthy();
    expect(screen.getAllByText(/\b100\b/).length).toBeGreaterThan(0);
    expect(screen.getAllByText(/\b300\b/).length).toBeGreaterThan(0);
  });

  it('explains unattributed monthly spend instead of leaving a mystery grey segment', async () => {
    daemon.on('GET /api/quota/costs', () => json({
      total_usd_today: 10,
      total_usd_month: 100,
      by_provider: [
        { provider_id: 'claude-code', input_tokens: 100, output_tokens: 50, cached_tokens: 0, cost_usd: 25 },
      ],
    }));
    await renderLive();

    expect(document.querySelector<HTMLElement>('[data-spend-segment="unattributed"]')?.style.width).toBe('75%');
    const note = screen.getByText(/is included in the monthly total/);
    expect(note.textContent).toContain('$75.00');
    expect(note.textContent).toContain('75%');
  });

  it('flags provider rows that add up to more than the reported monthly total', async () => {
    daemon.on('GET /api/quota/costs', () => json({
      total_usd_today: 10,
      total_usd_month: 100,
      by_provider: [
        { provider_id: 'claude-code', input_tokens: 100, output_tokens: 50, cached_tokens: 0, cost_usd: 90 },
        { provider_id: 'codex', input_tokens: 100, output_tokens: 50, cached_tokens: 0, cost_usd: 60 },
      ],
    }));
    await renderLive();

    expect(screen.getByText('Provider total mismatch:')).toBeTruthy();
    const note = screen.getByText(/shares use the provider total/);
    expect(note.textContent).toContain('$50.00');
    expect(note.textContent).toContain('50% over it');
  });

  it('does not invent a percentage when provider rows cost money but no monthly total is reported', async () => {
    daemon.on('GET /api/quota/costs', () => json({
      total_usd_today: 0,
      total_usd_month: 0,
      by_provider: [{ provider_id: 'claude-code', input_tokens: 100, output_tokens: 50, cached_tokens: 0, cost_usd: 10 }],
    }));
    await renderLive();

    const note = screen.getByText(/shares use the provider total/);
    expect(note.textContent).toContain('$10.00');
    expect(note.textContent).toContain('while the daemon reports no monthly total');
    expect(note.textContent).not.toMatch(/% over it/);
  });

});

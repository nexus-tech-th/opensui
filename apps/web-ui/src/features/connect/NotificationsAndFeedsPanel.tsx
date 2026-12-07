import { useCallback, useEffect, useRef, useState } from 'react';
import { Bell, CalendarClock, Check, CloudOff, Copy, Plus, RefreshCw, Rss, ShieldCheck, Trash2 } from 'lucide-react';
import { EmptyState } from '../../components/ui/EmptyState';
import { api } from '../../lib/api';
import { currentRuntimeConfig } from '../../lib/runtime-config';
import { cx, timeAgo } from '../../lib/utils';
import { useWorkspace } from '../../state/workspace';
import type { IcsFeedTokenDto, NotificationWebhookDto, NotificationWebhookKind } from '../../types/protocol';
import { copyText } from '../../lib/clipboard';

const WEBHOOK_KINDS: NotificationWebhookKind[] = ['telegram', 'discord', 'slack', 'generic'];

interface MintedFeed {
  id: string;
  label: string;
  url: string;
}

function errorMessage(error: unknown, fallback: string, secrets: Array<string | undefined> = []): string {
  let message = error instanceof Error && error.message ? error.message : fallback;
  for (const secret of secrets) {
    if (secret && secret.length >= 4) message = message.split(secret).join('[redacted]');
  }
  return message;
}

function webhookTone(kind: NotificationWebhookKind): 'accent' | 'iris' | 'good' | 'warn' {
  if (kind === 'telegram') return 'accent';
  if (kind === 'discord') return 'iris';
  if (kind === 'slack') return 'good';
  return 'warn';
}

function sanitizeListedIcsToken(item: IcsFeedTokenDto): IcsFeedTokenDto {
  return {
    id: item.id,
    agent_id: item.agent_id,
    label: item.label ?? null,
    expires_at: item.expires_at ?? null,
    created_at: item.created_at,
    revoked_at: item.revoked_at ?? null,
    revoked: item.revoked === true || Boolean(item.revoked_at),
  };
}

function unwrapMintedIcsToken(item: IcsFeedTokenDto): IcsFeedTokenDto {
  const nested = (item as IcsFeedTokenDto & { ics_token?: IcsFeedTokenDto }).ics_token;
  if (!nested) return item;
  return {
    ...nested,
    ...Object.fromEntries(Object.entries(item).filter(([, value]) => value !== undefined)),
  } as IcsFeedTokenDto;
}

export function icsSubscriptionUrl(feedPath: string | null | undefined, rawToken: string | null | undefined): string | null {
  const path = feedPath?.trim() || (rawToken ? `/routines/${rawToken}.ics` : '');
  if (!path) return null;
  if (/^[a-z][a-z0-9+.-]*:/i.test(path)) return path;
  try {
    const base = currentRuntimeConfig().baseUrl || window.location.origin;
    return new URL(path, base).toString();
  } catch {
    return path;
  }
}

export function truncateFingerprint(id: string): string {
  return id.length > 12 ? `${id.slice(0, 6)}…${id.slice(-4)}` : id;
}

export function formatIcsExpiry(expiresAt: string, nowMs = Date.now()): { label: string; expired: boolean } {
  const ts = Date.parse(expiresAt);
  if (Number.isNaN(ts)) return { label: `expires ${expiresAt}`, expired: false };
  const deltaSec = Math.round((ts - nowMs) / 1000);
  if (deltaSec <= 0) return { label: `expired ${timeAgo(expiresAt)}`, expired: true };
  if (deltaSec < 60) return { label: 'expires in <1m', expired: false };
  if (deltaSec < 3600) return { label: `expires in ${Math.round(deltaSec / 60)}m`, expired: false };
  if (deltaSec < 86400) return { label: `expires in ${Math.round(deltaSec / 3600)}h`, expired: false };
  return { label: `expires in ${Math.round(deltaSec / 86400)}d`, expired: false };
}

export function NotificationWebhooksCard() {
  const { state, notify } = useWorkspace();
  const live = state.connectionMode === 'live';
  const [webhooks, setWebhooks] = useState<NotificationWebhookDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [creating, setCreating] = useState(false);
  const [deletingId, setDeletingId] = useState<string | null>(null);
  const [kind, setKind] = useState<NotificationWebhookKind>('slack');
  const [label, setLabel] = useState('');
  const [error, setError] = useState<string | null>(null);
  const urlRef = useRef<HTMLInputElement>(null);

  const loadWebhooks = useCallback(async () => {
    if (!live) return false;
    setLoading(true);
    setError(null);
    try {
      setWebhooks(await api.listNotificationWebhooks());
      return true;
    } catch (loadError) {
      setError(errorMessage(loadError, 'Unable to load notification webhooks.'));
      return false;
    } finally {
      setLoading(false);
    }
  }, [live]);

  useEffect(() => {
    if (!live) return;
    void loadWebhooks();
  }, [live, loadWebhooks]);

  const createWebhook = async () => {
    const input = urlRef.current;
    const url = input?.value.trim() ?? '';
    if (input) input.value = '';
    const trimmedLabel = label.trim();
    if (!url || !trimmedLabel) return;
    setCreating(true);
    setError(null);
    try {
      await api.createNotificationWebhook({ kind, label: trimmedLabel, url, enabled: true });
      setLabel('');
      notify(`Notification webhook “${trimmedLabel}” saved.`, 'success');
      await loadWebhooks();
    } catch (createError) {
      setError(errorMessage(createError, 'Unable to save the notification webhook.', [url]));
    } finally {
      setCreating(false);
    }
  };

  const deleteWebhook = async (webhook: NotificationWebhookDto) => {
    setDeletingId(webhook.id);
    setError(null);
    try {
      await api.deleteNotificationWebhook(webhook.id);
      setWebhooks((current) => current.filter((item) => item.id !== webhook.id));
      notify(`Notification webhook “${webhook.label}” removed.`, 'success');
    } catch (deleteError) {
      setError(errorMessage(deleteError, 'Unable to delete the notification webhook.'));
    } finally {
      setDeletingId(null);
    }
  };

  return (
    <section className="card overflow-hidden">
      <div className="flex items-start justify-between gap-2 px-3.5 pt-3 pb-2.5">
        <div>
          <h2 className="section-title flex items-center gap-2"><Bell className="size-4 text-accent" /> Notification webhooks</h2>
          <div className="hint mt-0.5">Needs-you alerts sent through vault-held URLs.</div>
        </div>
        <button type="button" onClick={() => void loadWebhooks()} disabled={!live || loading} className="ghost-button h-8 px-2.5">
          <RefreshCw className={cx('size-3.5', loading && 'animate-spin')} /> Refresh
        </button>
      </div>

      <form
        className="border-y border-line bg-sunken px-3.5 py-3"
        onSubmit={(event) => {
          event.preventDefault();
          void createWebhook();
        }}
      >
        <div className="grid gap-2.5 sm:grid-cols-[130px_minmax(0,1fr)]">
          <label className="field-label">Kind
            <select value={kind} onChange={(event) => setKind(event.target.value as NotificationWebhookKind)} className="field">
              {WEBHOOK_KINDS.map((item) => <option key={item} value={item}>{item}</option>)}
            </select>
          </label>
          <label className="field-label">Label
            <input value={label} onChange={(event) => setLabel(event.target.value)} placeholder="Ops phone" required className="field" />
          </label>
        </div>
        <label className="field-label mt-2.5">Webhook URL
          <input ref={urlRef} type="password" required minLength={8} autoComplete="off" spellCheck={false} placeholder="https://…" className="field font-mono" />
        </label>
        <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2">
          <p className="hint flex min-w-0 flex-1 items-start gap-1.5">
            <ShieldCheck className="mt-0.5 size-3.5 shrink-0 text-good" />
            <span>The URL is sent once to the Rust vault, cleared here immediately, and never held in React state or shown again.</span>
          </p>
          <button type="submit" disabled={!live || creating || !label.trim()} className="cute-button max-md:min-h-11">
            <Plus className="size-3.5" /> {creating ? 'Saving…' : 'Add webhook'}
          </button>
        </div>
        {!live && (
          <p className="hint mt-2 flex items-start gap-1.5">
            <CloudOff className="mt-0.5 size-3.5 shrink-0 text-warn" />
            <span>Offline demo — connect to a live daemon before adding webhooks.</span>
          </p>
        )}
      </form>

      {error && <div role="alert" className="mx-3.5 mt-3 inset px-3 py-2 text-[13px] text-bad">{error}</div>}
      <div className="mt-3 divide-y divide-line border-t border-line">
        {webhooks.map((webhook) => (
          <article key={webhook.id} className="flex flex-wrap items-center gap-3 px-3.5 py-3">
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-1.5">
                <h3 className="min-w-0 break-words text-[13.5px] font-semibold text-ink">{webhook.label}</h3>
                <span className="chip" data-tone={webhookTone(webhook.kind)}>{webhook.kind}</span>
                <span className="chip" data-tone={webhook.enabled ? 'good' : undefined}>{webhook.enabled ? 'enabled' : 'disabled'}</span>
              </div>
              <div className="mt-1 text-[11.5px] text-ink-3">
                created {timeAgo(webhook.created_at)} · vault reference hidden
              </div>
            </div>
            <button type="button" disabled={deletingId === webhook.id} onClick={() => void deleteWebhook(webhook)} className="outline-button ml-auto max-md:min-h-11" data-tone="bad">
              <Trash2 className="size-3.5" /> {deletingId === webhook.id ? 'Deleting…' : 'Delete'}
            </button>
          </article>
        ))}
      </div>
      {live && !loading && webhooks.length === 0 && !error && (
        <EmptyState title="No notification webhooks" mascot="cozy" className="m-3 shadow-none">
          Add a Telegram, Discord, Slack, or generic webhook when you want needs-you alerts off-screen.
        </EmptyState>
      )}
    </section>
  );
}

export function PrivateIcsFeedsCard() {
  const { state, notify } = useWorkspace();
  const live = state.connectionMode === 'live';
  const agents = state.agents.filter((agent) => !agent.hidden_at);
  const [tokens, setTokens] = useState<IcsFeedTokenDto[]>([]);
  const [loading, setLoading] = useState(false);
  const [minting, setMinting] = useState(false);
  const [revokingId, setRevokingId] = useState<string | null>(null);
  const [label, setLabel] = useState('Personal calendar');
  const [agentId, setAgentId] = useState('');
  const [oneTime, setOneTime] = useState<MintedFeed | null>(null);
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!agentId && agents[0]) setAgentId(agents[0].id);
  }, [agentId, agents]);

  const loadTokens = useCallback(async () => {
    if (!live) return false;
    setLoading(true);
    setError(null);
    try {
      const listed = await api.listIcsTokens();
      setTokens(listed.map(sanitizeListedIcsToken));
      return true;
    } catch (loadError) {
      setError(errorMessage(loadError, 'Unable to load private calendar feed tokens.'));
      return false;
    } finally {
      setLoading(false);
    }
  }, [live]);

  useEffect(() => {
    if (!live) return;
    void loadTokens();
  }, [live, loadTokens]);

  const mintToken = async () => {
    const trimmedLabel = label.trim();
    setMinting(true);
    setError(null);
    setCopied(false);
    try {
      const minted = unwrapMintedIcsToken(await api.createIcsToken({ agent_id: agentId || undefined, label: trimmedLabel || undefined }));
      const url = icsSubscriptionUrl(minted.feed_path, minted.token);
      if (url) {
        setOneTime({ id: minted.id, label: minted.label || trimmedLabel || 'calendar feed', url });
      } else {
        notify('The daemon minted a token but returned no feed path to display.', 'error');
      }
      await loadTokens();
    } catch (mintError) {
      setError(errorMessage(mintError, 'Unable to mint the private calendar feed token.'));
    } finally {
      setMinting(false);
    }
  };

  const copyFeedUrl = async () => {
    if (!oneTime) return;
    if (await copyText(oneTime.url)) {
      setCopied(true);
      notify('Private calendar feed URL copied.', 'success');
    } else {
      notify('Could not copy the feed URL.', 'error');
    }
  };

  const revokeToken = async (item: IcsFeedTokenDto) => {
    setRevokingId(item.id);
    setError(null);
    try {
      await api.revokeIcsToken(item.id);
      setTokens((current) => current.map((token) => token.id === item.id ? { ...token, revoked: true, revoked_at: new Date().toISOString() } : token));
      if (oneTime?.id === item.id) setOneTime(null);
      notify('Private calendar feed token revoked.', 'success');
    } catch (revokeError) {
      setError(errorMessage(revokeError, 'Unable to revoke the calendar feed token.'));
    } finally {
      setRevokingId(null);
    }
  };

  return (
    <section className="card overflow-hidden">
      <div className="flex items-start justify-between gap-2 px-3.5 pt-3 pb-2.5">
        <div>
          <h2 className="section-title flex items-center gap-2"><CalendarClock className="size-4 text-iris" /> Private ICS calendar feeds</h2>
          <div className="hint mt-0.5">Loopback calendar subscriptions keyed by opaque one-time tokens.</div>
        </div>
        <button type="button" onClick={() => void loadTokens()} disabled={!live || loading} className="ghost-button h-8 px-2.5">
          <RefreshCw className={cx('size-3.5', loading && 'animate-spin')} /> Refresh
        </button>
      </div>

      <div className="border-y border-line bg-sunken px-3.5 py-3">
        <div className="grid gap-2.5 sm:grid-cols-2">
          <label className="field-label">Droplet
            <select value={agentId} onChange={(event) => setAgentId(event.target.value)} className="field" disabled={agents.length === 0}>
              {agents.map((agent) => <option key={agent.id} value={agent.id}>{agent.name}</option>)}
              {agents.length === 0 && <option value="">No droplets</option>}
            </select>
          </label>
          <label className="field-label">Feed label
            <input value={label} onChange={(event) => setLabel(event.target.value)} placeholder="Personal calendar" className="field" />
          </label>
          <div className="flex sm:col-span-2 sm:justify-end">
            <button type="button" onClick={() => void mintToken()} disabled={!live || minting || agents.length === 0} className="cute-button h-9 w-full max-md:min-h-11 sm:w-auto">
              <Rss className="size-3.5" /> {minting ? 'Minting…' : 'Mint feed token'}
            </button>
          </div>
        </div>
        <p className="hint mt-2">The subscription URL contains its bearer token because calendar apps cannot send headers. Copy it once, store it only in your calendar app, then hide it.</p>
        {!live && (
          <p className="hint mt-2 flex items-start gap-1.5">
            <CloudOff className="mt-0.5 size-3.5 shrink-0 text-warn" />
            <span>Offline demo — connect to a live daemon before minting feed tokens.</span>
          </p>
        )}
      </div>

      {oneTime && (
        <div className="mx-3.5 mt-3 rounded-xl border border-warn bg-warn-soft p-3" role="status">
          <div className="flex flex-wrap items-start justify-between gap-2">
            <div className="min-w-0 flex-1">
              <div className="text-[13px] font-semibold text-warn">Copy {oneTime.label} now — shown exactly once</div>
              <div className="mt-2 inset break-all px-2.5 py-2 font-mono text-[11.5px] text-ink" data-testid="one-time-ics-url">{oneTime.url}</div>
            </div>
            <div className="flex shrink-0 gap-1.5">
              <button type="button" onClick={() => void copyFeedUrl()} className="outline-button max-md:min-h-11 max-md:flex-1" aria-label="Copy feed URL">
                {copied ? <Check className="size-3.5 text-good" /> : <Copy className="size-3.5" />} Copy
              </button>
              <button type="button" onClick={() => setOneTime(null)} className="cute-button max-md:min-h-11 max-md:flex-1">Done — hide URL</button>
            </div>
          </div>
        </div>
      )}

      {error && <div role="alert" className="mx-3.5 mt-3 inset px-3 py-2 text-[13px] text-bad">{error}</div>}
      <div className="mt-3 divide-y divide-line border-t border-line">
        {tokens.map((item) => {
          const revoked = item.revoked === true || Boolean(item.revoked_at);
          const expiry = item.expires_at ? formatIcsExpiry(item.expires_at) : null;
          const expired = Boolean(expiry?.expired);
          const statusLabel = revoked ? 'revoked' : expired ? 'expired' : 'active';
          const statusTone = revoked ? undefined : expired ? 'warn' : 'good';
          return (
            <article key={item.id} className={cx('flex flex-wrap items-center gap-3 px-3.5 py-3', (revoked || expired) && 'opacity-65')}>
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-1.5">
                  <h3 className="min-w-0 break-words text-[13.5px] font-semibold text-ink">{item.label || 'calendar feed'}</h3>
                  <span className="chip" data-tone={statusTone}>{statusLabel}</span>
                  <span className="chip font-mono" title={`Token reference ${item.id}`}>{truncateFingerprint(item.id)}</span>
                </div>
                <div className="mt-1 flex flex-wrap gap-x-2 gap-y-0.5 text-[11.5px] text-ink-3">
                  <span>droplet {agents.find((agent) => agent.id === item.agent_id)?.name ?? item.agent_id}</span>
                  <span>created {timeAgo(item.created_at)}</span>
                  {expiry && <span>{expiry.label}</span>}
                  {item.revoked_at && <span>revoked {timeAgo(item.revoked_at)}</span>}
                </div>
              </div>
              {!revoked && (
                <button type="button" disabled={revokingId === item.id} onClick={() => void revokeToken(item)} className="outline-button ml-auto max-md:min-h-11" data-tone="bad">
                  {revokingId === item.id ? 'Revoking…' : 'Revoke'}
                </button>
              )}
            </article>
          );
        })}
      </div>
      {live && !loading && tokens.length === 0 && !error && (
        <EmptyState title="No private calendar feeds" mascot="calm" className="m-3 shadow-none">
          Mint a feed token to subscribe your calendar app to routine wakeups without exposing prompts or repository content.
        </EmptyState>
      )}
    </section>
  );
}

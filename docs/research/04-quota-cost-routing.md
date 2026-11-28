# Research & Design Notes 04 — AI Quota Telemetry, Rate-Limit Intelligence, Cost Governance & Smart Routing

เอกสารนี้เป็นผลรีเสิร์ชและพิมพ์เขียวการออกแบบ **OpenSUI Quota Intelligence & Smart Model Router (`opensui-quota` / `opensui-router`)** สำหรับ Master Specification v3.0 โดยศึกษาจากซอร์สสาธารณะของ **T3 Code (`pingdotgg/t3code`)**, **OpenBot (`nightly-labs/openbot`)**, Coding Harness หลัก (Claude Code, Codex, Gemini CLI, OpenCode) และเอกสารทางการของผู้ให้บริการ เพื่อให้ OpenSUI วัดโควตา/ต้นทุนได้ละเอียดระดับ Per-Turn และใช้ข้อมูลนั้นขับเคลื่อน Agent 24/7 โดยไม่ดูดโควต้าของผู้ใช้จนหมด

> **ขอบเขตการใช้ข้อมูล:** ใช้เฉพาะเอกสารและซอร์สสาธารณะบนเว็บ/GitHub เท่านั้น ไม่ได้ตรวจ process หรือ service ที่ไม่ได้เปิดเผยบนเครื่อง host  
> **Source snapshot ที่อ่าน:** T3 Code commit [`685b40de126f3c1ef4d12a03cf3720b9007538ff`](https://github.com/pingdotgg/t3code/tree/685b40de126f3c1ef4d12a03cf3720b9007538ff), OpenBot commit [`57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d`](https://github.com/nightly-labs/openbot/tree/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d)

---

# 01 — Executive Summary (สรุปเชิงบริหาร)

1. **T3 Code เป็นแบบอยู่ที่ดีที่สุดของ “Usage & Quota Telemetry”** เพราะแยก 2 แกนชัดเจน:
   - **Historical Usage Analytics:** สแกน local provider transcripts ของ Codex, Claude Code, Grok, OpenCode, Antigravity, Pi, Muse, Cursor แล้ว aggregate เป็น token/cost/cache analytics รายวัน/รายชั่วโมง โดยแยก `uncachedInputTokens`, `cachedInputTokens`, `cacheCreationTokens`, `outputTokens`, `reasoningTokens`, `costUsd`, `cacheSavingsUsd`, `costSource` (`providerReported` / `modelPriced` / `unpriced`)
   - **Subscription Limit Telemetry:** probe quota ของแต่ละ provider แล้ว normalize เป็น `ServerProviderUsageWindow` ร่วมกัน: `id`, `kind` (`session` / `weekly` / `monthly` / `other`), `usedPercent`, `resetsAt`, `windowDurationMins`, `modelIds`, `providerIds` พร้อม pooled multi-account view, reset countdown, pace (`ahead` / `on` / `under`) และ reset credits
2. **OpenBot เป็นแบบอยู่ที่ดีที่สุดของ “Rate-Limit Operational Recovery”** เพราะมี `UsageLimitGate` ที่จำสถานะ limit ตาม key `(provider, accountId, model)`, hold agent ที่ใช้โมเดลเดียวกัน, recheck ทุก 15 นาที, grace period 30 วินาทีหลัง reset, cooldown provider failure 10 นาที, exponential hold สำหรับ credential refusal และปลุก queue กลับอัตโนมัติเมื่อ quota คลาย
3. **OpenBot มี backup model chain ที่ลึกกว่า T3 Code** — contract รองรับ `backupModels: { automatic, order[<=8] }` และ `usageLimitReturn`; failover causes ครอบคลุม `billing`, `usage_limit`, `provider_unavailable`, `rate_limit`, `authentication`, `network`, `timeout`, `empty_answer`, `model_not_found`, `invalid_request`, `provider_internal_error` โดยบาง cause ใช้ backup เพื่อ “เริ่มงานใหม่” และบาง cause ใช้ backup เพื่อ “continue work steps เดิมต่อ” ได้
4. **T3 Code มี Usage-Limit Recovery State Machine ที่สะอาดกว่า** — สร้าง idempotent command `limit-arm:<thread>:<run>:<reset>` และ `limit-resume:<...>` โดยข้อความปลุกไม่ปลอมเป็น user (`createdBy: "agent", creationSource: "server"`), ไม่ arm reset ที่หมดอายุไปแล้ว, ไม่ resume ถ้า thread settled/archived/pending runtime request และกัน clock skew ด้วย overdue window 24 ชั่วโมง
5. **OpenSUI ควรรวมจุดแข็งทั้งสองโลก และเพิ่ม Governance ที่ทั้งคู่ยังไม่มีครบ** ได้แก่ exact per-turn ledger ที่ผูก `agent_id`, `thread_id`, `mission_id`, `ticket_id`, `pr_url`, `provider_account_id`, multi-account smart routing, budget guard 70/85/95%, interactive reserve buffer 20%, cost-per-PR / cost-per-mission scorecard และ quota-aware batch scheduler ที่เลื่อนงานหนักไปหลัง reset window

---

# 02 — ผลรีเสิร์ช T3 Code: Usage Analytics, Quota Windows และ Auto-Recovery

## 2.1 Usage Analytics: Token, Cache, Cost และ Local Transcript Scanning

จากเอกสาร [`docs/user/usage.md`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/usage.md) และ implementation ใน `apps/server/src/usage` พบว่า T3 Code ออกแบบ Usage Page ให้ตอบคำถาม 4 เรื่องพร้อมกัน:

1. **ใช้ token ไปเท่าไร** แยกตาม provider/model/day/hour
2. **cache ช่วยประหยัดไปเท่าไร** (`cacheSavingsUsd`) และ cache-hit mix เป็นอย่างไร
3. **ถ้าเทียบเป็น API-equivalent cost จะเป็นเงินเท่าไร** — ไม่ใช่ subscription bill จริง
4. **ข้อมูลมาจากไหนและเชื่อถือได้แค่ไหน** — `sources` บอก `scannedFiles`, `skippedFiles`, `malformedRecords`, `distinctSessions`, `status` (`ok` / `missing` / `partial` / `failed`)

### Token Taxonomy ที่ควรคัดลอก

Contract [`packages/contracts/src/usage.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/packages/contracts/src/usage.ts) กำหนด `UsageTokenTotals` ไว้ชัดเจน:

- `uncachedInputTokens`
- `cachedInputTokens`
- `cacheCreationTokens`
- `outputTokens`
- `reasoningTokens` — **เป็น subset ของ output แล้ว ห้าม charge ซ้ำ**

และแยก cost source เป็น:

- `providerReported` — provider transcript มี cost จริง เช่น Claude transcript field `costUSD`
- `modelPriced` — คำนวณจาก rate table
- `unpriced` — ไม่มีราคาหรือโมเดลไม่ควรเดาราคา

### Claude transcript parser

[`apps/server/src/provider/Drivers/claudeUsage.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/apps/server/src/provider/Drivers/claudeUsage.ts) อ่าน Claude Code transcript จาก `CLAUDE_CONFIG_DIR` หรือ `~/.claude/projects` แล้ว parse เฉพาะ assistant records ที่มี `message.usage`:

- `input_tokens` ➔ `uncachedInputTokens`
- `cache_read_input_tokens` ➔ `cachedInputTokens`
- `cache_creation_input_tokens` ➔ `cacheCreationTokens`
- `output_tokens` ➔ `outputTokens`
- Claude ไม่แยก reasoning token ใน transcript จึงตั้ง `reasoningTokens = 0`
- ใช้ `message.id + requestId` เป็น `dedupeKey` เพราะ assistant content blocks หลาย block อาจซ้ำ usage เดียวกัน
- รองรับ nested advisor iterations เป็น record แยกต่างหากภายใต้โมเดล advisor

### Codex transcript parser

[`apps/server/src/provider/Drivers/codexUsage.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/apps/server/src/provider/Drivers/codexUsage.ts) ซับซ้อนกว่า เพราะ Codex มีทั้ง legacy cumulative `token_count` และ request-ledger `token_usage_record`:

- Codex รายงาน `input_tokens` **รวม cached input และ cache write อยู่ข้างใน** จึงคำนวณ `uncachedInputTokens = input - cached_input - cache_write_input`
- `reasoning_output_tokens` เป็น subset ของ `output_tokens`
- ต้องแก้ปัญหา cumulative counter rewind เมื่อ resume/fork/compaction และ dedupe fork-copied history
- ถ้ามี `response_id` ใน request ledger จะใช้เป็น `dedupeKey` เพราะถือเป็น authoritative billing record
- แยก speed/service tier (`standard`, `fast`, `ultrafast`) เพื่อคิด surcharge ถูกต้อง

### Cost pricing

[`apps/server/src/usage/usagePricing.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/apps/server/src/usage/usagePricing.ts) ใช้ LiteLLM public price table (`model_prices_and_context_window.json`) cache 24 ชั่วโมง และคิดราคาตาม:

- input / output / cache read / cache write
- cache write TTL 1 ชั่วโมงต่างจาก 5 นาที
- speed tiers (`fast`, `ultrafast`)
- context tiers เช่น prompt เกิน threshold แล้วราคาเปลี่ยน
- provider-reported cost ถ้ามี และ scale category costs ให้รวมเท่ากับ reported cost

**บทเรียนสำหรับ OpenSUI:** อย่าคิด cost เป็นตัวเลขเดียวต่อ turn — ต้องเก็บ category breakdown และ `cost_source` ไว้เสมอ มิฉะนั้น dashboard จะตอบไม่ได้ว่าต้นทุนเกิดจาก cache write, cache miss หรือ output token

---

## 2.2 Subscription Limit Contract: Normalized Windows + Multi-Account Pooling

Contract [`packages/contracts/src/providerUsageLimits.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/packages/contracts/src/providerUsageLimits.ts) คือหัวใจที่ OpenSUI ควรถอดแบบเกือบทั้งหมด:

```ts
ServerProviderUsageWindow {
  id: string
  kind: "session" | "weekly" | "monthly" | "other"
  label: string
  modelIds?: string[]
  providerIds?: string[]
  usedPercent: 0..100
  resetsAt?: ISO datetime
  windowDurationMins?: number
}

ServerProviderUsageLimits {
  checkedAt: ISO datetime
  windows: ServerProviderUsageWindow[]
  zeroSpendCap?: boolean
  credentialFingerprint?: string
  resetCredits?: { availableCount, nextExpiresAt?, nextCreditId?, options?[] }
  externalUsage?: { label, url }
  unavailable?: { reason: "unsupported" | "probeFailed", message? }
}
```

### Multi-account pooling

[`packages/shared/src/usageLimits.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/packages/shared/src/usageLimits.ts) ทำสิ่งที่สำคัญมาก 4 อย่าง:

1. **Deduplicate account ข้าม environment** ด้วย email, workspace id หรือ `credentialFingerprint` — account เดียวกัน login บน desktop และ VPS ไม่ถูกนับซ้ำ
2. **Pool account หลายใบต่อ provider** เป็นแถบเดียว โดยแยก segment ต่อ account และใช้ weight ตาม plan capacity เช่น Codex Plus/Pro100/Pro200 = `1/5/20`, Claude Pro/Max/Ultra = `1/5/20` เฉพาะ session allowance
3. **คำนวณ pace** โดยเปรียบเทียบ `usedPercent` กับ elapsed share ของ window: ต่างเกิน ±5% เป็น `ahead` หรือ `under`, อื่นเป็น `on`
4. **แสดง reset/refill** เป็นเวลาและปริมาณที่จะคืน เช่น account A reset คืน 20% ของ pool ในอีก 41 นาที

นี่คือ UX ที่ OpenSUI ต้องมี เพราะผู้ใช้ที่มี Claude/Codex หลาย account ไม่ต้องการดูแถบยุบยิบแยกกัน แต่ต้องการรู้ว่า “pool รวมเหลือพอให้ agent 24/7 ทำงานต่ออีกนานแค่ไหน”

---

## 2.3 Provider Probe Mechanisms ของ T3 Code

### Claude Code

T3 probe ผ่าน Claude Agent SDK control IPC ใน [`ClaudeProvider.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/apps/server/src/provider/ClaudeProvider.ts):

- เปิด query ด้วย prompt ที่ **ไม่ yield เลย** จึงใช้ local initialization/control channel โดยไม่ส่ง prompt ไป Anthropic และไม่เสีย quota
- เรียก `q.usage_EXPERIMENTAL_MAY_CHANGE_DO_NOT_RELY_ON_THIS_API_YET({ skipBehaviors: true })`
- แยก timeout ของ usage probe ออกจาก initialization เพื่อไม่ให้ optional usage request ทำ initialization ล้ม
- parse `five_hour`, `seven_day`, `model_scoped`, `extra_usage` และ enterprise `spend` ใน [`claudeUsageLimits.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/apps/server/src/provider/claudeUsageLimits.ts)
- normalize `five_hour` เป็น session window 300 นาที, `seven_day` เป็น weekly window 10,080 นาที และ model-scoped weekly allowance เป็น row แยก เช่น `Weekly · Sonnet`
- `extra_usage` / spend budget กลายเป็น `monthly_spend` หรือ `zeroSpendCap`

นอกจากนี้ Claude stream มี `rate_limit_event` ระหว่าง turn ซึ่ง [`ClaudeAdapterV2.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/apps/server/src/orchestration-v2/Adapters/ClaudeAdapterV2.ts) ใช้ update limit แบบ real-time และสร้าง system notice เมื่อ `status = rejected` และไม่ได้ใช้ overage

### Codex

T3 ใช้ทั้ง push และ pull:

- subscribe `account/rateLimits/updated`
- เรียก `account/rateLimits/read` เมื่อ failure แรกเกิดก่อนมี snapshot
- merge sparse update ด้วย `mergeCodexRateLimits` เพราะ notification ไม่ได้ส่งทุก field เสมอ
- normalize `primary`, `secondary`, `individualLimit` ใน [`codexUsageLimits.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/apps/server/src/provider/codexUsageLimits.ts)
- ไม่ฝังสมมติฐาน 5h/weekly ตายตัว: ใช้ `windowDurationMins` เป็นตัวตัดสิน kind; fallback เดิมคือ paid plan primary=5h secondary=weekly, Free/Go primary=monthly
- `individualLimit` คือ monthly credit limit แปลงจาก `remainingPercent` เป็น `usedPercent = 100 - remainingPercent`
- reset ของ usage limit ต้องรอ **ทุก exhausted window** จึงเลือก latest `resetsAt` จาก windows ที่ `usedPercent >= 100`
- ถ้า proxy ตัด structured snapshot ทิ้ง T3 parse ข้อความ `"Try again at ..."` เป็น fallback พร้อม timezone ของ Codex และเลื่อนไปนาทีถัดไปเพราะข้อความไม่มีวินาที

### OpenCode / OpenCode Go

T3 รองรับ 2 ชั้น:

1. **Local Go API key** อ่าน `GET https://opencode.ai/zen/go/v1/usage` ด้วย bearer token ใน [`packages/provider-opencode/src/server/usageLimits.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/packages/provider-opencode/src/server/usageLimits.ts) แล้ว normalize `rolling`, `weekly`, `monthly`
2. **OpenCode 2 server / Console workspace** อ่าน `/api/experimental/usage/limits` ใน [`v2/usageLimits.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/packages/provider-opencode/src/server/v2/usageLimits.ts) รองรับทั้ง Go meters และ Console budgets:
   - budget scope `shared` หรือ `individual`
   - coverage `all` หรือเฉพาะ models
   - per-model budget แยก row ต่อ model พร้อม `modelIds`
   - workspace id เป็น `credentialFingerprint` เพื่อ dedupe environment ที่ชี้ไป workspace เดียวกัน

### CLIProxyAPI Hub และ Generic HTTP Quota Source

T3 รองรับ external quota sources ผ่าน [`UsageLimitSources.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/apps/server/src/usage/UsageLimitSources.ts) และ [`cliproxyApi.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/apps/server/src/usage/cliproxyApi.ts):

- CLIProxyAPI management endpoint ให้ list `auth-files`, ดู routed models และทำ upstream `api-call` ด้วย account token ที่ hub เก็บ
- Codex hub probe ไปที่ `https://chatgpt.com/backend-api/wham/usage` พร้อม headers `OpenAI-Beta: codex-1`, `Originator: Codex Desktop`
- Claude hub probe ไปที่ `https://api.anthropic.com/api/oauth/usage` พร้อม OAuth bearer และ Claude Code user agent
- รองรับ reset credits และ consume credits โดยใช้ deterministic UUIDv5 request id กัน retry ซ้ำข้าม environment
- Generic HTTP source รับ JSON schema `{version:1, accounts:[{id,label,providerInstanceId,windows:[{id,kind,label,usedPercent,resetsAt}]}]}` — เหมาะมากสำหรับองค์กรที่มี quota service ภายใน
- ถ้า read fail ให้ retain last good reading เฉพาะ account identity เดิม ไม่เอาค่าคนละ login มาป้ายทับ

---

## 2.4 Usage-Limit Detection และ Auto-Resume ของ T3 Code

### Failure classification

**Codex:** [`CodexAdapterV2.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/apps/server/src/orchestration-v2/Adapters/CodexAdapterV2.ts) classify เป็น `usage_limit` เมื่อ:

- `code === "usageLimitExceeded"`
- `code === "rateLimitExceeded"`
- retry exhaustion มี HTTP status `429`

**Claude:** classify เมื่อ:

- structured `rate_limit_event` มี `status = rejected` และไม่มี overage allowance
- API error status `429`
- gateway/proxy ส่ง 429 ผ่าน text เช่น “reset after 2h 14m” ซึ่งต้อง parse เป็น `resetAt`

### Recovery state machine

[`UsageLimitRecoveryWorker.ts`](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/apps/server/src/orchestration-v2/UsageLimitRecoveryWorker.ts) เป็น reference ที่ดีมาก:

- candidate ต้องเป็น thread ที่ `status = failed`, `lastErrorClass = usage_limit`, มี `latestRunId`, มี `usageLimitResetAt`, ไม่ archived, ไม่ settled, และไม่มี pending runtime request
- reset ต้องอยู่หลังเวลาที่ run จบจริง มิฉะนั้นถือว่าเป็น stale failure
- `limit-arm:<thread>:<run>:<reset>` และ `limit-resume:<...>` เป็น deterministic idempotency key
- auto-resume ใช้ข้อความ `"Continue where you left off."` แต่ติด `createdBy: "agent", creationSource: "server"` — ไม่ปลอมเป็น user
- รองรับ snooze ถึง reset และตัวเลือก auto-resume แยกกัน
- overdue arm เกิน 24 ชั่วโมงจะไม่ยิงซ้ำ เพื่อกัน clock skew ทำงานเก่าลอยมา
- worker ไม่ poll โดยไม่จำเป็น แต่ใช้ domain-event invalidation + due hint scheduler

---

# 03 — ผลรีเสิร์ช OpenBot: UsageLimitGate, Multi-Account Pool และ Backup Model Chain

## 3.1 AccountUsage Contract

OpenBot contract [`ipc-agent-status.ts`](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/packages/contracts/src/ipc-agent-status.ts) มี usage model ที่กะทัดรัด:

```ts
AccountUsageWindow {
  usedPercent: number
  windowDurationMins: number | null
  resetsAt: number | null // epoch seconds
}

AccountUsageLimit {
  id: string
  accountId?: string
  primary: AccountUsageWindow | null
  secondary: AccountUsageWindow | null
  tertiary?: AccountUsageWindow
  groups?: { name, models[], primary, secondary }[]
  sharedQuotaWith?: provider
  creditsAvailable?: boolean
  readFailed?: true
}
```

จุดที่น่าสนใจคือรองรับ `groups` และ `sharedQuotaWith` — ตระหนักว่า quota ไม่ได้ผูกกับ provider เสมอไป แต่อาจผูกกับ model group หรือ share ข้าม provider surface

## 3.2 UsageLimitGate: Operational Gate ไม่ใช่แค่ Dashboard

[`src/backend/agent/usage-limit-gate.ts`](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/src/backend/agent/usage-limit-gate.ts) เป็น finite-state operational gate ที่ดีมาก:

- key ของ limit คือ `(provider, accountId, model)` ด้วย NUL-separated key
- `reached(agentId, resetsAt, model)` บันทึก limit และ hold ทุก agent ที่ใช้ provider+account+model เดียวกัน
- ถ้าไม่มี reset time จะอ่าน usage ซ้ำเพื่อคำนวณ reset จาก windows ที่ `usedPercent >= 100`; เลือก reset ที่ช้าสุดเพราะทุก window ต้องคลายก่อน
- recheck interval 15 นาที และ `RESET_GRACE_MS = 30s` เพื่อกัน resume เร็วเกินเมื่อ provider clock ยังไม่คลาย
- provider failure hold 10 นาที (`PROVIDER_FAILURE_HOLD_MS`) เพื่อไม่ลอง model/account ที่เพิ่งล้มซ้ำทุก turn
- credential refusal ใช้ exponential hold 10, 20, 40, ... สูงสุด 60 นาที
- เมื่อ release จะ schedule drain ของทุก held agent และ emit runtime snapshot เพื่อ UI อัปเดต
- มี `usageLimitReturn`: เมื่อ backup ทำงานครบหรือโควต้าหลักคลาย ระบบจะตรวจว่าควรกลับ primary model เดิมหรือไม่
- `accountReset` และ `credentialChanged` ล้าง limit/failure เมื่อ user redeem reset credit หรือเปลี่ยน credential — สำคัญมากเพราะ stale failure ไม่ควรขัง agent ถาวร

## 3.3 Backup Models และ Continuation Semantics

Contract [`agent-backup-models-v1.ts`](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/packages/contracts/src/team-protocol/agent-backup-models-v1.ts) กำหนด:

```ts
backupModels: null | {
  automatic: boolean
  order: Array<{ provider, model, providerAccountId? }> // max 8
}
usageLimitReturn: null | { provider, model, reasoningEffort, providerAccountId? }
```

และ contract [`agent-usage-limit-v1.ts`](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/packages/contracts/src/team-protocol/agent-usage-limit-v1.ts) expose `usageLimitedModels` และ `failedModels` ให้ remote clients รู้ว่าโมเดลใดใช้ไม่ได้ชั่วคราว

ใน [`turn-lifecycle.ts`](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/src/backend/agent/turn-lifecycle.ts):

- `FAILOVER_CAUSES` ครอบคลุม billing, usage limit, provider unavailable, rate limit, auth, network, timeout, empty answer, model not found, invalid request และ provider internal error
- `CONTINUE_CAUSES` แยกสิ่งที่ backup สามารถ “continue work steps” ได้หลังงานเริ่มไปแล้ว เช่น auth/provider/network/timeout/rate limit
- `usage_limit` หลังทำงานไปแล้วถือเป็น `spentAfterWork` และอาจ continue บน backup ได้ถ้า policy อนุญาต
- ถ้า backup ทุกตัวติด limit หรือเพิ่ง fail หมด UI จะบอกชัดว่า “No backup model can take over now … Models of one account can share one limit” — สำคัญมากเพราะเปลี่ยนจาก Gemini Pro เป็น Gemini Flash บน account เดียวกันอาจยังใช้ quota pool เดียวกัน

---

# 04 — Public Behavior ของ Coding Harness หลัก

## 4.1 Claude Code

จาก Claude Help Center และ Claude Code docs:

- Pro/Max มี **rolling five-hour session limit** และ **weekly limit**; Ultra มี weekly limit และ verified Ultra ไม่มี five-hour limit
- usage ของ Claude web/desktop/mobile/Claude Code นับรวม pool เดียวกัน
- five-hour window เริ่มเมื่อส่ง message แรกและ reset เต็มใน 5 ชั่วโมง; weekly reset เป็น fixed weekly time ของ account
- เมื่อถึง limit ระหว่าง response อาจมี wrap-up allowance เล็กน้อยให้จบ step ที่ทำอยู่ แต่ใช้ไม่ได้กับ message ใหม่
- `/usage` แสดง current session/weekly usage และถ้า usage endpoint ล้มจะใช้ last-known snapshot ภายใน 60 นาที
- API key เป็น pay-as-you-go ไม่มี hard subscription cap; ใช้ `/cost` และ Console/cloud dashboard เพื่อดู spend

Sources: [Use Claude Code with Pro/Max/Ultra](https://support.claude.com/en/articles/11145838-use-claude-code-with-your-pro-max-or-ultra-plan), [How usage limits work](https://support.claude.com/en/articles/11647753-how-do-usage-and-length-limits-work), [Claude Code costs](https://code.claude.com/docs/en/costs)

## 4.2 OpenAI Codex

จาก OpenAI Help Center และ public `openai/codex` repo:

- ChatGPT/Codex usage ถูกวัดเป็น token allowance ที่ใช้ร่วมกัน และดู remaining/reset ได้ใน Settings → Usage หรือ `/status` ใน CLI
- primary/secondary windows ไม่ควรถูก hard-code เป็น 5h/weekly เสมอไป เพราะ server สามารถส่ง daily/weekly/monthly/annual durations ได้
- public Codex parser อ่าน headers เช่น `x-codex-primary-used-percent`, `x-codex-primary-window-minutes`, `x-codex-primary-reset-at` และ parse `codex.rate_limits` event
- บาง account มี rate-limit reset credits ที่ใช้ล้าง limit ทันที
- ถ้า hit limit ระหว่าง active turn Codex อาจทำ turn นั้นต่อภายใต้ fair-use แต่ turn ถัดไปต้องรอ reset/upgrade/credits

Sources: [Understanding ChatGPT and Codex usage limits](https://help.openai.com/en/articles/20001625-understanding-chatgpt-and-codex-usage-limits), [Using Codex with your ChatGPT plan](https://help.openai.com/en/articles/11369540-using-codex-with-your-chatgpt-plan), [`codex-api/src/rate_limits.rs`](https://github.com/openai/codex/blob/main/codex-rs/codex-api/src/rate_limits.rs)

## 4.3 Gemini CLI

จาก Gemini CLI public docs:

- quota ขึ้นกับ auth method: Google account/Code Assist, Gemini API key, Vertex AI หรือ Workspace license
- public docs ให้ตัวเลขเป็น maximum model requests per user per day เช่น Code Assist Individual 1,000/day, Google AI Pro 1,500/day, Google AI Ultra 2,000/day, API key free tier 250/day
- มี per-minute limit แต่ไม่ได้ publish ตัวเลข และอาจขึ้นกับ service availability
- เมื่อ daily model limit หมด Gemini CLI จะเสนอ fallback เช่น Gemini Pro ➔ Gemini Flash พร้อมบอก reset time

Sources: [Gemini CLI quotas and pricing](https://geminicli.com/docs/resources/quota-and-pricing/), [Gemini 3 usage limits and fallback](https://geminicli.com/docs/get-started/gemini-3/)

## 4.4 OpenCode Go

จาก OpenCode docs:

- Go ใช้ dollar-denominated allowance ร่วมกันข้าม paid models
- 5-hour limit เท่ากับ 20% ของ monthly allowance, weekly limit เท่ากับ 50%, monthly reset ตาม paid period
- response มี `opencode.allowance` บอกว่าแต่ละ request นับเข้า allowance เท่าไร
- usage API คืน percent + reset timestamp ของ rolling/weekly/monthly แต่ไม่ได้คืน USD used/allowed หรือ per-model breakdown ณ ตอนนี้
- เมื่อถึง limit ใช้ free model หรือเปิด Extra Usage ด้วย Console credits ได้

Sources: [OpenCode Go docs](https://opencode.ai/docs/console/go/), [OpenCode Go usage API issue](https://github.com/anomalyco/opencode/issues/63925)

---

# 05 — Gap Analysis: สิ่งที่ T3 Code / OpenBot ยังไม่ตอบโจทย์ OpenSUI 24/7

| ความต้องการของ OpenSUI | T3 Code มีแล้ว | OpenBot มีแล้ว | Gap ที่ OpenSUI ต้องสร้างเพิ่ม |
| :--- | :--- | :--- | :--- |
| Usage dashboard token/cost/cache | แข็งแกร่งมาก | มี usage limit มากกว่า cost analytics | Per-turn exact ledger ผูก mission/ticket/PR |
| Subscription quota windows | แข็งแกร่งมาก มี pooling/pace/reset credits | มี primary/secondary/tertiary + groups | รวม normalized contract + pooled routing intelligence ในระบบเดียว |
| Multi-account identity/dedupe | dedupe ข้าม environment ด้วย email/workspace/fingerprint | รองรับ `providerAccountId` สูงสุด 20 ใบและ pool strategy | Account pool-aware scheduler ที่เลือก account ตาม headroom/reserve/ToS |
| Auto-resume after reset | idempotent recovery worker | gate + drain + return hold | ใช้ทั้ง recovery worker และ gate semantics พร้อม durable state ใน SQLite |
| Backup failover | fallback สำหรับ draft/new thread เป็นหลัก | backup chain สูงสุด 8 และ continue after work | Cross-provider task-aware failover + Portable Handoff + adversarial review separation |
| Cost governance | แสดงต้นทุน แต่ไม่ได้ enforce budget | ไม่ใช่จุดหลัก | Budget Guards 70/85/95 + interactive reserve buffer + cost-per-PR/mission |
| Smart batch scheduling | ไม่ใช่จุดหลัก | ไม่ใช่จุดหลัก | เลื่อน heavy parity batch ไปหลัง reset window และ throttle routines ตาม burn rate |
| Local model economics | ไม่ครอบคลุม GPU utilization | ไม่ครอบคลุม | Ollama/vLLM local probe วัด queue, GPU utilization, VRAM และ power/thermal pressure |

---

# 06 — OpenSUI Design: `opensui-quota` + `opensui-router`

## 6.1 เป้าหมายเชิงสถาปัตยกรรม

OpenSUI ต้องไม่ใช่แค่ “แสดงโควต้าให้ผู้ใช้ดู” แต่ต้องทำ 4 ชั้นพร้อมกัน:

1. **Observe:** อ่าน quota/token/cost จากหลาย source อย่างถูกต้องและไม่เสีย quota เพิ่มโดยไม่จำเป็น
2. **Attribute:** ผูกทุก token/cost กลับไปที่ agent/thread/mission/ticket/PR/provider account
3. **Govern:** มี budget policy, reserve buffer, throttle และ hard stop ที่ deterministic
4. **Route:** เลือก provider/account/model ที่เหมาะกับงาน ต้นทุน quota ที่เหลือ และความเสี่ยงของงาน โดยอัตโนมัติ

```text
                 ┌────────────────────────────────────────────────────────────┐
                 │                    OPENSUI CONTROL PLANE                    │
                 │                                                            │
                 │  ┌────────────────────┐        ┌────────────────────────┐  │
                 │  │ opensui-quota      │        │ opensui-router         │  │
                 │  │ • Provider Probes  │        │ • Route Scoring        │  │
                 │  │ • Stream Ingestion │        │ • Budget Guards        │  │
                 │  │ • Usage Ledger     │───────▶│ • Reserve Buffer       │  │
                 │  │ • Burn-Rate Model  │        │ • Failover Planner     │  │
                 │  └─────────┬──────────┘        └───────────┬────────────┘  │
                 │            │                               │               │
                 │            ▼                               ▼               │
                 │  quota_snapshots / usage_ledger      RoutingDecision       │
                 │            │                               │               │
                 └────────────┼───────────────────────────────┼───────────────┘
                              │                               │
                              ▼                               ▼
                  Dashboard / Alerts / API          Orchestrator / Scheduler /
                                                    delegate_task / Recovery
```

---

## 6.2 Crate Layout เสนอสำหรับ SPEC v3.0

เพิ่ม 2 crates ใหม่ใน Cargo workspace และแตก module ชัดเจน:

```text
crates/
├── opensui-quota/                 # [10] Quota Telemetry, Usage Ledger & Cost Analytics
│   └── src/
│       ├── probe.rs               # ProviderQuotaProbe trait + QuotaProbeInput/Output
│       ├── registry.rs            # ProbeRegistry ต่อ provider/account kind
│       ├── collector.rs           # Adaptive polling + streamed sparse update merger
│       ├── normalize.rs           # Canonical QuotaWindow/LimitSnapshot normalization
│       ├── ledger.rs              # Exact per-turn usage ledger ingestion & attribution
│       ├── pricing.rs             # LiteLLM-compatible price table + custom overrides
│       ├── burn_rate.rs           # EMA burn-rate, pace, exhaustion projection
│       ├── recovery.rs            # Usage-limit recovery state machine helpers
│       ├── pool.rs                # Multi-account pool aggregation/dedupe/weights
│       ├── local_gpu.rs           # Ollama/vLLM/GPU utilization probe abstraction
│       ├── http_source.rs         # Generic HTTP quota source v1 client
│       ├── cliproxy.rs            # CLIProxyAPI-compatible hub probe (optional adapter)
│       └── probes/
│           ├── claude.rs          # SDK control IPC get_usage + rate_limit_event parser
│           ├── codex.rs           # account/rateLimits read/updated + headers/events/text fallback
│           ├── gemini.rs          # Gemini/Antigravity errors, docs quotas, provider-specific probes
│           ├── opencode.rs        # Go/Console budget probes
│           ├── anthropic_api.rs   # API-key spend/rate headers where available
│           ├── openai_api.rs      # API-key billing/rate headers where available
│           └── mock.rs            # deterministic tests
│
└── opensui-router/                # [11] Quota-Aware Smart Model Router & Cost Governance
    └── src/
        ├── router.rs              # RoutePlanner::choose(input) -> RouteDecision
        ├── scoring.rs             # Weighted scoring + hard filters
        ├── policy.rs              # BudgetPolicy evaluation, reserve rules, role defaults
        ├── guards.rs              # 70/85/95% guards + projected exhaustion checks
        ├── failover.rs            # backup chain planner, before-work/continue-work semantics
        ├── schedule.rs            # reset-aware batch scheduling for 24/7 engine
        ├── accounts.rs            # Account pool selection (fillFirst/spread/leastLoaded/costOptimized)
        └── explain.rs             # human-readable/machine-readable route explanations
```

ปรับ crate เดิม:

- `opensui-protocol`: เพิ่ม types `ProviderAccount`, `QuotaSnapshot`, `UsageLedgerEntry`, `BudgetPolicy`, `RouteDecision`, `RouteExplanation`
- `opensui-db`: เพิ่ม migrations สำหรับตาราง quota/usage/router
- `opensui-engine`: scheduler, delegation, continuity และ recovery เรียก `opensui-router` ก่อนสร้าง turn เสมอ
- `opensui-server`: เพิ่ม routes `/api/usage`, `/api/limits`, `/api/costs`, `/api/routing/decisions`
- `opensui-mcp`: expose read-only tools `quota_status`, `usage_summary`, `estimate_task_cost` ให้ Orchestrator ตัดสินใจ แต่ **ไม่ให้ child override budget policy**

---

## 6.3 Canonical Quota Contract ของ OpenSUI

ใกล้เคียง T3 แต่เพิ่ม provenance/account identity/evidence quality:

```rust
pub enum QuotaWindowKind { Session, Weekly, Monthly, Daily, BillingPeriod, Other }

pub struct QuotaWindow {
    pub id: String,                    // stable per provider, e.g. five_hour, primary, go_weekly
    pub kind: QuotaWindowKind,
    pub label: String,
    pub used_percent: f32,             // 0..100
    pub resets_at: Option<DateTime<Utc>>,
    pub window_duration: Option<Duration>,
    pub model_ids: Option<Vec<String>>,
    pub provider_ids: Option<Vec<String>>,
    pub unit: QuotaUnit,               // PercentOnly, Requests, Tokens, Credits, Usd, GpuSeconds
    pub used_amount: Option<f64>,
    pub limit_amount: Option<f64>,
}

pub enum ProbeEvidence {
    NativeExact,        // structured control/API response from provider
    StreamedEvent,      // rate_limit_event/token/rate-limit notification mid-turn
    OAuthEndpoint,      // OAuth usage endpoint
    TranscriptScan,     // derived from local history
    HttpExternal,       // generic HTTP quota source / hub
    InferredFromError,  // parsed reset text / HTTP status / structured error
    StaticDocumented,   // public docs quota, e.g. requests/day without live remaining
    Unavailable,
}

pub struct QuotaSnapshot {
    pub provider_account_id: String,
    pub checked_at: DateTime<Utc>,
    pub windows: Vec<QuotaWindow>,
    pub reset_credits: Option<ResetCredits>,
    pub zero_spend_cap: bool,
    pub evidence: ProbeEvidence,
    pub staleness: Duration,
    pub unavailable: Option<QuotaUnavailable>,
    pub raw_hash: Option<String>,       // provenance/debugging without storing secrets
}
```

**Invariant:** ทุก routing decision ต้องรู้ว่า quota evidence เป็น exact, stale, inferred หรือ static — ห้ามใช้ `StaticDocumented` เพื่อ hard-stop งานถ้ายังไม่มี evidence ว่า user ใกล้ limit จริง

---

## 6.4 Exact Per-Turn Token & Cost Ledger

T3 scan transcripts เพื่อ analytics ย้อนหลัง แต่ OpenSUI เป็น control plane ที่รู้ thread/task context อยู่แล้ว จึงต้องทำ ledger ละเอียดกว่า:

```rust
pub struct UsageLedgerEntry {
    pub id: Uuid,
    pub occurred_at: DateTime<Utc>,

    // attribution
    pub agent_id: String,
    pub thread_id: String,
    pub run_id: Option<String>,
    pub turn_seq: Option<i64>,
    pub delegated_task_id: Option<String>,
    pub mission_id: Option<String>,
    pub parity_item_id: Option<String>,
    pub ticket_id: Option<String>,
    pub pr_url: Option<String>,

    // execution identity
    pub provider: String,
    pub provider_account_id: String,
    pub provider_instance_id: String,
    pub provider_session_id: Option<String>,
    pub native_session_id: Option<String>,
    pub requested_model: String,
    pub executed_model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub service_tier: Option<String>,

    // exact token channels
    pub uncached_input_tokens: i64,
    pub cached_input_tokens: i64,
    pub cache_creation_tokens: i64,
    pub cache_creation_1h_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,

    // cost truth
    pub cost_usd: f64,
    pub cost_source: CostSource, // ProviderReported | ModelPriced | Unpriced
    pub input_cost_usd: Option<f64>,
    pub cache_read_cost_usd: Option<f64>,
    pub cache_write_cost_usd: Option<f64>,
    pub output_cost_usd: Option<f64>,
    pub speed_premium_usd: f64,
    pub cache_savings_usd: f64,

    // quality/provenance
    pub usage_status: UsageStatus, // Complete | Partial | Unavailable
    pub usage_scope: UsageScope,   // MainAgent | NativeSubagents | Compaction | Other
    pub dedupe_key: Option<String>,
    pub source_event_id: Option<String>,
}
```

### Attribution Rules

1. **Adapter events เป็น primary source** — เมื่อ `opensui-acp` เห็น final result/token usage ให้เขียน ledger ทันทีด้วย thread/run/turn context ที่ control plane มีอยู่แล้ว
2. **Transcript scan เป็น backfill/reconciliation** — scan local history แบบ T3 เพื่อจับ usage นอก OpenSUI หรือ usage ที่ adapter ไม่เห็น แต่ต้อง mark `attribution_confidence` และไม่เขียนซ้ำถ้า `dedupe_key` เดิมมีแล้ว
3. **Delegation ไม่ double count** — child thread usage ถูกนับใน child thread; orchestrator summary rollup เป็น projection เท่านั้น ไม่เขียน ledger ซ้ำ
4. **Portable Handoff ไม่ reset attribution** — เมื่อ failover เปลี่ยน provider กลางงาน ledger แยกตาม provider แต่ยังผูก `ticket_id`/`mission_id` เดียวกัน เพื่อคำนวณ cost-per-PR รวมได้

---

## 6.5 Multi-Source Quota Telemetry Collector

### ProviderQuotaProbe trait

```rust
#[async_trait]
pub trait ProviderQuotaProbe: Send + Sync {
    fn kind(&self) -> &'static str;

    async fn probe(
        &self,
        input: QuotaProbeInput,
    ) -> Result<QuotaProbeOutput, QuotaProbeError>;

    fn parse_stream_event(
        &self,
        event: &ProviderStreamEvent,
    ) -> Option<QuotaWindowUpdate> {
        None
    }

    fn classify_failure(
        &self,
        failure: &ProviderFailure,
    ) -> FailureClassification {
        FailureClassification::unknown()
    }
}

pub struct QuotaProbeInput {
    pub provider_account: ProviderAccount,
    pub instance_environment: BTreeMap<String, String>,
    pub active_model: Option<String>,
    pub probe_reason: ProbeReason, // Startup | Periodic | PreRoute | PostFailure | ResetDue | Manual
    pub cheap_local_only: bool,    // true = no upstream API request if control/local probe suffices
}
```

### Polling Strategy

- **Startup/probe:** อ่านทุก enabled account ครั้งแรก เพื่อสร้าง baseline
- **Periodic adaptive:** default 60 วินาทีเฉพาะ provider/account ที่ active หรือใกล้ reset; 5 นาทีสำหรับ idle; ปิดตาม BackgroundPolicy เมื่อเครื่องประหยัดพลังงาน
- **Stream-first:** ถ้า provider push `rate_limit_event` หรือ `account/rateLimits/updated` อยู่แล้ว ไม่ต้อง poll ถี่ขึ้น
- **Post-failure probe:** เมื่อเจอ usage-limit error ให้ probe/refresh ทันทีแบบ timeout สั้น (5–10 วินาที) เพื่อค้นหา resetAt ที่แม่นยำ
- **Reset-due probe:** ตอน `resets_at + grace(30s)` ให้ probe ยืนยันก่อน release queue; ถ้า probe fail ให้ release conservatively หรือ re-arm สั้นตาม policy
- **Cheap-local preference:** Claude SDK control-style probe ที่ไม่ส่ง prompt ไป model ต้องถูกใช้ก่อนเสมอ; หลีกเลี่ยงการเรียก model เพื่อดู quota เพราะจะเผาโควต้าที่กำลังวัด

### API-key และ Local Model Probes

**Anthropic/OpenAI API keys** ต้องถูกแยกจาก subscription account อย่างเด็ดขาด เพราะโดยทั่วไปเป็น pay-per-token ไม่มี rolling subscription window ให้ probe แบบ Claude/Codex seat allowance ดังนั้น OpenSUI ต้องทำ 3 อย่างแทน:

- เก็บ exact token/cost ใน `usage_ledger` เป็นหลัก และใช้ `budget_policies.monthly_cost_cap_usd` เป็น control-plane budget guard
- อ่าน HTTP rate-limit headers/structured errors เมื่อ provider ส่งมา เพื่อป้องกัน burst 429 และใช้เป็น short-term cooldown เท่านั้น ไม่ใช่ subscription quota
- ถ้าผู้ใช้ต่อ external billing/usage endpoint หรือ organization console proxy ให้ใช้ Generic HTTP quota source schema เดียวกับ T3 เพื่อนำ remaining budget/reset เข้ามา โดย mark evidence เป็น `HttpExternal`

**Local Ollama/vLLM** ไม่มี dollar quota แต่มี capacity constraint ที่ต้องวัดเป็น utilization window:

- Ollama: probe `/api/ps` เพื่อดู model ที่โหลด, VRAM/RAM footprint, expires/queue pressure และ `/api/tags` เพื่อดู model availability; ถ้า service เปิด metrics เพิ่มเติมให้ ingest ตามที่มี
- vLLM: probe Prometheus `/metrics` เช่น running/waiting requests, GPU cache utilization, prompt/generation token throughput, latency histograms และ queue wait
- GPU host: ใช้ NVML/nvidia-smi เช่น `nvidia-smi --query-gpu=utilization.gpu,utilization.memory,memory.used,memory.total,power.draw,temperature.gpu --format=csv,noheader,nounits` เป็น optional local probe โดย normalize เป็น `GpuSeconds`/`Percent` windows เช่น `gpu_memory_pressure`, `gpu_compute_pressure`, `queue_depth`
- Router ใช้ local models เมื่อ latency/privacy/cost เหมาะ แต่ต้องหลีกเลี่ยงการส่งงานหนักเข้า GPU เดียวกันจน interactive desktop หรือ production inference ช้าลง

---

## 6.6 Multi-Account & Multi-Provider Pool

ตาราง `provider_accounts` ต้องแยก account identity จาก credential material:

```rust
pub struct ProviderAccount {
    pub id: String,
    pub provider: String,
    pub label: Option<String>,
    pub email: Option<String>,
    pub workspace_id: Option<String>,
    pub plan: Option<String>,
    pub auth_kind: AuthKind, // SubscriptionOAuth | ApiKey | ManagedHub | LocalServer | LocalModel
    pub credential_ref: Option<String>, // secret provider reference; never raw token
    pub credential_fingerprint: Option<String>,
    pub environment_id: String,
    pub enabled: bool,
    pub pool_strategy: PoolStrategy, // FillFirst | Spread | LeastLoaded | CostOptimized | ManualPinned
    pub interactive_reserve_percent: f32, // default 20
}
```

กฎเหล็ก:

1. **No credential leakage:** ledger/log/UI แสดงเฉพาะ label, email ที่ mask แล้ว, workspace id, fingerprint hash; ห้ามพิมพ์ access token หรือ auth JSON
2. **ToS-safe failover:** multi-account pool ใช้เพื่อเลือก account ที่ผู้ใช้มีสิทธิ์ใช้อย่างถูกต้อง ไม่ใช่ round-robin เพื่อหลบเลี่ยง rate limit ในเชิงละเมิด; ต้องเคารพ provider policy, workspace boundary และ per-seat ownership
3. **Dedupe identity:** account เดียวกันบนหลาย environment นับครั้งเดียวเมื่อแสดง pool แต่ยังเลือก execution environment ที่ healthy ที่สุดได้
4. **Shared quota awareness:** โมเดลต่างกันแต่ account เดียวกันอาจ share quota pool เดียวกัน — Router ต้องไม่ถือว่าเปลี่ยน model ใน account เดิมเป็น escape hatch เสมอไป

---

## 6.7 Budget Guards + Interactive Reserve Buffer

OpenSUI ต้องแยก “งานที่มนุษย์สั่งตอนนี้” ออกจาก “งาน 24/7 background” อย่างชัดเจน

### Priority Classes

| Priority | ตัวอย่าง | สิทธิ์ใช้ reserve |
| :--- | :--- | :--- |
| `interactive_user` | user พิมพ์ใน main thread, steer child ที่กำลังทำงานสำคัญ | ใช้ได้เต็ม รวม reserve |
| `mission_critical` | hotfix production, blocker ที่ user mark เป็นด่วน | ใช้ reserve ได้ถ้า policy อนุญาต |
| `mission_normal` | parity implementation batch, PR review, verification | ใช้เฉพาะ non-reserved quota |
| `background_routine` | watcher sweep, quiet routine, sync check, summary rollup | ใช้เฉพาะ non-reserved quota และถูก throttle ก่อน |
| `deferrable_bulk` | mass refactor, large parity batch, research fan-out | เลื่อนไปหลัง reset หรือช่วง quota headroom สูง |

### Guard Thresholds (default ปรับได้ต่อ provider/account/policy)

| Usage ของ window | การกระทำ |
| :--- | :--- |
| `< 70%` | ปกติ; Router เลือกตามคุณภาพ/ต้นทุน/ความเร็ว |
| `70%` | **Soft Warning:** แจ้งใน dashboard; ลด fan-out ใหม่ของ `deferrable_bulk`; แนะนำ cheaper model สำหรับ research/triage |
| `85%` | **Throttle:** หยุด background routine ที่ไม่จำเป็น, coalesce wakes, จำกัด max concurrent children, ไม่เริ่ม heavy batch ใหม่ |
| `95%` | **Hard Guard:** ห้ามเริ่ม non-interactive turn ใหม่บน window/account นั้น; failover หรือรอ reset; อนุญาตเฉพาะ interactive user / mission critical ตาม policy |
| `100%` | Provider exhausted; ใช้ recovery state machine |

### Reserve Buffer

- ดีฟอลต์ `interactive_reserve_percent = 20` ต่อ window
- Effective background quota ceiling = `100 - reserve` เช่น reserve 20% → background jobs หยุดเริ่มงานใหม่เมื่อใช้ไป 80% แม้ hard guard จะอยู่ที่ 95%
- Reserve ไม่ใช่การกัน token จริงจาก provider แต่เป็น **control-plane admission rule** เพื่อให้ agent 24/7 ไม่กินโควต้าจนคนใช้งานไม่ได้
- ถ้า user สั่งงาน interactive ระบบใช้ reserve ได้ทันที แต่ต้องแสดงใน UI ว่ากำลังใช้ส่วนที่กันไว้

---

## 6.8 Burn-Rate Projection และ Pace

เพิ่มจาก T3 pace ด้วย burn-rate projection ที่ actionable:

```text
burn_rate_pct_per_min = EWMA(delta_used_percent / delta_minutes)
projected_exhaustion_in = (100 - used_percent) / burn_rate_pct_per_min
pace_gap = used_percent - elapsed_share(window) * 100
```

UI ต้องแสดง:

- `Remaining 37% · resets in 1h 42m`
- `Ahead of pace · projected to hit limit in ~42m at current burn`
- `Refill +18% in 24m` สำหรับ multi-account pool
- `Background budget exhausted` แม้ provider เหลือ 16% เพราะ reserve 20%

ควรคำนวณ burn 2 แบบ:

1. **Provider-reported window burn:** diff `usedPercent` ระหว่าง quota snapshots (แม่นแต่ขึ้นกับความถี่ probe)
2. **Ledger-derived burn:** ใช้ usage ledger ของ OpenSUI ประกอบเพื่อประเมินว่า workload ปัจจุบันกินเร็วแค่ไหน แม้ provider ยังไม่ update window

---

## 6.9 Task-Aware Smart Routing

### Route Intent Taxonomy

| Role / Task Class | ลักษณะงาน | Model preference |
| :--- | :--- | :--- |
| `research` / `triage` | อ่านเอกสาร สรุป issue ค้นหาแนวทาง | fast/cheap model, context เพียงพอ, parallelism สูง |
| `implementation` | แก้สถาปัตยกรรม เขียน production code ยาว | flagship/high reasoning |
| `repair` / `self_heal` | แก้ compile/test error วนซ้ำ | mid/flagship ขึ้นกับความยาก; reuse same sessionเพื่อ cache |
| `adversarial_review` | รีวิวงานที่ provider อื่นเขียน | ต่าง provider จาก implementation ถ้าเป็นไปได้ |
| `verification_analysis` | อ่าน test failure/log | cheap/mid ถ้า log ตรงไปตรงมา |
| `routine_sweep` | watcher/cron ที่มักไม่มี update | cheapest/local first; zero-LLM precheck ก่อนเสมอ |
| `architecture` | ตัดสินใจใหญ่ irreversible | flagship + high reasoning |
| `bulk_parity_batch` | พอร์ตหลาย module ขนาน | schedule หลัง reset; mix flagship implementation + cheap research |

### Hard Filters ก่อน scoring

Candidate ต้องผ่านทั้งหมด:

- provider installed/enabled/authenticated
- account enabled และ credential usable
- model supports modality/context/tools/reasoning effort ที่งานต้องการ
- permission ceiling และ project policy อนุญาต
- ไม่ติด known failure cooldown ยกเว้น manual retry
- ไม่เกิน admission threshold ของ quota/reserve สำหรับ priority class
- ถ้าเป็น review ต้องไม่ใช้ provider+model เดียวกับ implementation เมื่อมีทางเลือกที่เหมาะสม

### Scoring Function

```text
score(candidate, task) =
    0.30 * quality_fit
  + 0.20 * quota_headroom_score
  + 0.15 * reserve_pressure_score
  + 0.12 * expected_cost_score
  + 0.10 * latency_score
  + 0.08 * cache_affinity_score
  + 0.05 * reliability_score
  - penalties
```

โดย:

- `quality_fit`: ความเหมาะของ model ต่อ role และ repo complexity
- `quota_headroom_score`: remaining % ถ่วงน้ำหนักตาม window ที่งานน่าจะ consume
- `reserve_pressure_score`: ลดคะแนนหาก candidate ต้องใช้ reserve
- `expected_cost_score`: cost โดยประมาณจาก historical cost-per-turn ของ task class เดียวกัน
- `cache_affinity_score`: continuation ใน provider/session เดิมที่ prompt cache ยังอุ่น
- `reliability_score`: recent failure rate/probe health/latency
- `penalties`: cross-provider handoff cost, context handoff tokens, cooldown, shared-quota false failover

ทุก decision ต้องมี `RouteExplanation` เก็บลง DB เพื่อ audit ว่าทำไมเลือก model นั้น

---

## 6.10 Failover & Recovery Semantics ของ OpenSUI

รวมกฎ T3 + OpenBot เป็น 4 กรณี:

1. **Before-work failover:** error เกิดก่อน provider เริ่มทำงานจริง ➔ เลือก backup ตัวถัดไปและส่ง clean task prompt เดิม
2. **Continue-work failover:** error หลังมี work steps แล้ว และ cause อยู่ใน `CONTINUE_CAUSES` หรือ `usage_limit` ที่ policy อนุญาต ➔ ส่ง Budgeted Portable Handoff + work-step digest ให้ backup continue
3. **Wait-for-reset recovery:** ไม่มี backup หรือ user pin model เดิม ➔ arm `usage_limit_recoveries` ด้วย deterministic key เหมือน T3 และ release หลัง `reset_at + 30s` พร้อม probe confirm
4. **No viable backup:** แจ้งชัดว่า backup ทุกตัว exhausted/cooling down และ models ใน account เดียวกันอาจ share quota — พร้อมตัวเลือก wait, choose another account/provider, redeem reset credit หรือ switch to local model

**Return-to-primary:** เมื่อ primary reset หรือ provider failure cooldown หมด ระบบสามารถย้ายงานถัดไปกลับ primary ตาม `usage_limit_return` แต่ไม่ควรย้ายกลาง turn ถ้า handoff cost สูงกว่าประโยชน์

---

## 6.11 Reset-Aware 24/7 Scheduler

`opensui-router/schedule.rs` ต้องทำให้ Active Engine ฉลาดขึ้น ไม่ใช่แค่รันครบทุก cron:

1. ก่อนปลุก Orchestrator ให้ประเมิน workload class (`research`, `implementation`, `bulk_parity_batch`, `routine_sweep`)
2. ถ้าเป็น zero-LLM precheck แล้วไม่มี delta ให้จบ quiet โดยไม่ใช้ AI เลย (คง invariant เดิมจาก SPEC)
3. ถ้างานเป็น `deferrable_bulk` และ window ใกล้ reset ในอีก `< 30 นาที` ให้เลื่อนไปหลัง reset เพื่อใช้ quota เต็ม window ใหม่
4. ถ้า pool มีหลาย accounts และ account A exhausted แต่ account B มี headroom ให้ route ไป B โดยไม่ละเมิด workspace/ownership boundaries
5. ถ้า projected exhaustion เร็วกว่างาน batch ให้ลด `max_concurrent_children` หรือแตก batch เล็กลง
6. ใส่ `coalesce_key` เสมอเพื่อไม่ให้ quota throttle ทำคิวบวมซ้ำ

---

# 07 — SQLite Schema ฉบับเสนอสำหรับ SPEC v3.0

เพิ่ม migration `0004_quota_usage_routing.sql` (หรือลำดับถัดไปตาม workspace จริง) โดยยึดตารางที่ผู้ใช้ขอครบทั้ง 4 ตารางและเพิ่มตาราง support ที่จำเป็น:

```sql
-- 1. Multi-account/provider identity; ไม่เก็บ raw credential material
CREATE TABLE provider_accounts (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,                 -- claude-code, codex, gemini, opencode, anthropic-api, openai-api, ollama, vllm
    environment_id TEXT NOT NULL DEFAULT 'local',
    label TEXT,
    email TEXT,
    workspace_id TEXT,
    plan TEXT,
    auth_kind TEXT NOT NULL,                -- SUBSCRIPTION_OAUTH, API_KEY, MANAGED_HUB, LOCAL_SERVER, LOCAL_MODEL
    credential_ref TEXT,                    -- secret-provider reference only; never raw token
    credential_fingerprint TEXT,
    pool_strategy TEXT NOT NULL DEFAULT 'LEAST_LOADED', -- FILL_FIRST, SPREAD, LEAST_LOADED, COST_OPTIMIZED, MANUAL_PINNED
    interactive_reserve_percent REAL NOT NULL DEFAULT 20.0,
    enabled INTEGER NOT NULL DEFAULT 1,
    health_state TEXT NOT NULL DEFAULT 'UNKNOWN',        -- UNKNOWN, OK, PROBE_FAILED, AUTH_FAILED, COOLDOWN
    health_message TEXT,
    last_probe_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(provider, environment_id, credential_fingerprint)
);

CREATE INDEX idx_provider_accounts_provider_enabled
    ON provider_accounts(provider, enabled);

-- 2. Point-in-time normalized quota snapshots; append-only for pace/burn history
CREATE TABLE quota_snapshots (
    id TEXT PRIMARY KEY,
    provider_account_id TEXT NOT NULL REFERENCES provider_accounts(id),
    checked_at TEXT NOT NULL,
    windows_json TEXT NOT NULL,              -- canonical QuotaWindow[]
    reset_credits_json TEXT,
    zero_spend_cap INTEGER NOT NULL DEFAULT 0,
    evidence TEXT NOT NULL,                  -- NATIVE_EXACT, STREAMED_EVENT, OAUTH_ENDPOINT, TRANSCRIPT_SCAN, HTTP_EXTERNAL, INFERRED_FROM_ERROR, STATIC_DOCUMENTED, UNAVAILABLE
    unavailable_json TEXT,
    raw_hash TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX idx_quota_snapshots_account_time
    ON quota_snapshots(provider_account_id, checked_at DESC);

-- latest projection for fast routing/UI reads
CREATE TABLE quota_latest (
    provider_account_id TEXT PRIMARY KEY REFERENCES provider_accounts(id),
    snapshot_id TEXT NOT NULL REFERENCES quota_snapshots(id),
    windows_json TEXT NOT NULL,
    worst_remaining_percent REAL,
    next_reset_at TEXT,
    pace_json TEXT NOT NULL DEFAULT '{}',
    updated_at TEXT NOT NULL
);

-- 3. Exact per-turn token/cost ledger
CREATE TABLE usage_ledger (
    id TEXT PRIMARY KEY,
    occurred_at TEXT NOT NULL,

    agent_id TEXT NOT NULL REFERENCES agents(id),
    thread_id TEXT NOT NULL REFERENCES threads(id),
    run_id TEXT,
    turn_seq INTEGER,
    delegated_task_id TEXT REFERENCES delegated_tasks(id),
    mission_id TEXT REFERENCES parity_missions(id),
    parity_item_id TEXT REFERENCES parity_items(id),
    ticket_id TEXT REFERENCES tickets(id),
    pr_url TEXT,

    provider TEXT NOT NULL,
    provider_account_id TEXT REFERENCES provider_accounts(id),
    provider_instance_id TEXT,
    provider_session_id TEXT,
    native_session_id TEXT,
    requested_model TEXT NOT NULL,
    executed_model TEXT,
    reasoning_effort TEXT,
    service_tier TEXT,

    uncached_input_tokens INTEGER NOT NULL DEFAULT 0,
    cached_input_tokens INTEGER NOT NULL DEFAULT 0,
    cache_creation_tokens INTEGER NOT NULL DEFAULT 0,
    cache_creation_1h_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens INTEGER NOT NULL DEFAULT 0,

    cost_usd REAL NOT NULL DEFAULT 0,
    cost_source TEXT NOT NULL DEFAULT 'UNPRICED', -- PROVIDER_REPORTED, MODEL_PRICED, UNPRICED
    input_cost_usd REAL,
    cache_read_cost_usd REAL,
    cache_write_cost_usd REAL,
    output_cost_usd REAL,
    speed_premium_usd REAL NOT NULL DEFAULT 0,
    cache_savings_usd REAL NOT NULL DEFAULT 0,

    usage_status TEXT NOT NULL DEFAULT 'COMPLETE', -- COMPLETE, PARTIAL, UNAVAILABLE
    usage_scope TEXT NOT NULL DEFAULT 'MAIN_AGENT', -- MAIN_AGENT, NATIVE_SUBAGENTS, COMPACTION, OTHER
    attribution_confidence TEXT NOT NULL DEFAULT 'EXACT', -- EXACT, RECONCILED, ESTIMATED
    dedupe_key TEXT,
    source_event_id TEXT,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    created_at TEXT NOT NULL,
    UNIQUE(provider, dedupe_key)
);

CREATE INDEX idx_usage_ledger_time ON usage_ledger(occurred_at DESC);
CREATE INDEX idx_usage_ledger_agent_time ON usage_ledger(agent_id, occurred_at DESC);
CREATE INDEX idx_usage_ledger_thread_turn ON usage_ledger(thread_id, turn_seq);
CREATE INDEX idx_usage_ledger_mission ON usage_ledger(mission_id, occurred_at DESC);
CREATE INDEX idx_usage_ledger_ticket ON usage_ledger(ticket_id, occurred_at DESC);
CREATE INDEX idx_usage_ledger_account_time ON usage_ledger(provider_account_id, occurred_at DESC);

-- 4. Budget and routing policies
CREATE TABLE budget_policies (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    scope_type TEXT NOT NULL DEFAULT 'GLOBAL', -- GLOBAL, PROVIDER, ACCOUNT, AGENT, MISSION, PROJECT
    scope_id TEXT,
    warn_percent REAL NOT NULL DEFAULT 70.0,
    throttle_percent REAL NOT NULL DEFAULT 85.0,
    hard_stop_percent REAL NOT NULL DEFAULT 95.0,
    interactive_reserve_percent REAL NOT NULL DEFAULT 20.0,
    monthly_cost_cap_usd REAL,
    mission_cost_cap_usd REAL,
    ticket_cost_cap_usd REAL,
    allow_overage INTEGER NOT NULL DEFAULT 0,
    allow_reset_credit_redeem TEXT NOT NULL DEFAULT 'ASK', -- NEVER, ASK, AUTO
    deferrable_batch_reset_margin_seconds INTEGER NOT NULL DEFAULT 1800,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- 5. Router decisions for audit/explainability
CREATE TABLE routing_decisions (
    id TEXT PRIMARY KEY,
    created_at TEXT NOT NULL,
    priority_class TEXT NOT NULL,          -- INTERACTIVE_USER, MISSION_CRITICAL, MISSION_NORMAL, BACKGROUND_ROUTINE, DEFERRABLE_BULK
    task_role TEXT NOT NULL,               -- RESEARCH, IMPLEMENTATION, REVIEW, TEST, DESIGN, ROUTINE, TRIAGE
    agent_id TEXT REFERENCES agents(id),
    thread_id TEXT REFERENCES threads(id),
    delegated_task_id TEXT REFERENCES delegated_tasks(id),
    mission_id TEXT REFERENCES parity_missions(id),
    ticket_id TEXT REFERENCES tickets(id),
    chosen_provider TEXT NOT NULL,
    chosen_provider_account_id TEXT REFERENCES provider_accounts(id),
    chosen_model TEXT NOT NULL,
    backup_chain_json TEXT NOT NULL DEFAULT '[]',
    guard_state TEXT NOT NULL,             -- NORMAL, WARN, THROTTLE, HARD_STOP, RESERVE_ONLY, EXHAUSTED
    score REAL,
    explanation_json TEXT NOT NULL,
    created_by TEXT NOT NULL DEFAULT 'system'
);

CREATE INDEX idx_routing_decisions_time ON routing_decisions(created_at DESC);
CREATE INDEX idx_routing_decisions_thread ON routing_decisions(thread_id, created_at DESC);

-- 6. Durable usage-limit recovery state
CREATE TABLE usage_limit_recoveries (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id),
    run_id TEXT NOT NULL,
    provider TEXT NOT NULL,
    provider_account_id TEXT REFERENCES provider_accounts(id),
    model TEXT NOT NULL,
    failure_class TEXT NOT NULL,           -- USAGE_LIMIT, RATE_LIMIT, PROVIDER_UNAVAILABLE
    reset_at TEXT,
    auto_resume INTEGER NOT NULL DEFAULT 1,
    snooze_until TEXT,
    state TEXT NOT NULL DEFAULT 'ARMED',   -- ARMED, RESUME_DUE, RESUMED, CANCELLED, FAILED, EXPIRED
    arm_key TEXT NOT NULL UNIQUE,
    resume_key TEXT UNIQUE,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

-- 7. Cooldowns and short-lived provider failure holds, durable across restart
CREATE TABLE provider_failure_holds (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    provider_account_id TEXT REFERENCES provider_accounts(id),
    model TEXT NOT NULL,
    cause_code TEXT NOT NULL,
    ends_at TEXT,
    spent INTEGER NOT NULL DEFAULT 0,
    refused INTEGER NOT NULL DEFAULT 0,
    not_offered INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(provider, provider_account_id, model)
);

-- 8. Model pricing overrides and aliases
CREATE TABLE usage_price_overrides (
    id TEXT PRIMARY KEY,
    provider TEXT,
    model TEXT NOT NULL,
    map_to_model TEXT,
    input_cost_per_million_usd REAL,
    output_cost_per_million_usd REAL,
    cache_read_cost_per_million_usd REAL,
    cache_write_cost_per_million_usd REAL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(provider, model)
);
```

---

# 08 — UI / Mobile Dashboard & Alerts

## 8.1 Live Quota Dashboard

หน้า **Usage → Limits** ของ OpenSUI ควรมี:

- Gauge bar ต่อ provider และแยก segment ต่อ account เหมือน T3 pooled view
- แสดง `used %`, `remaining %`, `reset countdown`, `pace`, `burn-rate projection`
- Tooltip ราย account: plan, email/workspace ที่ mask, environment, evidence freshness, reset credits
- Badge แยก evidence: `live exact`, `streamed`, `inferred`, `stale`, `docs-only`
- ปุ่ม `Use reset` เมื่อ provider รองรับ reset credit แต่ต้อง confirm และ audit
- แสดง “interactive reserve” เป็นแถบแยก เช่น 20% สีหม่น เพื่อให้เข้าใจว่าเหลือสำหรับคนไม่ใช่สำหรับ background

## 8.2 Cost Analytics

หน้า **Usage → Cost** ต้องตอบ:

- cost per day/hour/provider/model
- cost per agent
- cost per mission / parity item / ticket / PR
- cache-hit ratio และ cache savings
- expensive turns leaderboard พร้อมลิงก์ไป thread/checkpoint
- unpriced/estimated portion เพื่อไม่ให้ผู้ใช้เข้าใจผิดว่าเป็นบิลจริง

## 8.3 Mobile / Push Alerts

Telegram/Discord/Push severity:

- `INFO`: quota reset แล้วงานที่พักรอกลับมาทำต่อ
- `WARNING`: usage 70% หรือ pace ahead อย่างมีนัยสำคัญ
- `ACTION_REQUIRED`: hard stop, backup หมด, auth/secret ต้องใช้คน
- `COST_ANOMALY`: mission cost เกิน forecast เช่น cost-per-PR สูงกว่า median 3 เท่า

---

# 09 — Engineering Invariants ที่ต้องล็อกใน SPEC v3.0

1. **Never burn quota to measure quota:** probe ต้องใช้ control endpoint/usage endpoint/local IPC ก่อนเสมอ ห้ามส่ง prompt เข้า model เพื่อถาม quota
2. **Never fake user:** recovery wake/resume ต้อง `created_by = 'system'` หรือ `agent`/`server` ตาม contract เดิม ห้ามปลอมเป็น user
3. **Never double count:** ใช้ provider `dedupe_key` + UNIQUE constraint; child usage ไม่ถูกเขียนซ้ำใน parent
4. **Never trust fixed window labels:** ใช้ `window_duration` และ server-reported resets เสมอ ไม่ assume 5h/weekly ถาวร
5. **Never escape via shared quota illusion:** model อื่นใน account เดียวกันอาจใช้ pool เดียวกัน Router ต้องรู้ shared quota group
6. **Never leak credentials:** ใช้ `credential_ref` + fingerprint เท่านั้น; logs/errors ต้อง redact
7. **Never hard-stop on docs-only quota:** static public quota ใช้เป็น capacity hint เท่านั้น ต้องมี live/inferred evidence ก่อน enforce รุนแรง
8. **Preserve interactive access:** background autonomy ต้องไม่กิน reserve ของผู้ใช้ เว้นแต่ผู้ใช้ยกเว้นเอง
9. **Recovery must be idempotent:** arm/resume keys deterministic และ durable ผ่าน SQLite เพื่อรอดจาก restart
10. **Every routing decision is explainable:** เก็บ score, candidate reject reasons, quota snapshot version และ policy id เพื่อ audit/debug

---

# 10 — Implementation Roadmap เสนอสำหรับ SPEC v3.0

## Phase Q1 — Telemetry Foundation

- เพิ่ม `opensui-quota` skeleton, canonical types, `provider_accounts`, `quota_snapshots`, `quota_latest`, `usage_ledger`
- Implement Claude/Codex usage event ingestion จาก adapter ที่มีอยู่ใน `opensui-acp`
- Implement pricing engine และ dashboard read API
- เพิ่ม dedupe/reconciliation tests จาก transcript fixtures แบบ T3

## Phase Q2 — Subscription Limit Probes + Recovery

- Implement Claude, Codex, OpenCode probes และ generic HTTP quota source
- Implement stream update merger, adaptive polling, staleness, probe health
- Implement durable usage-limit recovery + failure holds ตาม T3/OpenBot semantics
- เพิ่ม Usage → Limits UI พร้อม pooled accounts/reset countdown/pace

## Phase Q3 — Router + Budget Governance

- เพิ่ม `opensui-router`, hard filters/scoring/explanations, budget policies 70/85/95 + reserve 20%
- ผูก `delegate_task`, thread creation และ scheduler เข้ากับ Router ทุกเส้นทาง
- Implement backup chain before-work/continue-work failover และ no-viable-backup UX

## Phase Q4 — Cost Governance + 24/7 Optimization

- cost-per-mission/ticket/PR scorecards
- reset-aware deferrable batch scheduler
- Telegram/mobile alerts
- Ollama/vLLM local GPU probes และ cost/performance comparison กับ cloud models

---

# 11 — Acceptance Test Matrix ขั้นต่ำ

| Test | Expected |
| :--- | :--- |
| Claude `five_hour=100`, `seven_day=42` | Router block เฉพาะ window ที่หมดและเลือก backup/failover ถูก |
| Codex sparse `account/rateLimits/updated` | merge ไม่ลบ field เดิม และ reset ใช้ exhausted window ที่ช้าสุด |
| reset text fallback | parse “Try again at …” ตาม timezone และไม่ resume ก่อนเวลา |
| transcript duplicate assistant blocks | usage ledger count ครั้งเดียวด้วย `dedupe_key` |
| compaction rewind cumulative counters | ไม่ติดลบและไม่ double count |
| quota probe failed | retain last good snapshot พร้อม stale badge ไม่ป้ายด้วย account อื่น |
| usage 84% + reserve 20% | background routine ถูก throttle แต่ interactive user ยังเข้าได้ |
| usage 95% | non-interactive hard stop; recovery/failover เท่านั้น |
| backup ทุกตัว limited | UI/alert บอกชัดว่า account เดียวกันอาจ share quota และเสนอ wait/reset credit/other account |
| server restartหลัง arm recovery | recovery durable resume โดยไม่ยิงซ้ำเพราะ deterministic keys |

---

# 12 — บทสรุปการออกแบบ

OpenSUI ควรถอด **ความละเอียดด้าน telemetry ของ T3 Code** มาเป็นแกนของ `opensui-quota` และถอด **ความแข็งแกร่งด้าน operational failover ของ OpenBot** มาเป็นแกนของ recovery/failover แต่ต้องยกระดับขึ้นอีกขั้นด้วย **Cost Governance + Quota-Aware Smart Router** ที่ผูกกับ 24/7 Active Engine โดยตรง

หัวใจที่ทำให้ OpenSUI ต่างจากทั้งสองต้นแบบคือ:

- **Exact attribution** ระดับ turn ถึง mission/ticket/PR
- **Multi-account pooled intelligence** ที่นำไปใช้ routing จริง ไม่ใช่แค่แสดงผล
- **Interactive reserve buffer** เพื่อไม่ให้ระบบอัตโนมัติแย่งโควต้ามนุษย์
- **Reset-aware scheduler** ที่จัด heavy batch หลัง quota refill
- **Explainable routing decisions** ที่ audit ย้อนหลังได้ทุกครั้ง

เมื่อรวมเข้ากับสถาปัตยกรรมเดิมของ SPEC (Pure Event/Outbox Core, Durable Threads, Budgeted Portable Handoff, Zero-Polling Wakeup) ระบบนี้จะทำให้ OpenSUI สามารถรัน autonomous agents ข้ามวันข้ามคืนได้อย่างประหยัด ปลอดภัย และไม่หลุดจากการควบคุมต้นทุนของผู้ใช้

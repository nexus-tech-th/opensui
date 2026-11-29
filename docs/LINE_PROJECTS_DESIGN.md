# OpenSUI LINE Team Projects & Multi-Agent Channel Design

**Status:** v1 architecture specification
**Implementation anchor:** `crates/opensui-notify/src/line.rs`
**Owner invariants:** OpenSUI Core remains MIT; policy is enforced in Rust; secrets never enter LINE, SQLite, transcripts, logs, diffs, or model context.

---

## 1. Purpose

OpenSUI must let an owner direct one or more persistent coding agents from LINE direct messages, groups, and rooms without turning ordinary group chatter into LLM spend or letting a forged button approve privileged work.

The design has four parts:

1. **Production-hardened LINE transport primitives** — webhook authentication, typed events, deterministic routing, opaque postbacks, Flex approval cards, and token-safe API calls.
2. **Team Projects registry** — durable project/agent/channel bindings that make project selection explainable and auditable.
3. **Interactive confirmation UX** — LINE Flex Confirm/Picker cards synchronized with the OpenSUI `Needs You` surface.
4. **Pull-on-demand context tools** — MCP tools that let an authorized agent inspect project bindings and bounded local channel history without pushing every message into model context.

---

## 2. LINE platform constraints that shape the architecture

### 2.1 No channel-history API

The LINE Messaging API does not provide a general “read previous group messages” API. Webhooks are the only reliable source of new user messages. Therefore OpenSUI must:

- ingest every verified webhook into local durable storage, including messages that router logic decides not to answer;
- deduplicate by `webhookEventId` and channel/message identifiers because redelivery is expected (`deliveryContext.isRedelivery`);
- index text locally with SQLite FTS5 for pull-on-demand search;
- store large/raw artifacts outside SQLite when necessary, but keep metadata and redacted text searchable;
- never treat redelivery as a new command once its durable ingestion key has already been applied.

The intended local projections are:

- `channel_messages` — canonical redacted message/event projection;
- `channel_messages_fts` — FTS5 external-content index over searchable redacted text;
- `channel_message_quotes` — mapping from LINE message IDs / quote tokens to OpenSUI sender identity (`user`, `agent`, `system`) and agent ID where applicable;
- `channel_history_cursors` — bounded pagination state used by pull-on-demand tools.

LINE mention indexes and lengths are UTF-16 positions. All parsing and prompt cleanup must convert them to UTF-8 byte offsets without splitting Unicode scalar values or Thai combining sequences.

### 2.2 One bot identity per LINE Official Account in a group

A group can not magically host one independent LINE bot per agent. OpenSUI therefore supports two deployment shapes:

#### Dedicated OA mode

One LINE Official Account is bound to one OpenSUI agent.

- Best for high-trust owner DMs and small operational groups.
- In a DM, every text message is routed to the bound agent.
- In a group/room, ordinary chatter never wakes the agent. The agent is invoked only by:
  - a real mention of the bot (`mentionees[].isSelf == true` or the configured bot user ID),
  - a configured `@alias` belonging to the bound agent, or
  - a reply/quote to a message previously sent by that bound agent.

#### Multi-Agent Group Hub mode

One LINE Official Account acts as a shared hub for multiple agents.

- Ordinary unmentioned group chatter is recorded for history but **never triggers an LLM**.
- Routing is deterministic and uses, in precedence order:
  1. the longest cleanly delimited configured agent `@alias` (ASCII case-insensitive, Unicode/Thai-safe);
  2. a quote of a message attributed in local history to a known agent;
  3. a direct hub-bot mention.
- A bare hub mention in a multi-agent hub produces `NeedsAgentSelection` instead of guessing. A single-agent hub may route directly.
- Agent-authored replies use LINE `sender.name` / `sender.iconUrl` overrides where valid so humans can visually distinguish agents. Sender overrides are presentation only; durable attribution remains the OpenSUI agent ID in SQLite.
- Outbound message IDs and `quoteToken`s are stored so future replies can be attributed back to the correct agent.

This hybrid model preserves a clean trust boundary while acknowledging LINE's one-bot-per-group constraint.

---

## 3. Team Projects registry

The registry is control-plane metadata, not model memory. It must live in SQLite with additive migrations owned by `opensui-db` in a follow-up integration change.

### 3.1 Core tables

```sql
projects (
  id TEXT PRIMARY KEY,
  slug TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  root_path TEXT NOT NULL,
  default_branch TEXT,
  github_owner TEXT,
  github_repo TEXT,
  status TEXT NOT NULL DEFAULT 'active',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  archived_at TEXT
);

project_agents (
  project_id TEXT NOT NULL REFERENCES projects(id),
  agent_id TEXT NOT NULL,
  display_name TEXT NOT NULL,
  role TEXT NOT NULL DEFAULT 'worker',
  aliases_json TEXT NOT NULL DEFAULT '[]',
  priority INTEGER NOT NULL DEFAULT 100,
  enabled INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  PRIMARY KEY (project_id, agent_id)
);

project_channel_bindings (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects(id),
  channel_provider TEXT NOT NULL DEFAULT 'line',
  line_official_account_id TEXT NOT NULL,
  line_chat_type TEXT NOT NULL CHECK (line_chat_type IN ('user', 'group', 'room')),
  line_chat_id TEXT NOT NULL,
  routing_mode TEXT NOT NULL CHECK (routing_mode IN ('dedicated', 'group_hub')),
  bound_agent_id TEXT,
  default_agent_id TEXT,
  approval_policy TEXT NOT NULL DEFAULT 'owner_and_allowed_only',
  enabled INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL,
  UNIQUE (line_official_account_id, line_chat_type, line_chat_id, project_id)
);
```

Aliases are additionally normalized into a lookup table or deterministic index so a Thai/Unicode alias can not collide silently across agents. Control-plane writes must reject:

- empty aliases and aliases containing control characters;
- duplicate normalized aliases within a hub;
- bindings whose `bound_agent_id` or `default_agent_id` is not a member of the project/agent registry;
- approval policies weaker than the organization ceiling.

### 3.2 Pending action table

Interactive buttons carry only an opaque action reference. Server-side truth lives in `pending_channel_actions`:

```sql
pending_channel_actions (
  id TEXT PRIMARY KEY,                  -- random high-entropy opaque ID
  action_kind TEXT NOT NULL,            -- project_confirm, project_pick, attention_approval, history_page
  channel_binding_id TEXT NOT NULL,
  thread_id TEXT,
  attention_id TEXT,                    -- synchronized with Needs You when applicable
  project_id TEXT,
  allowed_choices_json TEXT NOT NULL,
  candidate_project_ids_json TEXT NOT NULL DEFAULT '[]',
  requester_line_user_id TEXT,
  approver_policy TEXT NOT NULL DEFAULT 'owner_and_allowed_only',
  state TEXT NOT NULL DEFAULT 'open',   -- open, completed, cancelled, expired, superseded
  idempotency_key TEXT NOT NULL UNIQUE,
  created_at TEXT NOT NULL,
  expires_at TEXT NOT NULL,
  completed_at TEXT,
  completed_by_line_user_id TEXT,
  completion_choice TEXT,
  outcome_json TEXT
);
```

A postback is valid only when the opaque `action_id` exists, is open, is unexpired, belongs to the same channel binding, permits the selected choice, and passes actor authorization. Completion is a single SQLite transaction that also emits the relevant outbox intent; duplicate taps become no-op success responses rather than duplicate work.

---

## 4. Project confidence model

Project selection uses deterministic evidence first and records every score component for audit. Model inference may explain a choice, but must not override access control or invent a project binding.

### 4.1 Evidence inputs

- exact channel/project binding;
- explicit `@alias` or quoted agent attribution;
- repository path, branch, issue/PR URL, or project slug in the prompt;
- recent thread/channel project continuity;
- agent membership and priority in candidate projects;
- recency-weighted local channel history (only after redaction).

### 4.2 Three confidence levels

| Level | Meaning | Required UX |
| --- | --- | --- |
| **High** | One unambiguous binding or explicit quote/alias resolves the project and agent. | Route directly for non-sensitive work; still use normal approval policy for risky actions. |
| **Medium** | One strongest project emerges but evidence is incomplete or stale. | Send `build_project_confirm_flex` with `✅ ยืนยัน เริ่มงานเลย`, `🔁 เปลี่ยนโปรเจค`, `❌ ยกเลิก`. |
| **Low / ambiguous** | Multiple plausible projects or insufficient evidence. | Send `build_project_picker_flex`; never auto-pick. Show up to four inline candidates and use Quick Reply overflow for additional candidates. |

Confidence is not a permission. High confidence never bypasses sandbox tiers, budget guards, owner approval, secret policy, or target-path locks.

---

## 5. Inbound routing contract

`resolve_line_message_route` in `opensui-notify` implements the pure routing primitive:

```text
LineRouteDecision::Ignore
  -> record in shared history only; no LLM wake, no outbox work intent

LineRouteDecision::RouteToAgent {
  agent_id,
  cleaned_prompt,
  matched_by
}
  -> create exactly one durable command/outbox intent under the resolved project/thread

LineRouteDecision::NeedsAgentSelection {
  candidates,
  cleaned_prompt
}
  -> ask the user to choose; do not invoke an agent
```

Rules:

1. **DM + Dedicated:** route directly to the bound agent.
2. **DM + Group Hub:** explicit alias first, then known quoted agent, then the configured default agent, otherwise selection.
3. **Group/Room + Dedicated:** only bot mention, bound-agent alias, or quote of the bound agent.
4. **Group/Room + Group Hub:** only known agent alias, known quoted agent, or direct hub mention.
5. A bare multi-agent hub mention is always `NeedsAgentSelection`.
6. `matched_by` is stable audit metadata (`alias`, `quote`, `bot_mention`, `direct_dedicated`, `default_agent`).
7. Leading routing tokens are stripped using LINE's UTF-16 mention spans or Unicode-safe alias byte ranges. Thai text and emoji must not be mangled.
8. Non-text messages, unknown event types, malformed sources, and ordinary chatter are ignored for execution while still eligible for durable history ingestion.

Routing remains pure. The engine performs SQLite state transition and outbox emission; network calls to LINE happen outside the state lock.

---

## 6. Postback and approval security

### 6.1 Envelope

LINE postback data is limited to 300 bytes and is visible to the client. OpenSUI uses:

```text
opensui:v1:<action_id>:<choice>[:<project_id>]
```

Choices:

- `approve`
- `reject`
- `pick`
- `switch_project`
- `load_more_history`

`action_id` is opaque, random, single-purpose, and meaningless without the server-side pending action row. IDs and project IDs use a conservative ASCII charset; whitespace, Unicode, colons, control characters, malformed prefixes, unknown choices, and data over 300 bytes are rejected.

### 6.2 Actor authorization

Default policy is **`owner_and_allowed_only`** and it is fail-closed:

1. Verify `x-line-signature` against exact raw bytes before JSON parsing.
2. Parse the typed postback event.
3. Decode `LinePostbackAction` strictly.
4. Load `pending_channel_actions` by `action_id`; missing, expired, completed, cancelled, or superseded rows fail closed.
5. Verify channel binding, action kind, project/candidate consistency, and allowed choice.
6. Resolve the LINE actor (`source.userId`) and compare it with the owner or explicit allowlist for that binding/action. Group membership alone is not approval authority.
7. Complete the action idempotently in one SQLite transaction and emit the resulting outbox intent.
8. Synchronize `attention_id` state with the OpenSUI `Needs You` projection so LINE and the web/desktop/mobile UI can not approve the same item twice.

Approval events are audit-logged with actor LINE user ID hash or pseudonymized identifier where possible. Raw profile data is retained only when operationally necessary.

### 6.3 What buttons must never do

- never embed secrets, access tokens, raw prompts, or bearer material in `postback.data`;
- never trust `displayText` or user-visible labels as policy;
- never approve solely because a postback has the right shape;
- never let a child agent mint or approve its own pending action;
- never paste secrets into LINE. Secret requests use the Private Vault Card flow and redacted audit status only.

---

## 7. Flex card contract

The implemented builders produce native LINE Flex bubbles:

### Project confirmation

`build_project_confirm_flex` displays:

- agent display identity;
- matched project name;
- repository/path evidence;
- concise task summary;
- buttons `✅ ยืนยัน เริ่มงานเลย`, `🔁 เปลี่ยนโปรเจค`, `❌ ยกเลิก`.

### Project picker

`build_project_picker_flex` displays up to four inline project candidates, `💬 ดึงแชทย้อนหลังเพิ่ม`, and `❌ ยกเลิก`. Additional candidates become LINE Quick Reply postback items, capped by LINE platform limits.

### Runtime approval

`build_attention_approval_flex` is the LINE projection of a `Needs You` item with `✅ อนุมัติ` / `❌ ปฏิเสธ` postbacks. It must reference the same attention/action state as other OpenSUI surfaces.

### Secret handoff

`build_secret_handoff_flex` explicitly tells the user never to paste secrets into LINE and links only to an HTTPS OpenSUI Private Vault Card. The card body must contain instructions, not secret material.

All human-readable card content must pass through `RedactionRegistry` before being handed to the builders. Control characters are stripped from display text. Sender names are trimmed to LINE's 20-character limit, forbidden case-insensitive `LINE` tokens are removed, and invalid/non-HTTPS icon URLs are omitted rather than sent.

---

## 8. Pull-on-demand MCP tools

The built-in control-plane MCP server should expose narrow tools. These are pull-based: channel history is not automatically inserted into prompts.

### `project_list`

Lists projects and agent memberships visible to the calling agent/parent thread.

**Boundaries:** project scope, workspace scope, enabled bindings only, redacted output. No cross-workspace discovery unless the parent already has that scope.

### `project_request_confirmation`

Creates a pending project confirmation or picker action and returns its opaque action ID/card payload metadata.

**Boundaries:** caller must be allowed to create work in the channel/project candidates. The tool never marks approval complete.

### `channel_history_recent`

Returns a bounded page of recent redacted messages for a channel binding.

Suggested inputs: `channel_binding_id`, `limit`, `before_message_id`.

**Boundaries:** hard maximum page size; rust-enforced channel access check; `RedactionRegistry` applied after database read and before tool output.

### `channel_history_search`

Searches local FTS5 channel history for a phrase/time range.

**Boundaries:** hard maximum results, mandatory channel scope, redacted snippets, no raw SQL exposure, no cross-channel OR bypass.

### `channel_history_around`

Returns a bounded window before/after a message ID, primarily for quote disambiguation.

**Boundaries:** center message must belong to an authorized channel; window is capped and redacted.

MCP authorization is enforced in Rust using the caller's thread/project lineage. Prompt text, tool descriptions, or agent-supplied claims are not policy. Output contains no bearer tokens, cookies, private keys, raw secrets, or unredacted personal data.

---

## 9. Ingestion, dedupe, and quote attribution flow

```text
LINE webhook POST
  -> capture exact raw body bytes
  -> verify HMAC-SHA256 x-line-signature
  -> typed parse
  -> dedupe by webhookEventId / message id in SQLite transaction
  -> redact and persist canonical message projection
  -> update FTS5 and quote attribution indexes
  -> deterministic route decision
  -> if Ignore: finish without LLM wake
  -> if Route/NeedsSelection: emit command/outbox intent in same transaction
  -> asynchronous outbox worker replies or pushes Flex/text outside the state lock
```

Outbound attribution flow:

```text
agent response ready
  -> redact + chunk text (<= 4,800 UTF-16 units conservative chunk, <= 5 messages/API batch)
  -> optionally attach valid sender.name/iconUrl override
  -> reply once with replyToken or push with idempotency policy
  -> persist sentMessages[].id and quoteToken -> OpenSUI agent identity
```

---

## 10. Operational constraints and failure behavior

- **Webhook verification:** fail closed on missing/invalid signature, malformed base64, empty secret, tampered body, or wrong channel secret.
- **LINE API base URL:** HTTPS only in production; plaintext HTTP is accepted exclusively for loopback tests (`localhost`, `127.0.0.1`, `::1`).
- **Token hygiene:** channel access tokens are wrapped in zeroizing storage, never logged, never included in `Debug`, errors, response bodies, SQLite rows, or audit text.
- **HTTP errors:** do not copy LINE error bodies into OpenSUI errors unless they have passed redaction and classification; upstream bodies may echo attacker-controlled metadata.
- **Loading animation:** clamp to LINE's valid 5–60 second range in five-second increments; use it only for one-on-one chats.
- **Rate limits:** batch at most five messages per reply/push call and use the conservative 4,800-unit chunk target rather than the absolute 5,000 platform maximum.
- **SQLite discipline:** no per-token writes; stream coalescing and WAL batching rules from the workspace covenant apply unchanged.
- **No fake users:** recovery/system/routine messages in history must use `created_by = 'system'` or `'routine'`, never `'user'`.
- **Time separation:** user activity, turn activity, and background wake timestamps remain separate so passive LINE ingestion does not defeat idle compaction or presence suppression.

---

## 11. Implemented primitive surface

`crates/opensui-notify/src/line.rs` currently provides:

- `verify_line_signature` — fail-closed HMAC-SHA256/base64 verification with constant-time MAC comparison;
- typed webhook event structures for message, postback, join, leave, follow, and unfollow envelopes;
- `LineRoutingMode`, `AgentAliasBinding`, `LineRouteDecision`, `LineRouteContext`, and `resolve_line_message_route`;
- strict `LinePostbackAction` codec;
- `LineSenderOverride` sanitization;
- project confirmation/picker, runtime approval, and secret handoff Flex builders;
- `LineAccessToken` and `LineMessagingClient` with reply, push, loading animation, user profile, and group member profile calls;
- UTF-8/Thai-aware conservative text chunking.

The database tables, MCP registration, engine wiring, webhook endpoint, and outbound outbox worker are intentionally outside this crate boundary and must be integrated in their owning layers (`opensui-db`, `opensui-mcp`, `opensui-engine`, and `opensui-server`) without weakening the invariants above.

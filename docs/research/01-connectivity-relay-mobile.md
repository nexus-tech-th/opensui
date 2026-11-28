# OpenSUI Connect — Connectivity, Relay, Pairing & Multi-Client Sync Architecture

> Research + Design Input สำหรับ OpenSUI Master Specification v3.0  
> Track 1: Connectivity, Relay, Pairing, Mobile & Multi-Client Sync  
> วันที่ศึกษา: 2026-11-28  
> แหล่งอ้างอิง: public repositories ของ `pingdotgg/t3code` และ `nightly-labs/openbot` เท่านั้น

---

## 0. Executive Summary

เอกสารนี้เสนอสถาปัตยกรรม **OpenSUI Connect**: connectivity layer แบบ zero-config, privacy-first สำหรับ OpenSUI ที่ครอบคลุม desktop/server/mobile/browser client และ multi-machine delegation ภายใต้ execution model เดียวกัน

ข้อค้นพบสำคัญจากการศึกษา T3 Code และ OpenBot:

1. **Transport ต้องเป็นเพียง route ไม่ใช่ execution model** — T3 Code แยก environment identity ออกจาก endpoint อย่างชัดเจน localhost/LAN, Tailscale, SSH และ T3 Connect เป็นเพียงเส้นทางไปหา environment เดียวกัน client ต้อง verify ว่า route นั้นตอบกลับเป็น environment ที่ถูกต้องก่อนส่ง credential เสมอ
2. **T3 Connect เป็น trusted broker ไม่ใช่ zero-trust relay** — relay ของ T3 ไม่อยู่ใน normal data path ส่วนใหญ่ เพราะใช้ Cloudflare Tunnel แต่ relay ยังถือ signing authority สำหรับ bootstrap credential ดังนั้นการ compromise relay signing key ยังเป็น residual trust assumption ที่ T3 ยอมรับไว้เอง
3. **OpenBot พิสูจน์แล้วว่า rendezvous/control plane แยกจาก data path ได้** — Signal relay ของ OpenBot ส่งต่อ SDP/ICE เท่านั้น; chats/files/commands ไม่ผ่าน Cloudflare หรือ control plane ตามปกติ และใช้ short-lived ES256 ticket + WebRTC direct/TURN
4. **OpenBot พิสูจน์แล้วว่า encrypted mobile push ผ่าน APNs/FCM ทำได้จริง** — host seal notification และ Live Activity payload ด้วย per-device key แล้วส่ง opaque ciphertext ผ่าน relay และ Apple/Google; mobile app/extension decrypt ฝั่ง device
5. **Resumable sync ต้องแยก 3 สิ่งออกจากกัน**: durable ordered log, projection snapshot และ ephemeral streaming delta — T3 ใช้ `afterSequence`, bounded replay window และ `snapshot-required`; OpenBot ใช้ collection diff + ordered log cursor + reset fallback
6. **Presence ต้อง explicit** — OpenBot เคยมี bug ที่ passive API read จาก desktop/web client ถูกนับเป็น “user active” ทำให้ suppress mobile push ผิด; OpenSUI ต้องไม่ infer presence จาก arbitrary API traffic
7. **Account identity ไม่จำเป็นสำหรับ remote access** — ทั้ง T3 และ OpenBot ใช้ cloud account เป็นศูนย์กลางในระดับหนึ่ง แต่ OpenSUI สามารถก้าวไปไกลกว่าได้ด้วย accountless device pairing: environment เป็นผู้มีอำนาจเดียวในการออก device grant และ relay เป็น dumb encrypted pipe เท่านั้น

Architectural decision หลักของ OpenSUI Connect:

- ใช้ **Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s** เป็น secure channel แบบ end-to-end ระหว่าง client device กับ environment ทุก transport tier
- ใช้ **X25519 static key** เป็น device/environment transport identity และใช้ **Ed25519 signing key** สำหรับ signed device grant, revocation และ Linked Environment authorization
- ใช้ relay เป็น **zero-knowledge rendezvous + encrypted WebSocket multiplexer** เท่านั้น relay ไม่ mint credential, ไม่ถือ session token, ไม่ถือ plaintext prompt/code/secret/notification content
- ใช้ route priority: `localhost -> LAN -> Tailscale/WireGuard -> WebRTC direct -> WebSocket relay` พร้อม route verification และ automatic failover
- ใช้ sync model แบบ hybrid: **collection diff** สำหรับ shell/workspace projections และ **per-thread ordered log cursor** สำหรับ transcript/events พร้อม `after_seq`, bounded replay window, `snapshot_required` fallback และ sync barrier
- ใช้ persistent offline action queue ที่ replay เฉพาะ idempotent command ด้วย `client_request_id` เดิมหลัง reconnect และไม่ auto-replay destructive/ambiguous mutation
- Mobile strategy: **PWA first -> Capacitor shell + native plugins** สำหรับ APNs/FCM, rich actions และ iOS Live Activities; เตรียม abstraction ให้ย้ายไป React Native/fully native ได้ถ้า constraint ด้าน background execution สูงกว่าที่คาด

สิ่งที่ต้องเพิ่มใน SPEC v3.0 โดยตรง:

- crates ใหม่: `opensui-connect`, `opensui-relay`, `opensui-sync` (หรือ fold `opensui-sync` เข้า `opensui-connect` ถ้าต้องการลด crate count)
- modules ใหม่ใน `opensui-server`: Connect endpoint, pairing UI/API, route supervisor, sync hub, push outbox worker, linked environment client
- SQLite tables ใหม่: `connect_devices`, `connect_pairing_sessions`, `connect_sessions`, `connect_environment_routes`, `linked_environments`, `connect_revocations`, `sync_command_receipts`, `sync_client_states`, `client_outbox_actions` (client-side schema), `push_devices`, `push_outbox`, `relay_registrations`

---

## 1. Research: T3 Code Connectivity & Relay Architecture

### 1.1 Core architecture: execution อยู่ที่ environment เสมอ

T3 Code กำหนด invariant ที่สำคัญมากไว้ใน `docs/internals/01_architecture.md` และ `docs/internals/05_remote.md`:

- execution เกิดเฉพาะใน environment ที่ own workspace เท่านั้น
- web, desktop และ mobile เป็น authenticated remote client ไม่ใช่ execution substitute
- client ต้องไม่แทนที่ filesystem, provider credentials หรือ machine state ของ environment ด้วย state ของตัวเอง
- localhost/LAN, Tailscale, SSH และ T3 Connect เป็นเพียง route ไปหา environment เดียวกัน ไม่เปลี่ยน execution semantics

นี่คือหลักการที่ OpenSUI ควรนำมาใช้แบบเต็มรูปแบบ เพราะ OpenSUI ต้องรองรับทั้ง local workstation, home GPU server, MacBook และ cloud VPS ผ่าน control plane เดียวกัน โดยไม่เกิด semantic drift ระหว่าง local และ remote

อ้างอิง public docs:

- <https://github.com/pingdotgg/t3code/blob/main/docs/internals/01_architecture.md>
- <https://github.com/pingdotgg/t3code/blob/main/docs/internals/05_remote.md>

### 1.2 Environment identity และ route trust

T3 แยกสิ่งต่อไปนี้ออกจากกันอย่างเคร่งครัด:

1. **Environment identity** — stable across restarts, port changes, tunnel reallocation และ network changes
2. **Endpoint hint** — IP, hostname, tunnel URL, LAN address หรือ Tailscale address เป็น untrusted hint เท่านั้น
3. **Credential/session** — ผูกกับ environment identity และ device proof key ไม่ใช่ผูกกับ URL โดยตรง

T3 มีข้อควรระวังที่เกี่ยวกับ OpenSUI โดยตรง:

- ห้าม fallback ไป loopback สำหรับ endpoint ที่คาดว่าเป็น shareable remote endpoint
- ต้อง probe/verify ว่า route ตอบกลับเป็น environment ที่คาดไว้ก่อนส่ง credential
- ห้าม credential ที่ pair ผ่าน HTTPS downgrade ไป plain HTTP
- multiple routes สามารถ coexist ได้ และ client ควรเลือก fastest working route แล้วกลับไปใช้ preferred route เมื่อ network เปลี่ยน

OpenSUI สามารถทำให้ invariant นี้แข็งแรงกว่า T3 ได้ เพราะเราจะไม่ใช้ bearer credential เป็นหลัก: ทุก sensitive RPC อยู่ใน Noise channel ที่ mutual-authenticated ด้วย static keys ดังนั้น endpoint spoofing จะ fail handshake ก่อนข้อมูลสำคัญหลุด

### 1.3 T3 Connect relay model

จาก `docs/internals/06_t3-connect.md`, `CloudLink.ts` และ `EnvironmentConnector.ts` ของ T3:

- cloud identity ใช้ Clerk
- relay จัดการ environment link, bootstrap credential และ managed tunnel allocation
- relay Worker ไม่อยู่ใน normal HTTP/WebSocket data path ส่วนใหญ่ เพราะ client เชื่อมต่อกับ managed tunnel hostname ของ environment โดยตรง
- exception หลักคือ automation/webhook path ที่ relay ต้อง forward
- relay mint request เป็น JWT ที่มี audience เช่น `t3-env:{environmentId}`, subject เป็น cloud user, `cnf.jkt` เป็น client proof-key thumbprint, scope เช่น `environment:connect`, nonce และ lifetime สั้นประมาณ 2 นาที
- environment verify issuer/audience/subject/thumbprint/scope/lifetime และ consume replay markers ก่อนออก one-time connect credential
- environment sign response ด้วย environment signing key เพื่อผูก credential, nonce, thumbprint, expiry และ environment id
- relay verify signed response นั้นอีกครั้งก่อนส่งกลับ client

T3 อธิบายตรงๆ ว่านี่คือ **trusted broker** ไม่ใช่ zero-trust relay เพราะ relay signing key ยังเป็นจุดที่ถ้า compromise แล้วสร้าง bootstrap authority ปลอมได้ แม้ relay จะไม่เห็น session token สุดท้ายก็ตาม

**Design lesson สำหรับ OpenSUI:** อย่าให้ relay mint credential เลย relay ควรทำได้แค่ rendezvous, routing, rate limiting และ push forwarding สำหรับ opaque ciphertext เท่านั้น

อ้างอิง:

- <https://github.com/pingdotgg/t3code/blob/main/docs/internals/06_t3-connect.md>

### 1.4 T3 authentication และ scoped sessions

T3 ใช้ model ที่ pairing delegate scoped grant:

- exchange สามารถ narrow scope ได้ แต่ห้าม widen
- socket authentication ไม่ได้ authorize ทุก RPC อัตโนมัติ; แต่ละ RPC method ต้อง declare/check required scope ใน `RpcAuthorization.ts`
- bearer/cookie/DPoP session ใช้ scoped session model เดียวกัน
- invalid DPoP ต้อง fail ไม่ fallback เป็น bearer เงียบๆ
- WebSocket client mint short-lived ticket ผ่าน authenticated HTTP เพื่อไม่ให้ long-lived token อยู่ใน socket URL
- DPoP proof verify method, URL, thumbprint, access-token hash, time window และ replay marker
- plain pairing-link session renew ได้ แต่ T3 Connect/CLI/desktop/peer-link session ไม่ self-renew เพื่อให้ revocation มีผลจริง

OpenSUI สามารถ simplify ตรงนี้ได้มาก เพราะ Noise static key คือ authentication ของ session อยู่แล้ว ไม่ต้องใส่ bearer token ใน URL และไม่ต้อง mint WebSocket ticket แต่ยังต้องคงหลักการสำคัญ:

1. transport authentication ไม่ใช่ authorization
2. ทุก RPC ต้องมี required capability/scope ชัดเจน
3. grant narrowing เท่านั้น ห้าม widening
4. revocation ต้อง terminate session ทันทีและกัน reconnect

อ้างอิง:

- <https://github.com/pingdotgg/t3code/blob/main/docs/internals/04_environment-auth.md>

### 1.5 T3 client connection runtime และ sync protocol

จาก `docs/internals/09_connection-runtime.md` และ contracts ของ orchestration sync:

- มี connection supervisor หนึ่งตัวต่อ environment เป็น sole owner ของ transport retry
- transient failure ใช้ jittered capped exponential backoff
- offline/auth failure รอ explicit wakeup เช่น network change, foregrounding หรือ user action
- foreground/network change probe session เดิมก่อน ไม่ blind reconnect
- transport health และ data freshness เป็นคนละเรื่อง: socket healthy ไม่ได้แปลว่า projection synchronized
- involuntary disconnect เก็บ registration/cache/projection ไว้; explicit removal เท่านั้นที่ clear credential/cache/draft
- reconnect ไม่ auto-replay mutation; retry/idempotency เป็นความรับผิดชอบของแต่ละ operation
- shell snapshot เป็น partial ได้: idle subagent และ older settled thread อาจถูก omit และ load on demand
- unknown event type ต้อง skip แต่ยัง advance resume cursor เพื่อ forward compatibility

Contract-level behavior ที่สำคัญ:

- `OrchestrationV2SubscribeShellInput.afterSequence` เป็น resume cursor
- stream item มี `synchronized`, `snapshot-required`, `snapshot`, `project.updated`, `project.removed`, `thread.updated`, `thread.removed`
- ถ้า server replay gap ไม่ได้ และ client อนุญาต fallback จะส่ง `snapshot-required`; client download gzip HTTP snapshot แล้ว subscribe ใหม่จาก cursor ของ snapshot
- `knownProjectIdentities` ลดการส่ง repository identity metadata ซ้ำ
- thread stream มี `synchronized`, `snapshot`, `event`, `unknown-event`
- `historyCursor` เป็น opaque cursor แยกจาก live event cursor; history เป็น bounded window ไม่ใช่ complete timeline

**Design lesson:** OpenSUI ต้องไม่พยายาม reconstruct ทุกอย่างจาก event log แบบไม่จำกัด retention sync protocol ต้องยอมรับ bounded replay window และมี snapshot fallback เป็น first-class path ตั้งแต่วันแรก

อ้างอิง:

- <https://github.com/pingdotgg/t3code/blob/main/docs/internals/09_connection-runtime.md>

### 1.6 T3 mobile notification และ agent awareness

T3 mobile background push ต้องใช้ T3 Connect; direct/Tailscale อย่างเดียวไม่พอสำหรับ background push บน mobile เนื่องจาก platform push infrastructure เป็นของ Apple/Google

Host-side `AgentAwarenessRelay` ของ T3:

- observe orchestration events
- project thread state เป็น awareness state
- sign relay publish proof ด้วย environment signing key
- publish ไป relay ด้วย environment credential
- sanitize/truncate detail และ redact failure detail
- retry ด้วย backoff และรักษา terminal state ที่ห้ามหาย

Relay-side `AgentActivityPublisher` fan-out ไปยัง delivery users ตาม preference และส่งผ่าน FCM/APNs พร้อม payload size budget เช่น APNs 4096 bytes และ FCM ประมาณ 4 KiB

**Gap สำคัญ:** awareness payload ของ T3 ไม่ได้ถูกออกแบบเป็น end-to-end encrypted notification envelope ในระดับเดียวกับ OpenBot ดังนั้น OpenSUI ควรใช้ T3 เป็น reference ด้าน state projection และ delivery lifecycle แต่ใช้ OpenBot เป็น reference ด้าน notification privacy

---

## 2. Research: OpenBot Remote Access, Signal, Sync & Notifications

### 2.1 OpenBot remote architecture: control plane แยกจาก data path

OpenBot มี document `remote/README.md` ที่ชัดเจนมาก:

- Remote API/Signal relay ส่งต่อ SDP และ ICE สำหรับ WebRTC
- team files, chats, commands และ video ไม่ผ่าน Remote API หรือ Cloudflare ตามปกติ
- account service ที่เป็น Cloudflare Worker ตรวจ membership และ sign short-lived ES256 ticket
- client และ host เปิด `WSS /v1/signal`
- Signal validate ticket locally ผ่าน JWKS
- Signal ส่งต่อ SDP/ICE และออก resume token พร้อม time-limited coturn credential
- Chromium สร้าง WebRTC; Team API ใช้ `rpc`, `events`, `files` channels
- ICE เลือก direct P2P หรือ relay ผ่าน coturn; Cloudflare ไม่อยู่ใน data path
- Signal ไม่มี database และไม่เก็บ token, SDP, ICE, file names หรือ message contents นอกจาก in-memory routing state
- resume token มีอายุ 10 นาที และ reconnect ส่วนใหญ่ validate local ได้โดยไม่ถาม control plane
- session ending/access revocation เขียน durable outbox แล้วส่งไป Signal

นี่เป็น proof ว่า production system สามารถทำ remote access โดย control plane ไม่ถือ user content ได้จริง แต่ OpenBot ยังพึ่ง cloud account + ticket signing authority สำหรับ membership และ session authorization

อ้างอิง:

- <https://github.com/nightly-labs/openbot/blob/main/remote/README.md>
- <https://github.com/nightly-labs/openbot/blob/main/docs/self-hosting.md>

### 2.2 Self-hosting trust coupling ของ OpenBot

OpenBot self-hosting guide ระบุข้อจำกัดสำคัญ:

- hosted account service ไม่ issue ticket ให้ Signal ของคนอื่น เพราะ ticket ที่ key เดียวกัน sign จะเปิด hosted Signal ได้ด้วย
- ดังนั้น self-hosted Signal ต้องมี self-hosted account service พร้อม key ของตัวเอง
- accounts แยกจาก hosted service โดยสมบูรณ์
- desktop/phone ทุกเครื่องต้องใช้ service เดียวกัน
- invitations เป็น `openbot://join` links ที่ต้อง copy เอง
- hosted browser client, hosted servers, GitHub App, Slack/Telegram bots และ iPhone Live Activity relay ไม่ทำงานใน self-hosted mode เพราะต้องใช้ secrets ของผู้พัฒนา

**Design lesson:** OpenSUI ต้องออกแบบ trust boundary ให้ self-host relay ได้โดยไม่ต้อง self-host account service ทั้งระบบ หากใช้ accountless device pairing, relay จะไม่มี signing authority จึงไม่เกิด coupling แบบนี้

### 2.3 OpenBot sync-v1: collection/log hybrid sync

OpenBot `docs/architecture/sync.md` มี sync design ที่ตรงกับความต้องการของ OpenSUI มาก:

- client เก็บ live copy ของ host data ใน memory; host เป็น source of truth เสมอ
- writes ยังใช้ Team API routes เดิม ไม่มี second delivery loop
- มี sync data 2 ชนิด:
  - **collection**: keyed rows เช่น channel list; client ส่ง `[key, version]` ที่มีอยู่ แล้ว host ส่ง diff
  - **log**: ordered list ยาว เช่น chat messages; client เก็บ newest window + older pages; host ส่ง changes after cursor
- wire messages เช่น `sync-subscribe`, `sync-changes`, `sync-barrier`, `sync-log-subscribe`, `sync-log-changes`, `sync-log-older`, `sync-log-page`
- log cursor เป็น opaque; host ส่ง `reset` เมื่อ resume ไม่ได้ เช่น cursor เก่าเกิน retention
- streaming text ไม่อยู่ใน durable log; ใช้ delta events แยก แล้ว row สมบูรณ์ค่อยมาทาง log เมื่อ write แล้ว
- `references` เป็น side map สำหรับ row ที่ถูก quote/reference แต่ไม่อยู่ใน window
- limit เช่น 1,000 entries, 192 KiB ต่อ chunk, 200 rows ต่อ log window/page

จุดที่เหมาะกับ OpenSUI มากคือ model นี้ไม่บังคับให้ทุก projection เป็น event-sourced replay ทั้งหมด shell/workspace state ที่ mutate บ่อยใช้ collection diff ได้ ส่วน transcript/event timeline ใช้ ordered log ตามลักษณะข้อมูลจริง

อ้างอิง:

- <https://github.com/nightly-labs/openbot/blob/main/docs/architecture/sync.md>

### 2.4 OpenBot mobile push และ sealed notifications

OpenBot `docs/architecture/channels-and-messaging.md` อธิบาย notification pipeline ละเอียดมาก:

- phone register กับทุก server ที่ support capability เช่น `push-notifications-v1` หรือ `push-notifications-android-v1`
- registration มี platform token, per-host secret, language, notification level, mute end, preview switch, sound, Live Activity state และ `away`
- host เก็บ registration ใน local user data file เพื่อให้ push ยังทำงานหลัง host restart
- host ส่งเฉพาะเมื่อ phone away หรือ connection closed
- host hold event ไว้ 5 นาทีเพื่อกัน race ที่ iOS suspend app ก่อนบอก `away`
- host suppress push เมื่อ user ใช้ desktop อยู่จริง โดยใช้ input focus, member activity และ computer activity window สั้นๆ เช่น 30 วินาที
- notification payload ถูก seal ด้วย keys ที่ derive จาก per-host secret
- Worker/relay สร้าง APNs payload ที่มีเพียง generic title เช่น “OpenBot” บวก sealed bytes และ `mutable-content`
- iOS Notification Service Extension decrypt และแสดง agent name/text ฝั่ง device
- Android ใช้ high-priority FCM data message ที่มี sealed bytes; Android service decrypt และสร้าง notification locally
- notification ไม่มี privileged inline action เพราะ action จะต้องเชื่อมกลับ host และ mobile OS ไม่รับประกัน background WebRTC/connectivity

OpenBot ยังทำ Live Activity privacy ได้น่าสนใจ:

- phone และ host build Live Activity view จาก shared props model เดียวกัน
- เมื่อ iOS background app, phone register Live Activity push token กับ host พร้อม `away: true`
- host publish update อย่างมาก once/second
- priority 10 ใช้เฉพาะ alert, new request, failure, reply และ completion เพราะ iOS มี hourly priority-10 budget
- priority 5 ใช้กับ routine state change
- unchanged state refresh ทุก 10 นาทีเพื่อเลื่อน stale date
- idle state end activity
- props ถูก seal ด้วย keys derived จาก phone-generated per-host secret; relay และ Apple อ่าน content ไม่ได้

อ้างอิง:

- <https://github.com/nightly-labs/openbot/blob/main/docs/architecture/channels-and-messaging.md>

### 2.5 OpenBot presence lesson

OpenBot เคยมีปัญหา passive/non-GET API reads จาก idle open desktop/web client ถูกนับเป็น member use และ suppress mobile push ผิด จึงต้องแยก passive route และใช้ explicit activity signal เช่น sent/answered/typed, focused window, input idle time

**Design lesson:** OpenSUI ต้องมี explicit presence model:

- `active_input` = keyboard/pointer input หรือ user intentionally sent/answered/typed
- `visible_client` = window visible/focused
- `passive_read` = background polling/sync ไม่ใช่ activity
- push suppression ใช้เฉพาะ explicit activity ไม่ใช่ arbitrary API traffic

---

## 3. Design Goals และ Non-Goals ของ OpenSUI Connect

### 3.1 Goals

1. **Zero-config remote access** — user scan QR หรือกรอก short code แล้วเชื่อม environment ได้โดยไม่ตั้งค่า router/firewall/VPN
2. **Zero-knowledge relay** — relay ไม่เห็น prompt, code, file content, secret, command, terminal output หรือ sensitive notification text
3. **Transport-independent execution** — execution อยู่ที่ environment เสมอ ไม่ว่า client จะเชื่อมผ่าน tier ใด
4. **Multi-client sync ที่ resilient** — mobile network หลุด/สลับ Wi-Fi/cellular แล้ว resume ได้โดยไม่ refetch ทั้ง workspace
5. **Offline-capable user actions** — action ที่ปลอดภัยและ idempotent ต้อง queue ได้ และ optimistic UI ต้องไม่ปลอมเป็น server-confirmed state
6. **Multi-machine Linked Environments** — user delegate task ไป home GPU server, MacBook หรือ VPS จาก UI เดียว โดย authorization ceiling ชัดเจนและไม่ transitive
7. **Self-hostable** — `opensui-relay` ต้องเป็น open-source binary ที่ self-host ได้โดยไม่ต้องพึ่ง hosted account service
8. **Mobile-first awareness** — `Needs You`, approval, failure, PR ready และ completion ต้องถึงผู้ใช้แบบ privacy-preserving และไม่ spam

### 3.2 Non-goals สำหรับ v3.0

- ไม่ทำ federated multi-hop mesh network
- ไม่ทำ generalized end-user cloud account system ถ้าไม่จำเป็น
- ไม่ทำ P2P CRDT collaborative editing ของ canonical workspace state
- ไม่ให้ relay reconstruct plaintext metadata เพื่อ analytics
- ไม่ใส่ privileged action ที่ execute โดยไม่ยืนยัน session ลงใน push payload
- ไม่ใช้ relay เป็น trusted credential authority

---

## 4. OpenSUI Connect Architecture Overview

```text
┌─────────────────────────────────────────────────────────────────────┐
│                         OpenSUI Environment                         │
│  Canonical truth: SQLite + event log + orchestration projections    │
│                                                                     │
│  opensui-engine  ->  event log/outbox  ->  SyncHub                  │
│       │                                  │                          │
│       │                                  ├─ local WebSocket         │
│       │                                  ├─ LAN/mDNS endpoint       │
│       │                                  ├─ WireGuard/Tailscale     │
│       │                                  └─ RelayClient (outbound)  │
│       │                                                             │
│       └─ PushOutboxWorker -> sealed notification envelopes          │
└─────────────────────────────────────────────────────────────────────┘
                    │                         │
                    │ Tier 1/2 direct          │ Tier 3 relay
                    │                         │
┌───────────────────▼──────────┐   ┌──────────▼──────────────────────┐
│ Desktop / Browser / Mobile   │   │ opensui-relay                   │
│ client                       │   │ - accountless rendezvous        │
│                              │   │ - encrypted WS multiplexing     │
│ - Noise X25519 identity      │   │ - optional WebRTC signaling     │
│ - route supervisor           │   │ - push forwarding (opaque)      │
│ - offline outbox             │   │ - rate limits only              │
│ - sync projections/cache     │   │ - no plaintext user content     │
└──────────────────────────────┘   └─────────────────────────────────┘
```

Invariant หลัก:

1. **Canonical truth อยู่ที่ host SQLite/event log เท่านั้น**
2. **Relay เป็น transport ไม่ใช่ authority**
3. **Noise secure channel เป็น layer เดียวกันทุก route** ดังนั้น route downgrade ไม่ทำให้ security downgrade
4. **Transport authentication ไม่ใช่ RPC authorization**
5. **Client cache เป็น read model เท่านั้น** และต้องแสดง freshness/staleness อย่างซื่อสัตย์
6. **Relay รู้ metadata แต่ไม่รู้ content**; metadata minimization เป็นงานต่อเนื่อง ไม่ใช่สมมติฐานว่า metadata ไม่สำคัญ

---

## 5. Transport Tier Design

### 5.1 Tier 1 — Direct localhost / LAN

Use cases:

- desktop app บนเครื่องเดียวกับ engine
- browser client เปิดผ่าน localhost
- phone/tablet ใน LAN เดียวกัน
- LAN-only high-security mode ที่ไม่ต้องการ cloud relay

Design:

- server bind loopback เป็น default เสมอ
- LAN exposure ต้อง explicit opt-in ใน settings
- mDNS service type: `_opensui._tcp.local.`
- mDNS TXT records:
  - `v=1`
  - `env=<environment_id>`
  - `fp=<noise_public_key_fingerprint>`
  - `port=<port>`
  - `caps=<comma-separated capability markers>`
- mDNS เป็น untrusted discovery เท่านั้น client ต้อง verify fingerprint ด้วย Noise handshake ทุกครั้ง
- raw TCP/WebSocket ใช้ binary Noise frames เหมือน relay tier ไม่ใช่ plaintext JSON-RPC โดยตรง
- static PWA/control UI อาจ serve ผ่าน HTTPS/TLS หรือ localhost HTTP ได้ แต่ sensitive RPC/event/file traffic ต้องอยู่ใน secure channel เสมอ

Suggested Rust crate: `mdns-sd` สำหรับ service discovery; fallback คือ manual IP/port entry เพราะ corporate networks มัก block multicast

### 5.2 Tier 2 — Mesh VPN direct: Tailscale / WireGuard

Use cases:

- user มี Tailscale/WireGuard อยู่แล้ว
- VPS/cloud host ที่ expose เฉพาะ tailnet
- high-bandwidth multi-machine delegation เช่น artifact/file transfer

Design:

- route catalog เก็บ Tailscale/WireGuard endpoint เป็น hint เท่านั้น
- ไม่ trust source ของ hint จนกว่า Noise identity จะผ่าน
- route priority สูงกว่า relay เพราะ latency/bandwidth ดีกว่าและ metadata ไม่ผ่าน relay
- ไม่บังคับติดตั้ง Tailscale; เป็น optimization tier ไม่ใช่ dependency
- OpenSUI ไม่ควรพยายามจัดการ WireGuard keys ใน v3.0; integrate กับ existing mesh VPN มากกว่าเป็น VPN product เอง

### 5.3 Tier 3 — Zero-config E2EE relay

Use cases:

- phone อยู่นอก LAN และไม่มี mesh VPN
- laptop อยู่หลัง NAT/captive portal
- VPS หรือ home machine ที่ไม่มี public IP
- zero-config onboarding

Design หลัก:

- host เปิด outbound `WSS` ไปยัง `opensui-relay` และคง connection ไว้
- client เปิด outbound `WSS` ไปยัง relay เช่นกัน
- relay route logical stream ระหว่าง client และ host ผ่าน encrypted control/data frames
- Noise handshake เกิด end-to-end ระหว่าง client กับ host ใน stream นั้น ดังนั้น relay เห็นเพียง ciphertext
- relay ไม่มี account credential authority, ไม่ mint session token, ไม่ decrypt payload, ไม่ reconstruct prompts/code
- relay สามารถทำ rate limit, abuse control, byte accounting, connection metadata logging แบบ minimized และ push forwarding ของ opaque sealed envelope ได้
- default public relay เป็น convenience เท่านั้น; self-host ได้ด้วย `opensui-relay` binary และ QR/pairing payload มี relay URL ของตัวเอง

### 5.4 Optional WebRTC direct upgrade

OpenBot พิสูจน์ model Signal + WebRTC + coturn แล้ว แต่ OpenSUI ไม่จำเป็นต้องทำ WebRTC ใน MVP เพราะ encrypted WebSocket relay ครอบคลุม NAT traversal แล้ว อย่างไรก็ตามควรเผื่อ protocol ไว้:

1. client กับ host establish Noise over relay ก่อน
2. exchange WebRTC SDP/ICE ใน encrypted control channel
3. verify DTLS fingerprint ที่ส่งผ่าน Noise channel
4. migrate bulk data/file transfer ไปยัง WebRTC DataChannel เมื่อ direct path สำเร็จ
5. fallback กลับ WebSocket relay เมื่อ ICE ล้มเหลวหรือ network เปลี่ยน

ข้อดี: ลด relay bandwidth และ latency สำหรับ large artifacts/file sync  
ข้อเสีย: complexity ของ browser/mobile background behavior และ TURN operations  
ข้อเสนอ: ทำเป็น Phase 2 enhancement ไม่ใช่ blocker ของ SPEC v3.0

### 5.5 Route selection และ failover

แต่ละ environment มี ordered route candidates:

| Priority | Route kind | เหตุผล |
|---:|---|---|
| 0 | `localhost` | latency ต่ำสุดและไม่ออก network |
| 1 | `lan` | direct และ bandwidth สูง |
| 2 | `tailnet` / `wireguard` | direct encrypted network path |
| 3 | `webrtc-direct` | NAT traversal โดยไม่ผ่าน relay data path |
| 4 | `public-https` | ถ้า user configure public endpoint เอง |
| 5 | `relay-ws` | zero-config fallback เสมอ |

Route supervisor behavior:

- single supervisor per environment เป็น sole owner ของ retry/connect lifecycle
- endpoint resolution/connect attempt เป็น single attempt ต่อรอบ
- transient failure ใช้ capped exponential backoff + jitter เช่น 500ms -> 30s
- offline/auth failure ไม่ retry ตลอด; รอ explicit wakeups เช่น network change, foreground, user retry, route invalidation
- probe existing session ก่อนเมื่อ network/foreground change ไม่ blind reconnect
- transport health แยกจาก sync freshness; UI ต้องแสดง `connected`, `syncing`, `synchronized`, `offline`, `auth_required` ต่างกัน
- explicit environment removal เท่านั้นที่ล้าง credentials/cache/drafts; involuntary disconnect ต้องไม่ล้าง
- route migration ต้อง preserve in-flight request correlation หรือ fail อย่างชัดเจน ห้าม duplicate mutation

---

## 6. Pairing, Device Identity และ Security Model

### 6.1 Identity keys

แต่ละ environment และ device มี key 2 ชุด:

1. **Noise static key** — X25519 สำหรับ authenticated encrypted transport
2. **Signing key** — Ed25519 สำหรับ signed grants, revocation records และ Linked Environment statements

Fingerprint ใช้ Base32/Bech32-like encoding ของ `BLAKE2s-256` public key เช่น `env:ab12cd...` และ `dev:ef34gh...`

เหตุผลแยก key:

- transport key rotation ไม่จำเป็นต้องเปลี่ยน long-term signing identity
- signed statement อ่าน audit ได้ง่าย
- device grant/revocation มี cryptographic evidence ที่ไม่ผูกกับ relay

### 6.2 Noise handshake pattern

เลือก:

```text
Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s
```

เหตุผล:

- `XX` ให้ mutual authentication โดยทั้งสองฝั่งมี static keys และไม่ต้องรู้ key ของกันล่วงหน้าใน handshake layer
- `psk3` mix pairing pre-shared key เข้า handshake เพื่อป้องกัน relay/MITM enroll device โดยไม่มี out-of-band pairing secret
- `25519` ใช้ X25519
- `ChaChaPoly` เป็น AEAD ที่เหมาะกับ mobile/low-power devices
- `BLAKE2s` เร็วและมีขนาด digest เหมาะสม

Rust implementation ที่แนะนำ: `snow` crate โดย configure pattern `Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s` และ inject PSK ที่ position 3

คุณสมบัติที่ต้องมี:

- prologue ผูกกับ protocol version, environment id และ purpose เช่น `opensui-connect-v1`
- handshake payload เป็น encrypted structured payload ไม่ใช่ plaintext JSON ใน relay path
- transcript hash ใช้ derive Short Authentication String (SAS)
- session rekey ตาม Noise/implementation capability หรือ rotate session เมื่อใช้งานยาวเกิน policy
- close reason และ authentication failure ไม่ leak key material หรือ pairing secret

### 6.3 QR pairing payload

QR เป็น preferred path เพราะมี entropy สูงและไม่ต้องพิมพ์

ตัวอย่าง payload:

```text
opensui://pair?v=1
  &kind=environment
  &env=<environment_id>
  &fp=<environment_noise_public_key_fingerprint>
  &sid=<pairing_session_id>
  &psk=<base64url_32_byte_pairing_secret>
  &relay=<urlencoded_relay_url_optional>
  &lan=<urlencoded_lan_hint_optional>
  &exp=<unix_timestamp>
```

Security requirements:

- `psk` ต้องสุ่มอย่างน้อย 256 bits จาก CSPRNG
- `sid` เป็น public random identifier ไม่ใช่ secret
- pairing session ใช้ครั้งเดียวและ TTL สั้น เช่น 10 นาที
- QR ต้องถือเป็น password ไม่ log ไม่ส่ง analytics และ redact ใน diagnostics
- host เก็บ raw PSK ใน OS secure storage หรือ memory เท่านั้น; SQLite เก็บ `psk_secret_ref` ไม่เก็บ secret จริง

### 6.4 Short-lived pairing code

สำหรับ device ที่ scan QR ไม่ได้:

- format เช่น `XXXX-XXXX-XXXX` จาก Crockford Base32 12 ตัวอักษร ประมาณ 60 bits entropy
- TTL 10 นาที, one-time use, max 5 attempts
- host/register side rate-limit ต่อ environment + IP/device identity
- relay pairing directory rate-limit ต่อ lookup key และ IP
- typed code path ต้องแสดง SAS ทั้งสองฝั่งเสมอ เช่น `ABCD-EFGH` ให้ user compare ก่อน approve
- QR path ที่มี full fingerprint + high entropy PSK อาจ auto-trust ได้ถ้า host policy อนุญาต แต่ยังแสดง device label ให้ยืนยัน

Lookup design:

```text
lookup_key = BLAKE2s("opensui-pair-lookup-v1" || normalized_code)
pairing_psk = HKDF-BLAKE2s(
  ikm = normalized_code_secret_material,
  salt = "opensui-pairing-v1",
  info = pairing_session_id
)
```

Relay เก็บเพียง `lookup_key -> encrypted/sealed offer` หรือ ephemeral mailbox ระยะสั้น ไม่เก็บ normalized code และไม่สามารถใช้ lookup key เป็น PSK ได้

### 6.5 Device enrollment flow

1. host สร้าง pairing session พร้อม one-time PSK, expiry และ requested scope policy
2. client scan QR หรือกรอก code
3. client เลือก route จาก hint หรือ relay rendezvous
4. เปิด logical stream แล้วทำ `Noise_XXpsk3` handshake
5. client ส่ง encrypted `PairingClientHello`:
   - device id / label / platform / app version
   - device Noise static public key
   - device Ed25519 signing public key
   - requested scopes/capabilities
   - client nonce
6. host verify pairing session, expiry, remaining use และ scope policy
7. host แสดง confirmation UI: device label, platform, SAS, requested scopes
8. เมื่อ approve host สร้าง signed `DeviceGrantV1` และบันทึก `connect_devices`
9. client pin environment fingerprint + host key และเก็บ signed grant ใน secure storage
10. pairing session ถูก consume ทันทีและไม่ reuse

### 6.6 Session model และ revocation

- Noise static key identify device ใน reconnect; host lookup `connect_devices.key_fingerprint`
- ไม่มี long-lived bearer token ใน socket URL
- session มี idle expiry เช่น 30 วันสำหรับ normal paired device และสั้นกว่าสำหรับ high-risk scope
- revocation ของ device:
  1. set `trust_state='revoked'`, `revoked_at`
  2. terminate active sessions ทันที
  3. reject future Noise handshake application payload
  4. publish signed `connect_revocations` record สำหรับ audit/linked environments
  5. remove push registration และ pending push outbox rows ของ device นั้น
- environment key rotation ต้องทำผ่าน signed rotation statement และ user verification เพราะเป็น high-impact operation

### 6.7 Authorization scopes

ตัวอย่าง scopes ที่ควร define ใน SPEC v3.0:

| Scope | ความหมาย |
|---|---|
| `orchestration:read` | อ่าน thread/project/event projections |
| `orchestration:write` | สร้าง thread/message/task และ trigger agent work |
| `attention:respond` | ตอบ approval/question/input request |
| `terminal:operate` | อ่าน/เขียน terminal session ที่ user-visible |
| `filesystem:read` | อ่าน file/diff/artifact metadata ตาม project boundary |
| `filesystem:write` | เขียนไฟล์/apply patch ผ่าน controlled operation |
| `notifications:register` | register push token/notification preferences |
| `environments:read` | อ่าน linked environments และ route status |
| `environments:manage` | pair/link/revoke environment/device |
| `admin:full` | owner-level administrative control |

Rules:

- transport authentication ไม่ใช่ authorization
- ทุก RPC declare required scopes
- grant แคบลงได้แต่ห้ามขยาย
- sensitive operation ต้องมี audit event เช่น approve/revoke/link/delegate
- scopes เช่น `admin:full` ควรแยกจาก day-to-day mobile scopes เพื่อลด blast radius

---

## 7. Zero-Knowledge Relay Protocol

### 7.1 Relay responsibilities

`opensui-relay` ทำได้เพียง:

- accept outbound WebSocket connections จาก host/client
- pairing rendezvous ระยะสั้น
- logical stream routing/multiplexing
- flow control/backpressure
- rate limiting และ abuse prevention
- forward opaque sealed notification envelopes ไปยัง APNs/FCM/WebPush push gateway ถ้า enable
- optional WebRTC signaling relay ใน Phase 2

Relay ห้าม:

- mint host/client session credential
- terminate Noise/TLS แทน host ในลักษณะที่เห็น plaintext application payload
- decrypt/re-encrypt application content
- persist prompts, code, messages, file names, command output หรือ notification plaintext
- silently upgrade/downgrade security parameters
- trust client-supplied identity โดยไม่ proof

### 7.2 Mailbox และ anti-hijack model

เพื่อหลีกเลี่ยง account system:

- environment ใช้ Noise static public key เป็น identity root ของ remote endpoint
- host register mailbox ด้วย proof of possession ของ environment Noise private key
- client derive/lookup mailbox จาก environment public key fingerprint หรือ pairing payload
- optional privacy enhancement: mailbox id เป็น rotating opaque id ที่ derive จาก env public key + relay epoch เพื่อไม่ expose static environment id ต่อ passive relay observer

ตัวอย่าง:

```text
mailbox_id = base64url(BLAKE2s(
  "opensui-mailbox-v1" || env_noise_public_key || relay_epoch
))
```

Relay verify registration challenge:

1. relay ส่ง random registration nonce
2. host sign/encrypt proof ผ่าน Noise key control handshake หรือ sign ด้วย environment Ed25519 key
3. relay bind mailbox กับ current host socket จนกว่า disconnect/expiry
4. active mailbox ไม่ถูก hijack โดย key เดิมจาก connection อื่นจนกว่า lease หมดหรือ proof rotation ถูกต้อง

### 7.3 WebSocket multiplexing frames

Relay connection เดียว multiplex หลาย logical streams:

```rust
pub enum RelayFrame {
    Open {
        v: u8,
        mailbox_id: String,
        stream_id: u64,
        client_instance_id: String,
        pairing_session_id: Option<String>,
        max_chunk_bytes: u32,
    },
    OpenAck {
        stream_id: u64,
        accepted: bool,
        error: Option<RelayErrorCode>,
    },
    Data {
        stream_id: u64,
        payload: bytes::Bytes,
    },
    Credit {
        stream_id: u64,
        bytes: u32,
    },
    Close {
        stream_id: u64,
        reason: RelayCloseReason,
    },
    Ping {
        nonce: u64,
    },
    Pong {
        nonce: u64,
    },
}
```

Requirements:

- binary length-prefixed frames บน WebSocket
- per-stream credit-based flow control เพื่อไม่ให้ slow mobile client ทำ host memory blowup
- max chunk default เช่น 64 KiB; coalesce แต่ห้าม reorder
- relay ไม่ inspect `payload` เว้นแต่ size/timing metadata
- host demux `stream_id` แล้ว feed เข้า Noise handshake/transport state ของ stream นั้น
- malformed control frame close connection ด้วย protocol error
- no automatic mutation replay เมื่อ logical stream reconnect

### 7.4 Relay data retention

Default relay storage:

| Data | Storage | Retention |
|---|---|---|
| active host socket/mailbox | memory | จน disconnect |
| active client stream | memory | จน disconnect |
| pairing offer/mailbox | memory หรือ SQLite TTL row | สูงสุด 10 นาที |
| push envelope retry | SQLite/Redis-like queue | สูงสุด 24 ชม. และเฉพาะ ciphertext |
| access/rate-limit counters | memory/SQLite aggregate | สั้นที่สุดเท่าที่ abuse control ต้องการ |
| prompts/code/messages/files | ห้ามจัดเก็บ | ไม่มี |

Self-hosted relay ใช้ SQLite ได้เพราะ state น้อยมาก; high-availability hosted relay อาจเพิ่ม Postgres/Redis ภายหลัง แต่ไม่ใช่ requirement ของ v3.0

---

## 8. Sync Protocol: Resumable Event Stream + Delta Catch-up

### 8.1 Sync data taxonomy

OpenSUI ควรใช้ hybrid model ที่รวมข้อดีของ T3 และ OpenBot:

1. **Collections** — keyed projection rows เช่น projects, thread summaries, attention items, environments, provider status
2. **Logs** — ordered transcript/event rows เช่น thread messages, command receipts, execution timeline
3. **Ephemeral deltas** — streaming tokens, terminal output chunks, typing indicators, progress percentages ที่ไม่จำเป็นต้อง replay ครบทุกชิ้น
4. **Snapshots** — bounded compressed projection state สำหรับ cold start หรือ cursor-too-old recovery

### 8.2 Collection sync

Collection sync message มีลักษณะใกล้ OpenBot:

```rust
pub struct SyncSubscribeCollection {
    pub collection: String,
    pub have: Vec<(String, String)>, // key, version hash
    pub more: bool,
}

pub enum CollectionSyncServerMessage {
    Changes {
        collection: String,
        upserts: Vec<SyncRow>,
        deletes: Vec<String>,
        synced: bool,
    },
    Barrier { id: String },
    Unavailable { collection: String, reason: String },
}
```

Row versioning:

```text
version = base64url(SHA256(canonical_row_json))[0..16]
```

Behavior:

- host diff เฉพาะสิ่งที่ viewer มีสิทธิ์เห็น
- deletes ส่งเฉพาะ keys ที่ client เคยมี ไม่ leak keys ของ row ที่ viewer มองไม่เห็น
- change coalescing ทำฝั่ง host ใน microtask/short window เพื่อลด event storm
- barrier ใช้ยืนยันว่า mutations ก่อนหน้า propagate แล้ว เช่นก่อนแสดง “saved” หรือปิด optimistic state

### 8.3 Thread/event log sync with `after_seq`

ใช้ per-stream monotonically increasing sequence ไม่ใช่ global sequence ดิบ เพื่อหลีกเลี่ยง gap เมื่อ filter by thread:

```rust
pub struct SubscribeThread {
    pub thread_id: String,
    pub after_seq: Option<u64>,
    pub limit: u32,
    pub accept_bounded_snapshot: bool,
    pub accept_deduped_bodies: bool,
    pub max_chunk_bytes: u32,
}
```

Server stream items:

```rust
pub enum ThreadSyncItem {
    Snapshot {
        snapshot_seq: u64,
        projection: ThreadProjection,
        history_cursor: Option<String>,
        partial: bool,
    },
    Event {
        seq: u64,
        event: OrchestrationEvent,
    },
    UnknownEvent {
        seq: u64,
        event_type: String,
    },
    Cursor {
        seq: u64,
    },
    SnapshotRequired {
        reason: SnapshotRequiredReason,
        minimum_supported_seq: u64,
    },
    Synchronized {
        seq: u64,
    },
}
```

Rules:

- `after_seq = null` หมายถึง initial bounded snapshot + live continuation
- `after_seq` ที่ replay ได้: server ส่ง durable deltas จนถึง current แล้วส่ง `Synchronized`
- `after_seq` เก่าเกิน replay window: ส่ง `SnapshotRequired` ไม่พยายาม patch ครึ่งๆ
- client download compressed snapshot แล้ว subscribe ใหม่ด้วย `after_seq = snapshot_seq`
- unknown event type ต้อง advance cursor แต่ไม่ crash client
- history pagination ใช้ opaque `history_cursor` แยกจาก `after_seq` เสมอ
- event log retention เป็น bounded window; projections ต้อง rebuild จาก snapshot+latest state ไม่ใช่ event log ตั้งแต่ genesis

### 8.4 Ephemeral streaming delta

Token streaming/terminal output ไม่ควรทำให้ durable event log พุ่งโดยไม่จำเป็น:

```rust
pub struct EphemeralDelta {
    pub stream_key: String,
    pub epoch: u64,
    pub offset: u64,
    pub kind: DeltaKind, // token, terminal_chunk, progress, typing
    pub payload: serde_json::Value,
}
```

Rules:

- ไม่รับประกัน replay ครบทุก delta
- ถ้า client miss delta สามารถรอ durable row update หรือขอ current partial body ใหม่
- server coalesce deltas สำหรับ lagging client
- sequence/epoch ป้องกัน stale delta overwrite newer state
- transport อาจ drop ephemeral delta ใต้ backpressure แต่ห้าม drop durable event

### 8.5 Sync freshness model

แยก state อย่างชัดเจน:

```rust
pub enum DataFreshness {
    OfflineCache,
    Connecting,
    Syncing,
    Synchronized { seq: u64, at: Timestamp },
    SnapshotRequired,
    Stale { last_seq: u64, disconnected_for_ms: u64 },
}
```

UI requirements:

- cached projection อ่าน offline ได้ แต่ต้อง label เป็น offline/stale
- cached projection ห้าม overwrite newer live data
- socket connected ไม่เท่ากับ synchronized
- write action ต้องไม่พึ่ง assumed freshness; server validate command precondition เสมอ

---

## 9. Offline Action Queue และ Optimistic UI

### 9.1 Client outbox

Client แต่ละประเภทมี durable local outbox:

- web/PWA: IndexedDB transaction store
- mobile Capacitor: SQLite หรือ secure app storage
- desktop: SQLite/local app state

```rust
pub struct OfflineAction {
    pub client_request_id: Uuid,
    pub environment_id: EnvironmentId,
    pub command_type: String,
    pub payload: serde_json::Value,
    pub precondition: Option<CommandPrecondition>,
    pub optimistic_projection: Option<serde_json::Value>,
    pub created_at: Timestamp,
    pub status: OfflineActionStatus,
    pub attempts: u32,
    pub next_retry_at: Option<Timestamp>,
}
```

### 9.2 Replay rules

1. reconnect แล้วต้องรอ relevant subscription ถึง `Synchronized` หรืออย่างน้อยได้ server truth snapshot ก่อน flush outbox
2. command เดิมต้อง reuse `client_request_id` เดิมเสมอ เพื่อให้ server dedupe ได้
3. server เก็บ `sync_command_receipts` และตอบ receipt เดิมถ้า command เคย execute แล้ว
4. safe/idempotent actions เช่น send message draft, rename, archive, subscribe notification สามารถ auto-replay ได้ตาม policy
5. destructive/irreversible/ambiguous actions ต้องขอ user confirm ใหม่หากไม่มี receipt เช่น force push, delete branch, approve high-risk command
6. optimistic UI ต้อง visible เป็น `pending` ไม่ใช่ confirmed state
7. conflict ให้ server truth ชนะ และ client แสดง actionable resolution UI

### 9.3 Idempotency receipt

```rust
pub struct CommandReceipt {
    pub client_request_id: Uuid,
    pub device_id: DeviceId,
    pub command_type: String,
    pub status: CommandReceiptStatus,
    pub result_json: Option<serde_json::Value>,
    pub error_json: Option<serde_json::Value>,
    pub first_event_seq: Option<u64>,
    pub completed_at: Option<Timestamp>,
}
```

Receipt retention อย่างน้อย 30 วันหรือตาม retention policy เพราะ mobile client อาจ offline นาน

---

## 10. Linked Environments และ Multi-Machine Delegation

### 10.1 Model

Linked Environment คือ authorization relationship ระหว่าง environment สองตัว:

- one-way เสมอ: A link ไป B ไม่ได้แปลว่า B link กลับ A
- non-chaining/non-transitive: A ไม่สามารถใช้ B เพื่อเข้าถึง C ที่ B link อยู่
- expiry ตาม inactivity เช่น 30 วัน
- revoke ได้ทั้งสองฝั่งตาม ownership
- ทุก delegated operation ต้องมี immutable `link_origin` เพื่อ fence provenance
- permission ceiling ของ link narrow ได้เท่านั้น ไม่ widen

### 10.2 Access levels

| Access level | ความหมาย |
|---|---|
| `read-only` | อ่าน status/thread summaries/artifacts ที่ share ไว้เท่านั้น |
| `approval-required` | delegate ได้แต่ทุก sensitive action ต้องมี approval บน target environment |
| `task-delegate` | สร้าง task/thread และอ่านผลใน scope ที่ link อนุญาต |
| `full-access` | ใช้ environment เหมือน owner ภายใต้ scope ที่ระบุ; เหมาะเฉพาะเครื่องตัวเอง |

### 10.3 Delegation flow

1. orchestrator บน environment A เลือก target B จาก `linked_environments`
2. A เปิด Connect secure channel ไป B ผ่าน best route
3. A เรียก `delegate_task` พร้อม `client_request_id`, task payload, workspace hint, required capabilities และ `link_origin`
4. B validate link, access level, permission ceiling, revocation และ rate limits
5. B สร้าง local thread/run ที่ถือ `origin_link_id` และ `origin_environment_id`
6. B stream result/events กลับผ่าน read-only thread stream หรือ collection sync ตาม scope
7. sensitive action บน B ใช้ approval authority ของ B เสมอ ไม่ใช่ A แทน B โดยอัตโนมัติ

### 10.4 Security fences

Delegated work ที่ไม่ใช่ full-access ต้องถูก fence:

- mutate ได้เฉพาะ thread/task ที่มี same `link_origin`
- ห้ามแตะ projects/settings/schedules/device pairing/linked environment อื่น
- ห้ามสร้าง further links
- idempotency keys ต้อง namespace ด้วย receiving-side session/link id เพราะ caller หลายตัวอาจ share stream
- audit log ต้องเห็น delegated origin ชัดเจน
- target environment เป็น authorization authority เสมอ

---

## 11. Mobile Strategy และ Privacy-Preserving Push

### 11.1 Mobile app strategy

แนะนำ roadmap:

#### Phase A — PWA first

- responsive React control UI จาก SPEC เดิม
- installable PWA manifest
- service worker static asset cache
- IndexedDB projection cache/outbox
- WebPush สำหรับ browser-supported platforms
- ไม่พยายาม emulate native background socket ที่ platform ไม่รับประกัน

ข้อดี: time-to-market เร็ว, ใช้ codebase เดียวกับ web, ไม่ต้องผ่าน app store ก่อน  
ข้อจำกัด: iOS PWA push/background constraints, Live Activities ไม่มี, rich actions จำกัด

#### Phase B — Capacitor shell + native plugins

เหตุผลเลือก Capacitor เป็น default path:

- reuse React/Vite UI และ shared TypeScript client runtime ได้สูงสุด
- เขียน native plugin เฉพาะส่วนที่ต้องการ: APNs/FCM registration, Notification Service Extension equivalences, Live Activities, secure enclave/keychain storage
- ไม่บังคับ rewrite เป็น React Native ทั้งแอปในช่วงเริ่ม

Native plugin ที่ต้องมี:

- `ConnectPushPlugin` — APNs/FCM token registration, channel/sound config
- `ConnectNotificationCrypto` — decrypt sealed notification payloads ใน native extension/service
- `ConnectLiveActivity` — iOS ActivityKit integration
- `ConnectSecureStore` — Keychain/Keystore-backed device keys
- `ConnectBackgroundActions` — notification action handoff ไปยัง app/runtime

Fallback decision: ถ้า Capacitor พบ blocker เรื่อง iOS Notification Service Extension/background processing ที่แก้ไม่คุ้ม ให้ประเมิน React Native/Expo หรือ fully native modules โดยยึด protocol/client runtime เดิม ไม่เปลี่ยน backend contract

### 11.2 Notification events

ควร notify เมื่อ:

- agent รอ user input (`Needs You`)
- approval required
- browser/computer-use takeover required
- turn/run failed
- PR ready / CI complete / review-ready state
- agent finished substantive work
- delegated task บน linked environment ต้องการ attention

ไม่ควร notify เมื่อ:

- quiet routine run ไม่มี update
- event ถูกอ่าน/ตอบบน device อื่นแล้ว
- user active บน visible client ที่เห็น event นั้นแล้ว
- Live Activity ปัจจุบันแสดง event นั้นอยู่แล้วและยัง fresh

### 11.3 Push envelope encryption

ใช้ per-device notification key ที่สร้างระหว่าง pairing/registration:

```text
notification_key = HKDF-BLAKE2s(
  ikm = device_pairing_secret_or_session_key_export,
  salt = environment_id || device_id,
  info = "opensui-notification-v1"
)
```

แนวทาง payload:

```rust
pub struct SealedNotificationPayload {
    pub v: u8,
    pub environment_id: EnvironmentId,
    pub device_id: DeviceId,
    pub thread_id: Option<String>,
    pub attention_id: Option<String>,
    pub kind: NotificationKind,
    pub title: String,
    pub body: String,
    pub deep_link: String,
    pub created_at: Timestamp,
}
```

Encrypt ด้วย `XChaCha20-Poly1305` หรือ AEAD ที่เลือกใน implementation pass พร้อม random nonce และ associated data ผูกกับ `environment_id || device_id || push_message_id`

Outer APNs payload ที่ relay/Apple เห็น:

```json
{
  "aps": {
    "alert": { "title": "OpenSUI", "body": "Notification" },
    "mutable-content": 1,
    "sound": "default"
  },
  "opensui": {
    "v": 1,
    "env": "opaque-env-reference",
    "sealed": "base64url-ciphertext"
  }
}
```

iOS Notification Service Extension decrypt แล้วแทนที่ title/body ก่อนแสดง ถ้า decrypt fail ให้ fallback generic text เท่านั้น

Android FCM ใช้ high-priority data message ที่มี sealed bytes; app/service decrypt แล้วสร้าง local notification ฝั่ง device

### 11.4 Live Activities และ rich actions

iOS Live Activity:

- host publish compact state updates อย่างมาก once/second
- priority 10 เฉพาะ important transitions: new request, failure, reply, completion, PR-ready
- priority 5 สำหรับ routine progress/state changes
- unchanged state refresh ทุก ~10 นาทีเพื่อเลื่อน stale date
- idle state end activity
- widget content state ควรมีเพียง sealed/encrypted fields หรือ non-sensitive coarse state; decrypt/render ใน widget extension ด้วย key ที่อยู่ใน App Group secure storage
- host sleep/offline ทำให้ state stale และ UI ต้องแสดง staleness ไม่ใช่แกล้ง live

Rich notification actions:

- actions เช่น Approve/Reject/Reply ไม่ควร embed privileged credential ใน notification payload
- เมื่อ user กด action app/extension wake แล้วสร้าง Connect session หรือใช้ existing secure session เพื่อส่ง RPC พร้อม device key
- ถ้า connect ไม่ได้ action อยู่ใน local outbox และแสดง pending state เมื่อ app เปิด
- high-risk approval ควรเปิด app เพื่อ confirm เต็มรูปแบบแทน one-tap blind approve ถ้า scope เสี่ยงสูง

### 11.5 Push suppression และ multi-device presence

ต้องมี presence events ชัดเจน:

```rust
pub enum PresenceSignal {
    UserTyped { at: Timestamp },
    UserSent { at: Timestamp },
    UserAnswered { attention_id: String, at: Timestamp },
    ClientVisible { surface: ClientSurface, at: Timestamp },
    ClientHidden { surface: ClientSurface, at: Timestamp },
    DeviceAway { away: bool, at: Timestamp },
}
```

Rules:

- passive sync/polling ไม่ใช่ user activity
- suppress mobile push เฉพาะเมื่อ user มี explicit input/answer บน another active client ภายในเวลาสั้น เช่น 30 วินาที และ event นั้น visible/notifyable ที่นั่น
- hold notification event สั้นๆ เช่น 3-5 วินาทีหลัง transition เพื่อแก้ race ระหว่าง phone suspend และ connection close
- read/answer state ต้อง cross-device consistent: event ที่ถูก answer แล้วต้อง cancel/replace notification เมื่อ platform รองรับ

---

## 12. Rust Crate และ Module Layout ที่เสนอ

### 12.1 `crates/opensui-connect`

Shared connectivity library ที่ใช้โดย `opensui-server`, desktop host และ client-side Rust components

```text
crates/opensui-connect/
  src/
    lib.rs
    identity.rs           # X25519/Ed25519 keys, fingerprints, SAS, key rotation
    noise.rs              # Noise_XXpsk3 handshake/session/rekey framing
    pairing.rs            # QR payload, short codes, pairing session lifecycle
    route.rs              # route catalog, scoring, probing, failover policy
    mdns.rs               # LAN discovery advertisements/lookups
    session.rs            # secure logical streams, mux/demux, expiry
    relay_client.rs       # outbound relay connection + mailbox registration
    relay_frames.rs       # relay control/data frame codec
    rpc.rs                # authenticated RPC envelope, scopes, correlation ids
    permissions.rs        # capability/scope definitions and checks
    presence.rs           # explicit presence/activity model
    push.rs               # sealed push envelope creation/parsing primitives
    linked.rs             # Linked Environment types and permission ceilings
```

Dependencies ที่แนะนำ:

- `tokio` — async runtime
- `tokio-tungstenite` — WebSocket client/server transport
- `snow` — Noise Protocol Framework
- `x25519-dalek`, `ed25519-dalek` — key types/signatures ในกรณีที่ต้องจัดการเองนอก `snow`
- `chacha20poly1305` — application-level sealed notification envelopes
- `blake2`, `hkdf`, `sha2` — fingerprint, key derivation, hashing
- `rand_core`/`getrandom` — CSPRNG
- `serde`, `serde_json` — protocol serialization เริ่มต้น; optional CBOR ในอนาคตด้วย `ciborium`
- `uuid` — request/device/session identifiers
- `mdns-sd` — LAN discovery
- `base64ct` หรือ `data-encoding` — stable base32/base64url encodings
- `tokio-util` — cancellation/framing utilities
- `tracing` — structured observability

### 12.2 `crates/opensui-sync`

อาจเป็น crate แยกถ้าต้องการ test/reuse ชัดเจน หรือรวมเข้า `opensui-connect` ใน MVP

```text
crates/opensui-sync/
  src/
    lib.rs
    collections.rs        # collection specs, version hashes, diffs
    logs.rs               # ordered log cursors, replay windows
    snapshots.rs          # compressed snapshot format/builders/loaders
    hub.rs                # per-connection subscription hub, barriers, coalescing
    outbox.rs             # client/server command receipt and offline queue types
    filters.rs            # viewer/project/scope-aware row filtering
    limits.rs             # chunk sizes, row limits, cursor limits
```

### 12.3 `crates/opensui-relay`

Standalone self-hostable relay binary

```text
crates/opensui-relay/
  src/
    main.rs               # CLI entrypoint
    config.rs             # listen addr, TLS, database, push credentials, limits
    server.rs             # axum/tokio server lifecycle
    ws.rs                 # WebSocket accept/upgrade/connection handling
    router.rs             # mailbox and stream routing tables
    pairing_directory.rs  # short-lived pairing offer lookup/mailboxes
    frames.rs             # relay frame codec shared with opensui-connect
    rate_limit.rs         # per-IP/mailbox/device/token bucket
    store.rs              # SQLite persistence for retry queues/rate limits
    push_apns.rs          # APNs HTTP/2 forwarding of opaque sealed payloads
    push_fcm.rs           # FCM OAuth + high-priority data forwarding
    push_webpush.rs       # WebPush gateway integration if central forwarding enabled
    metrics.rs            # privacy-minimized counters/logs
```

Dependencies ที่แนะนำ:

- `axum`, `tokio`, `tokio-tungstenite`
- `sqlx` หรือ `rusqlite` สำหรับ SQLite queue (เลือกให้สอดคล้องกับ SPEC เดิม; ถ้า core ใช้ `rusqlite` ให้ใช้ `rusqlite` ก่อน)
- `reqwest` with rustls/http2 สำหรับ APNs/FCM outbound calls
- `p256`/`jsonwebtoken` สำหรับ APNs ES256 provider token signing
- `yup-oauth2` สำหรับ FCM OAuth ถ้าใช้ service account
- `tracing`, `tracing-subscriber`
- `clap` สำหรับ CLI configuration

### 12.4 Browser/mobile client runtime implementation

Browser/PWA client ใช้ Rust crate โดยตรงไม่ได้ จึงต้องมี client runtime ที่ implement Noise protocol เดียวกันอย่างเคร่งครัด:

- preferred path: compile subset ของ `opensui-connect` เป็น `opensui-connect-wasm` (`wasm32-unknown-unknown`) สำหรับ identity, Noise handshake, frame codec และ sealed notification parser เพื่อลด implementation drift
- alternative/prototyping path: TypeScript implementation ด้วย audited primitives เช่น `@noble/curves` และ `@noble/ciphers` แต่ต้องมี cross-language interoperability test vectors สำหรับ handshake, frame encoding และ notification sealing ก่อนใช้ production
- ไม่ว่า path ใด client runtime ต้อง implement secure binary WebSocket frames, `after_seq` resume, collection/log sync, command receipts และ offline outbox เหมือน native client
- browser key storage มีข้อจำกัด: ไม่มี guarantee ว่า X25519 private key จะอยู่ใน hardware-backed non-exportable storage เหมือน mobile Keychain/Keystore ดังนั้น browser device ควรใช้ narrower scopes, idle expiry ที่สั้นกว่า และต้อง revoke ง่ายจาก device list
- Capacitor/native shell ควรย้าย device private keys ไป Keychain/Keystore หรือ native secure module เมื่อมี native shell แล้ว โดย WASM/JS ไม่ถือ raw private key ยาวเกินจำเป็น

### 12.5 Server integration modules

ใน `crates/opensui-server` เพิ่ม:

```text
src/
  connect/
    mod.rs
    endpoint.rs           # local/LAN WebSocket accept path
    supervisor.rs         # one supervisor per environment
    pairing_api.rs        # create/list/consume pairing sessions
    device_api.rs         # list/approve/revoke devices
    relay_worker.rs       # outbound relay connection lifecycle
    push_worker.rs        # encrypted push outbox effect worker
    sync_hub.rs           # subscriptions driven by orchestration events/outbox
    linked_client.rs      # outbound calls to linked environments
    linked_host.rs        # inbound authorization for delegated calls
```

ต้อง integrate กับ existing Pure Command/Event/Outbox core: sync publication, push fan-out และ relay delivery เป็น effect workers เท่านั้น ไม่ใส่ network I/O ใน command reducer

---

## 13. Protocol Structs ที่ควรใส่ใน `opensui-protocol`/`opensui-connect`

ตัวอย่าง contracts ระดับ design ไม่ใช่ final wire freeze:

```rust
pub type EnvironmentId = String;
pub type DeviceId = String;
pub type KeyFingerprint = String;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct DeviceIdentityV1 {
    pub device_id: DeviceId,
    pub label: String,
    pub platform: DevicePlatform,
    pub app_version: String,
    pub noise_public_key: String,
    pub signing_public_key: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PairingClientHelloV1 {
    pub v: u8,
    pub pairing_session_id: String,
    pub device: DeviceIdentityV1,
    pub requested_scopes: Vec<String>,
    pub client_nonce: String,
    pub capabilities: Vec<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PairingServerHelloV1 {
    pub v: u8,
    pub environment_id: EnvironmentId,
    pub environment_label: String,
    pub environment_noise_fingerprint: KeyFingerprint,
    pub server_nonce: String,
    pub requires_sas_confirmation: bool,
    pub sas: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct DeviceGrantV1 {
    pub v: u8,
    pub environment_id: EnvironmentId,
    pub device_id: DeviceId,
    pub noise_key_fingerprint: KeyFingerprint,
    pub signing_key_fingerprint: KeyFingerprint,
    pub scopes: Vec<String>,
    pub issued_at: String,
    pub expires_at: Option<String>,
    pub grant_nonce: String,
    pub signature: String, // Ed25519 signature over canonical encoding
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ConnectRpcRequest {
    pub id: String,
    pub method: String,
    pub params: serde_json::Value,
    pub client_request_id: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ConnectRpcError {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    pub details: Option<serde_json::Value>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct LinkedEnvironmentV1 {
    pub link_id: String,
    pub remote_environment_id: EnvironmentId,
    pub label: String,
    pub access_level: LinkedAccessLevel,
    pub scopes: Vec<String>,
    pub permission_ceiling: Vec<String>,
    pub link_origin: String,
    pub expires_at: Option<String>,
    pub revoked_at: Option<String>,
}
```

Wire compatibility rules:

- unknown optional fields ต้องถูก ignore
- malformed known payload fail closed
- semantic breaking change ต้องเพิ่ม protocol/capability version ไม่เปลี่ยน meaning เดิม
- capabilities advertise additive features เช่น `sync-v1`, `push-sealed-v1`, `live-activity-v1`, `linked-environments-v1`

---

## 14. SQLite Schema ที่เสนอเพิ่มใน SPEC v3.0

> Schema นี้เป็น design input; migration จริงต้องผ่าน migration framework และ rollback/preservation proof ตาม SPEC เดิม

```sql
CREATE TABLE IF NOT EXISTS connect_devices (
  id TEXT PRIMARY KEY,
  environment_id TEXT NOT NULL,
  label TEXT NOT NULL,
  platform TEXT NOT NULL,
  app_version TEXT,
  noise_public_key TEXT NOT NULL,
  signing_public_key TEXT NOT NULL,
  key_fingerprint TEXT NOT NULL UNIQUE,
  scopes_json TEXT NOT NULL,
  trust_state TEXT NOT NULL DEFAULT 'pending'
    CHECK (trust_state IN ('pending','trusted','revoked')),
  paired_via TEXT NOT NULL,
  last_seen_at TEXT,
  expires_at TEXT,
  revoked_at TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE INDEX IF NOT EXISTS idx_connect_devices_environment
  ON connect_devices(environment_id, trust_state);

CREATE TABLE IF NOT EXISTS connect_pairing_sessions (
  id TEXT PRIMARY KEY,
  environment_id TEXT NOT NULL,
  code_hash TEXT UNIQUE,
  lookup_key_hash TEXT UNIQUE,
  psk_secret_ref TEXT NOT NULL,
  routes_json TEXT NOT NULL DEFAULT '[]',
  scopes_json TEXT NOT NULL DEFAULT '[]',
  requires_approval INTEGER NOT NULL DEFAULT 1,
  remaining_uses INTEGER NOT NULL DEFAULT 1,
  attempt_count INTEGER NOT NULL DEFAULT 0,
  expires_at TEXT NOT NULL,
  consumed_at TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);

CREATE TABLE IF NOT EXISTS connect_sessions (
  id TEXT PRIMARY KEY,
  device_id TEXT NOT NULL REFERENCES connect_devices(id) ON DELETE CASCADE,
  environment_id TEXT NOT NULL,
  noise_session_id TEXT NOT NULL,
  transcript_hash TEXT NOT NULL,
  route_kind TEXT NOT NULL,
  remote_addr_hash TEXT,
  protocol_version INTEGER NOT NULL,
  connected_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  last_activity_at TEXT,
  expires_at TEXT,
  closed_at TEXT,
  close_reason TEXT
);

CREATE INDEX IF NOT EXISTS idx_connect_sessions_device
  ON connect_sessions(device_id, closed_at);

CREATE TABLE IF NOT EXISTS connect_environment_routes (
  id TEXT PRIMARY KEY,
  environment_id TEXT NOT NULL,
  route_kind TEXT NOT NULL
    CHECK (route_kind IN ('localhost','lan','tailnet','wireguard','webrtc-direct','public-https','relay-ws')),
  base_url TEXT NOT NULL,
  priority INTEGER NOT NULL,
  learned INTEGER NOT NULL DEFAULT 0,
  trusted INTEGER NOT NULL DEFAULT 0,
  last_ok_at TEXT,
  last_error TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  UNIQUE(environment_id, base_url)
);

CREATE TABLE IF NOT EXISTS linked_environments (
  id TEXT PRIMARY KEY,
  direction TEXT NOT NULL CHECK (direction IN ('outgoing','incoming')),
  local_environment_id TEXT NOT NULL,
  remote_environment_id TEXT NOT NULL,
  remote_label TEXT NOT NULL,
  remote_noise_public_key TEXT NOT NULL,
  remote_signing_public_key TEXT NOT NULL,
  remote_key_fingerprint TEXT NOT NULL,
  access_level TEXT NOT NULL
    CHECK (access_level IN ('read-only','approval-required','task-delegate','full-access')),
  scopes_json TEXT NOT NULL,
  permission_ceiling_json TEXT NOT NULL,
  link_origin TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'active'
    CHECK (status IN ('pending','active','expired','revoked')),
  routes_json TEXT NOT NULL DEFAULT '[]',
  relay_urls_json TEXT NOT NULL DEFAULT '[]',
  last_reached_at TEXT,
  last_error TEXT,
  expires_at TEXT,
  revoked_at TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  UNIQUE(direction, local_environment_id, remote_environment_id)
);

CREATE TABLE IF NOT EXISTS connect_revocations (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  environment_id TEXT NOT NULL,
  device_id TEXT,
  key_fingerprint TEXT,
  reason TEXT NOT NULL,
  revoked_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  signature TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS sync_command_receipts (
  id TEXT PRIMARY KEY,
  device_id TEXT NOT NULL,
  client_request_id TEXT NOT NULL,
  command_type TEXT NOT NULL,
  status TEXT NOT NULL
    CHECK (status IN ('accepted','running','completed','failed','rejected')),
  result_json TEXT,
  error_json TEXT,
  first_event_seq INTEGER,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  completed_at TEXT,
  UNIQUE(device_id, client_request_id)
);

CREATE TABLE IF NOT EXISTS sync_client_states (
  device_id TEXT NOT NULL,
  stream_key TEXT NOT NULL,
  cursor TEXT,
  cursor_seq INTEGER,
  synchronized_at TEXT,
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  PRIMARY KEY (device_id, stream_key)
);

CREATE TABLE IF NOT EXISTS relay_registrations (
  id TEXT PRIMARY KEY,
  environment_id TEXT NOT NULL,
  relay_url TEXT NOT NULL,
  mailbox_id TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  status TEXT NOT NULL DEFAULT 'disabled'
    CHECK (status IN ('disabled','connecting','connected','error')),
  last_connected_at TEXT,
  last_error TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  UNIQUE(environment_id, relay_url)
);

CREATE TABLE IF NOT EXISTS push_devices (
  id TEXT PRIMARY KEY,
  connect_device_id TEXT NOT NULL REFERENCES connect_devices(id) ON DELETE CASCADE,
  platform TEXT NOT NULL CHECK (platform IN ('ios','android','web')),
  provider TEXT NOT NULL CHECK (provider IN ('apns','fcm','webpush')),
  push_token_secret_ref TEXT,
  webpush_endpoint TEXT,
  webpush_p256dh TEXT,
  webpush_auth_secret_ref TEXT,
  notification_key_ref TEXT NOT NULL,
  language TEXT,
  level TEXT NOT NULL DEFAULT 'needs-me',
  preview_mode TEXT NOT NULL DEFAULT 'redacted',
  sound TEXT,
  muted_until TEXT,
  live_activity_push_token_secret_ref TEXT,
  live_activity_started_at TEXT,
  away INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  unregistered_at TEXT
);

CREATE TABLE IF NOT EXISTS push_outbox (
  id TEXT PRIMARY KEY,
  push_device_id TEXT NOT NULL REFERENCES push_devices(id) ON DELETE CASCADE,
  kind TEXT NOT NULL,
  sealed_payload BLOB NOT NULL,
  payload_nonce BLOB NOT NULL,
  priority INTEGER NOT NULL DEFAULT 5,
  ttl_seconds INTEGER NOT NULL DEFAULT 86400,
  status TEXT NOT NULL DEFAULT 'pending'
    CHECK (status IN ('pending','sending','sent','failed','cancelled')),
  attempts INTEGER NOT NULL DEFAULT 0,
  run_after TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  last_error TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  sent_at TEXT
);

CREATE INDEX IF NOT EXISTS idx_push_outbox_due
  ON push_outbox(status, run_after);
```

Client-side schema แยกจาก host database:

```sql
CREATE TABLE IF NOT EXISTS client_outbox_actions (
  id TEXT PRIMARY KEY,
  environment_id TEXT NOT NULL,
  client_request_id TEXT NOT NULL UNIQUE,
  command_type TEXT NOT NULL,
  payload_json TEXT NOT NULL,
  precondition_json TEXT,
  optimistic_projection_json TEXT,
  status TEXT NOT NULL
    CHECK (status IN ('queued','sending','acknowledged','failed','needs_user_confirmation')),
  attempts INTEGER NOT NULL DEFAULT 0,
  next_retry_at TEXT,
  created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
  sent_at TEXT,
  ack_seq INTEGER,
  error_json TEXT
);
```

Design notes:

- `*_secret_ref` เป็น reference ไปยัง OS secure storage/secret store เท่านั้น ห้ามเก็บ raw secret ใน SQLite
- `remote_addr_hash` ใช้สำหรับ audit/debug โดยไม่เก็บ IP plaintext ถ้าไม่จำเป็น
- push tokens เป็น sensitive credentials แม้ไม่ใช่ user content; ควรเข้มงวดเรื่อง file permission และ redaction

---

## 15. Threat Model และ Trust Matrix

| Component | ต้อง trust อะไร | ไม่ควรเห็น/ทำอะไร |
|---|---|---|
| Host environment | canonical SQLite, provider credentials, workspace, device grants | ไม่ leak pairing secret/device keys ใน logs |
| Client device | device private keys, local cache/outbox | ไม่ใช่ source of truth; ไม่ widen grant เอง |
| LAN/mDNS | discovery hint เท่านั้น | ไม่ trust identity จนกว่า Noise verify |
| Tailscale/WireGuard | network path ที่เข้ารหัสระดับ mesh | ไม่ใช่ authorization layer |
| `opensui-relay` | availability, routing, rate limiting, opaque push forwarding | ห้ามเห็น plaintext, ห้าม mint credential, ห้าม authorize session |
| Apple/Google/WebPush provider | deliver opaque notification | ไม่เห็น sensitive title/body/thread content |
| Linked environment | enforce its own local authorization | ไม่ trust caller ceiling เกิน grant และไม่ chain trust |

Residual metadata ที่ relay อาจเห็น:

- IP address และ connection timing
- mailbox/environment pseudonymous identifier
- approximate message size/frequency
- platform push delivery metadata ถ้า relay forward push

Mitigations:

- rotating mailbox ids
- no content logging
- aggregate/minimal telemetry
- pad/chunk normalization ในอนาคตถ้าจำเป็น
- self-host relay สำหรับผู้ใช้ที่ต้องการ control metadata เอง

---

## 16. Implementation Roadmap ที่แนะนำ

### Phase 1 — Direct + accountless pairing foundation

1. implement `opensui-connect` identity/noise/pairing primitives
2. implement local/LAN WebSocket secure channel
3. implement device approval/revocation UI และ `connect_devices`
4. implement scope-aware Connect RPC envelope
5. implement sync-v1 collection/log protocol บน direct channel

Exit criteria: desktop/web/mobile PWA เชื่อม host ใน LAN ได้อย่างปลอดภัยโดยไม่มี bearer token ใน URL

### Phase 2 — Zero-config relay

1. implement `opensui-relay` WebSocket mux/router
2. implement host outbound relay client + mailbox proof
3. implement pairing rendezvous ผ่าน relay
4. implement route supervisor + failover across LAN/relay
5. self-host config และ deployment docs

Exit criteria: phone นอก LAN scan QR แล้วเชื่อม host หลัง NAT ได้ โดย relay ไม่เห็น plaintext

### Phase 3 — Resumable sync/offline queue hardening

1. implement bounded replay windows + compressed snapshots
2. implement `snapshot_required` fallback
3. implement client outbox + command receipts
4. implement freshness/staleness states ใน UI
5. implement coalescing/backpressure limits

Exit criteria: mobile สลับ network/flaky connection แล้ว resume ได้โดยไม่ duplicate mutation และไม่ refetch ทั้ง workspace ทุกครั้ง

### Phase 4 — Push + mobile native shell

1. implement push registration และ sealed notification payload
2. implement APNs/FCM forwarding path
3. implement explicit presence/activity suppression
4. implement Capacitor shell/native plugins
5. implement Live Activity priority budgeting

Exit criteria: `Needs You` และ PR-ready alerts ถึง mobile แบบ privacy-preserving โดยไม่ overnotify

### Phase 5 — Linked Environments

1. implement host-to-host pairing/link grants
2. implement access levels + permission ceilings + `link_origin` fencing
3. implement `delegate_task` targeting linked environment
4. implement read-only remote thread stream
5. implement revocation/expiry/audit UX

Exit criteria: user สามารถ delegate task จาก UI เดียวไปยัง home GPU server/MacBook/VPS ได้อย่างปลอดภัย

---

## 17. SPEC v3.0 Amendment Checklist

ควรเพิ่มหัวข้อต่อไปนี้ใน `docs/SPEC.md` เมื่อถึงเวลา update master specification:

1. **OpenSUI Connect architecture** — 3 transport tiers, accountless pairing, zero-knowledge relay
2. **Identity & authorization** — X25519 Noise keys, Ed25519 signed grants, scoped capabilities, revocation
3. **Sync protocol** — collection/log hybrid, `after_seq`, snapshot fallback, ephemeral deltas, freshness model
4. **Offline action queue** — idempotency keys, command receipts, optimistic UI rules
5. **Relay operations** — `opensui-relay` self-hosting, mailbox routing, rate limits, metadata minimization
6. **Mobile strategy** — PWA first, Capacitor/native plugins, push encryption, Live Activity budget
7. **Linked Environments** — one-way non-transitive links, permission ceilings, delegation fencing
8. **SQLite schema additions** — tables ใน section 14
9. **Observability/redaction** — no pairing secret, no push token, no notification plaintext, no prompt/code/secret in relay logs

---

## 18. ข้อเสนอสุดท้าย

OpenSUI ไม่ควร copy T3 Connect ตรงๆ เพราะ T3 Connect เป็น trusted broker ที่ผูกกับ cloud identity และ managed tunnel authority อย่างมีนัยสำคัญ สิ่งที่ควร copy คือ discipline เรื่อง environment identity, scoped authorization, connection supervisor, resumable sync และ partial snapshots

OpenSUI ควรใช้ OpenBot เป็น proof-of-feasibility สำหรับสองสิ่ง: control plane ที่ไม่อยู่ใน data path และ sealed mobile notifications แต่ไม่ควร copy coupling ระหว่าง account service/ticket signing กับ Signal ที่ทำให้ self-hosting ต้องยกทั้ง control plane

ทางเลือกที่เหมาะกับ OpenSUI ที่สุดคือ:

> **Environment-centric, accountless, Noise-E2EE connectivity layer ที่มี relay เป็น dumb encrypted transport เท่านั้น**

แนวทางนี้เข้ากับ MIT-licensed/self-hostable philosophy ของ OpenSUI มากกว่า เพราะ user ไม่ถูกบังคับพึ่ง hosted identity provider, relay operator ไม่มีอำนาจออก credential และ privacy boundary ชัดเจนระดับ cryptographic protocol ไม่ใช่แค่ policy/logging promise

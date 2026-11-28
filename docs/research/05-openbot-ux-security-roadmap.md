# Research Track 05 — OpenBot Deep UX, Tiered Sandboxing/Security, Extensibility Ecosystem และ Startup Product Roadmap 1–3 ปีสำหรับ OpenSUI (水) v3.0

**สถานะ:** Design Research สำหรับอัปเกรด `docs/SPEC.md` จาก v2.0 ➔ v3.0  
**วันที่วิจัย:** 2026-11-28  
**ขอบเขตแหล่งข้อมูล:** ใช้เฉพาะเอกสารและซอร์สโค้ดสาธารณะบนเว็บ/GitHub เท่านั้น ไม่ได้ตรวจสอบ process หรือ service ส่วนตัวบนเครื่อง host  
**Upstream snapshots ที่ตรวจสอบ:**
- OpenBot: `nightly-labs/openbot` commit [`57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d`](https://github.com/nightly-labs/openbot/tree/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d)
- T3 Code: `pingdotgg/t3code` commit [`685b40de126f3c1ef4d12a03cf3720b9007538ff`](https://github.com/pingdotgg/t3code/tree/685b40de126f3c1ef4d12a03cf3720b9007538ff)

> **วิธีอ่านเอกสารนี้:** หัวข้อที่เขียนว่า **“Evidence”** คือสิ่งที่ตรวจสอบได้จาก repo/เอกสารสาธารณะ ส่วนหัวข้อ **“OpenSUI v3.0 Design”** คือการออกแบบใหม่ของเรา ไม่ใช่คำอ้างว่าคู่แข่งทำอยู่แล้ว

---

# 01 — Executive Design Thesis: สิ่งที่ SPEC v2.0 ยังขาดเพื่อกลายเป็น Category-Defining Startup

`SPEC.md` v2.0 แข็งมากใน 4 แกน: **Full-Session Cross-Provider Orchestration**, **6-Layer Session Continuity**, **24/7 Active Mission Engine**, และ **3D Sui Droplet UX** แต่ถ้าเป้าหมายคือแพลตฟอร์ม open-source ระดับ category-defining ที่องค์กรกล้าใช้จริงและชุมชนกล้าลงทุนต่อยอด ยังขาด 3 เสาหลักเชิงธุรกิจ/ผลิตภัณฑ์:

1. **Trust Infrastructure:** ทั้ง T3 Code และ OpenBot ต่างบอกชัดในเอกสารสาธารณะว่า environment/agent **ไม่ใช่ sandbox** หรือทำงานด้วยสิทธิ์เต็มของ user เป็นค่าเริ่มต้น — นี่คือช่องว่างเชิงหมวดหมู่ที่ OpenSUI สามารถชนะด้วย **Tiered Sandboxing + Secret Vault + Audit/RBAC** ตั้งแต่ architecture แรก
2. **Ecosystem Gravity:** OpenBot ไปไกลมากเรื่อง local skill library, plugin catalog, agent templates, marketplace และ memory/skill learning; T3 Code ไปไกลเรื่อง workflow scripts, outside-agent MCP, browser/device panels และ thread operations — OpenSUI ต้องไม่ใช่แค่ “agent app” แต่ต้องเป็น **open extensibility platform**
3. **Company/Trajectory Design:** ยังไม่มี roadmap ที่ผูก engineering milestones กับ North-Star Metrics, ecosystem flywheel, competitive moat และ open-core sustainability แบบ startup จริง — v3.0 ต้องตอบว่า 3 ปีข้างหน้าเราจะกลายเป็นอะไร วัดผลอย่างไร และหาเงินอย่างไรโดยไม่ทรยศ MIT core

**ข้อเสนอศูนย์กลางของ v3.0:** เปลี่ยน positioning จาก “autonomous multi-agent coding platform” เป็น **“The open, secure control plane for persistent autonomous software organizations”** — local-first, MIT core, cross-provider, sandboxed by design, extensible by open standards และ scale จากเครื่องเดียวไปสู่ fleet/cloud/enterprise

---

# 02 — Deep UX Research: สิ่งที่ OpenBot ทำได้ดีแต่ SPEC v2.0 ยังจับไม่ครบ

## 2.1 Onboarding และ Prompt-Driven Agent Lifecycle

### Evidence จาก OpenBot
- Agent ใหม่ไม่เริ่มจากข้อความ user เปล่า ๆ แต่ระบบส่ง setup message ที่มองไม่เห็นในแชต แล้ว agent ตอบกลับด้วยคำถามเดียวผ่าน `ask_user`/`AskUserQuestion` เสนอ **3 first tasks** พร้อม free text; card ที่ตอบแล้วยังคงอยู่เป็น welcome memory ในแชต ([agents.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/agents.md))
- `openbot.create_agent` / `openbot.update_profile` ไม่ได้แค่ตั้งชื่อและ instructions แต่ปรับ provider, model, reasoning effort, account, backup models, access, Computer Use, notifications และ avatar ได้จาก conversation เดียวกัน
- ไม่มี “prompt generation wizard” แยก: creation/configuration เกิดผ่าน agent tools ในบทสนทนาปกติ แต่มี validation ก่อน write และมี owner-only confirmation สำหรับ destructive actions เช่น delete agents
- Access restriction ถูกสืบทอด: agent ที่ถูกสร้างจาก Workspace-only parent ไม่สามารถแอบสร้าง teammate ที่มีสิทธิ์กว้างกว่าเดิมได้

### OpenSUI v3.0 Design
1. **First-Run Mission Onboarding:** หลัง “Summon New Droplet” ให้น้องหยดน้ำไม่ได้แค่ถาม task แต่แสดง **Mission Fit Card**: repo ที่จะผูก, providers/models ที่พร้อม, sandbox tier แนะนำ, secrets ที่ยังขาด, verification command ที่ตรวจพบ และ 3 first missions ที่ปลอดภัยที่สุด
2. **Progressive Trust Onboarding:** ครั้งแรก default เป็น Tier 1/2 sandbox + `ASK_FIRST` ไม่ใช่ full access; user ค่อยปลดล็อกเป็น `AUTONOMOUS_PR` เมื่อเห็น evidence จริง
3. **Owner-Only Destructive Cards:** delete agent, rotate vault key, widen sandbox, share workspace กับ team ต้องเป็น explicit owner/admin approval เสมอ แม้ agent จะมี autonomy สูง

---

## 2.2 Persistent Identity, Visual Presence และ Organization

### Evidence จาก OpenBot
- มี persistent agents, exact avatar color (`#rrggbb`) และ chat color แยกจากกัน พร้อม protocol compatibility สำหรับ client เก่า
- Sidebar รองรับ nested folders 3 ระดับ, unread count, archive/hidden agents และ import/export instance
- มี agent templates แบบ link-only public share: snapshot มี name/title/instructions/avatar/routines/skill references แต่ **ไม่มี workspace files และไม่มี memories**; มีการตรวจ text field ที่ดูเหมือน secret ก่อน publish และ preview/deep link ไม่ install อัตโนมัติ ([Agent templates](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/agents.md))

### OpenSUI v3.0 Design
- **Droplet Identity ต้องเป็น operational identity ไม่ใช่แค่ mascot:** สี/วัสดุ/props ต้องผูกกับ role, sandbox tier, provider chain และ risk posture เช่น `cyber_mercury` + red perimeter glow = untrusted-repo Tier 3
- **Template Safety Contract:** template แชร์ได้ต้องแยก 4 ชั้นชัดเจน: `public persona`, `portable instructions`, `skill/playbook references`, `redacted runtime policy`; ห้ามบรรจุ memory, transcript, secret refs, local paths หรือ host-specific credentials
- **Gallery Preview Before Install:** install จาก link/marketplace ต้องแสดง provenance, permissions, required secrets, network egress, sandbox tier และ diff ของ `AGENTS.md`/skills ก่อนกดยืนยัน

---

## 2.3 Shared Team Workspace, Channels และ Multi-Agent Social Protocol

### Evidence จาก OpenBot
- Channel ไม่ใช่แค่ group chat: มี host, purpose, participating agents, selected lead, linked conversations, canonical transcript, tasks, assignments, summaries, execution threads และ read positions ใน SQLite ([channels-and-messaging.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/channels-and-messaging.md))
- Routing ผสม deterministic rules กับ model router: mentions ตอบโดยตรง, unclear request ไปที่ lead, feedback request อาจ broadcast ให้ members ที่มุมมองต่างกัน; invalid/stale routing ไม่ broadcast
- แต่ละ channel-agent pair มี execution thread แยกจาก direct chat ปกติ ทำให้ queue, approvals, compaction และ recovery ไม่ชนกัน
- มี explicit assignment/transfer/result tools และ limit เช่นไม่ให้ assignment fan-out ไม่จำกัด
- Agent จาก direct chat สามารถ `send_to_channel` ด้วย complete brief และ attachments ได้

### OpenSUI v3.0 Design
1. **Sui Channels = Team Rooms + Delegated Work Graph:** ทุก channel ต้องแสดง purpose, active missions, ownership DAG, open attention items และ repository/worktree bindings ในหน้าเดียว
2. **Deterministic-First Routing:** ใช้ model router เฉพาะเมื่อ deterministic mention/reply/owner rules ไม่พอ และ routing decision ต้องถูกบันทึกใน audit log พร้อม reason codes
3. **Cross-Surface Handoff Contract:** งานที่ส่งจาก direct chat ➔ channel ➔ delegated child ต้องมี immutable `handoff_chain` เพื่อ trace ว่าใครขอ ใคร routing ใคร implement ใคร review และใคร approve
4. **Multi-Human/Multi-Agent Identity:** v3.0 ต้องออกแบบ channel ตั้งแต่ต้นให้รองรับหลายมนุษย์ ไม่ใช่ single-user mental model เพราะ Year 2 คือ team workspaces

---

## 2.4 Routine Flows กับ Workflows: ข้อเท็จจริงสำคัญที่ต้องแก้ใน SPEC v3.0

### Evidence จาก OpenBot
- เอกสารปัจจุบันระบุชัดว่า **Routine Flow canvas ถูกลบออกจาก desktop/web UI แล้ว**; host ยังเก็บ flow tables และ serve compatibility routes ให้ client เก่า แต่ product ที่เติบโตจริงคือ **Workflows**
- Workflow คือ visual graph บน canvas ที่ไม่ได้ผูกกับ agent เดียว: มี nodes สำหรับ agents, model-only steps, conditions, approvals และ outputs; มี loops, retries, graph versions, schedule/webhook/GitHub/Discord/Telegram/Slack triggers และ checkpoint recovery
- Typed answers เป็น first-class: step ประกาศ fields เช่น `text`, `number`, `integer`, `yes/no`, `list`, labels; ใช้ `{{name}}` interpolation และ conditions แบบ deterministic ได้โดยไม่ต้องเรียก model
- Agent step เป็น routine handoff และนับ token ใต้ agent; model/condition step รันใน toolless ephemeral process เพื่อลด privilege และ context leakage

### OpenSUI v3.0 Design
SPEC v3.0 ไม่ควรทำแค่ “Routine Flows canvas ลากเส้น” แบบ v2.0 แต่ต้องยกระดับเป็น **OpenSUI Playbook Runtime**:
- **Visual DAG + Code Representation สองทาง:** node/edge graph ต้อง round-trip กับ `PLAYBOOK.md` และ/หรือ TypeScript workflow definition ได้
- **Typed Port Contract:** ทุก edge มี schema (`text/json/diff/report/file/ref`) และ validation ก่อน run
- **Human Gates:** approval, secret request, architecture decision, merge review เป็น node type มาตรฐาน
- **Isolation per Node:** agent/model/condition/output nodes มี sandbox tier และ secret scope ต่างกันได้
- **Replayability:** run ต้อง deterministic inspect ได้ด้วย immutable graph revision + event log + per-step checkpoints

---

## 2.5 Quiet Routines, Calendar Feed และ Ambient Operations

### Evidence จาก OpenBot
- `routine_no_update` ถูกออกแบบละเอียดมาก: quiet answer ไม่นับ unread, ไม่เปลี่ยน preview, ไม่แจ้งเตือน, ไม่เล่นเสียง แต่ run marker/history ยังอยู่ และยังรองรับ teammate updates/background work continuation อย่างประณีต
- มี `routine_report_failure` แยกจาก provider crash ทำให้ run ล้มเหลวเชิงธุรกิจถูกแยกจาก turn failure เชิงระบบ
- Routine รันใน chat หรือ side thread ได้; non-quiet digest ถูก append กลับ chat อย่างมีงบจำกัด
- มี local iCalendar feed `/routines/<token>.ics` แบบ loopback-only เฉพาะหลัง user เปิดใช้; token อยู่ใน path เพราะ calendar apps ส่ง header ไม่ได้ และ feed ไม่ออกจากเครื่อง จึง Google Calendar/iCloud server-side fetch ไม่ได้ ([Routine calendar feed](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/agents.md))

### OpenSUI v3.0 Design
- ใช้ quiet semantics ของ v2.0 ต่อ แต่เพิ่ม **Operational Silence Budget**: แสดงจำนวน quiet wake, token saved, notification avoided และ failure-only interrupt rate เป็น product metric
- Calendar feed ต้องมี 2 โหมด: **Local Private ICS** (loopback) และ **Hosted Signed ICS** (Year 2 cloud relay) โดย hosted feed เปิดเผยเฉพาะ schedule metadata ไม่ใช่ prompt หรือ repo content
- เพิ่ม **Routine Health Dashboard:** next run, consecutive quiet runs, failure reason, cost avoided, last material change และ dead-man switch เมื่อ watcher เงียบผิดปกติ

---

## 2.6 Memory, Institutional Learning และ Files

### Evidence จาก OpenBot
- มี background memory review หลังจำนวน turn ที่กำหนด โดยใช้ generation แยกแบบไม่มี tools; input ถูก redacted, memory operations เป็น JSON (`add/update/forget`) และไม่แตะ memory ที่ user เขียนเองหรือ user เลือก inclusion ไว้
- Review เดียวกันใช้เรียนรู้ skill: mode `Automatic`, `Ask first`, `Off`; skill writer สร้าง/แก้ `SKILL.md` ใน local library และแสดง “Created skill/Revised skill” ใน chat
- มี site-scoped memory สำหรับ browser context และ opt-in “Learn from my browsing” ที่เก็บ browsing steps จำกัดก่อน synthesize เป็น memory/skill ([browser.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/browser.md))
- Channels มี channel memory แยกจาก agent memory; agent memory เข้าถึง channel ได้ แต่ channel ไม่ควรเขียนทับ personal agent memory
- Channel folder grants มีความสำคัญต่อ security UX: channel ระบุ host folders ได้สูงสุด 8 paths ให้ member agents เขียนไฟล์/รันคำสั่ง โดย validator ปฏิเสธ app data, OpenBot folder, disk root และ folder ที่ครอบ shared folder/member workspace; Team API ไม่ส่ง local paths ออกไป และ import/transfer ไม่ย้าย path เหล่านั้นเพราะผูกกับเครื่องเดิม
- Files pane ของ channel อ่าน `channel` storage scope เพื่อรวมไฟล์จาก channel messages; ทุก member ที่เห็น channel อ่าน file rows ได้ แต่ hidden channel ได้ 404 ([channels-and-messaging.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/channels-and-messaging.md))

### OpenSUI v3.0 Design
1. **Memory 3 วงแหวน:** `personal agent memory`, `project/team memory`, `institutional memory` แยก ACL, retention และ provenance ชัดเจน
2. **Memory Write Gate:** memory ที่เกิดจาก untrusted repo/web content ต้อง tag `untrusted_origin` และไม่ promote เป็น standing instruction โดยไม่มี human/admin approval
3. **Skill Learning Loop เป็น differentiator ใหญ่:** OpenSUI ควรทำ self-improving skills แต่ต้องมี diff review, rollback, sandboxed script scan และ license/provenance metadata
4. **File Graph:** ทุก shared file/artifact ต้องมี owner, source thread, hash, retention class และ redaction status เพื่อให้ memory/audit/search ใช้ร่วมกันได้

---

## 2.7 Embedded Browser, Secure Takeover และ Computer Use

### Evidence จาก OpenBot
- Embedded browser มี persistent browser profiles แยกต่อ agent หรือ named profile, private in-memory sign-in partition, proxy per profile และ restoration ที่ระวังไม่ให้ tab หลุดไปผิด partition
- Secure browser authentication ละเอียดผิดปกติ: ระหว่างกรอก secret ระบบหยุด recording/diagnostics/inspection/capture/remote input, invalidate live-view streams, wipe field values หลัง submit, scan DOM/automation world, purge service workers/cache ในบางเงื่อนไข และ fallback เป็น takeover เมื่อไม่มั่นใจ ([Secure browser authentication](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/browser.md))
- Computer Use ใช้ `cua-driver` daemon แยก โดย OpenBot เป็นเจ้าของ lifecycle/permission attribution/control socket และ overlay cursor เอง; ใน container มี virtual display แยกสำหรับ agents
- Browser/computer-use features พิสูจน์ว่า persistent teammates มีค่ามากกว่า coding เพียงอย่างเดียว เช่น web operations, authenticated workflows และ desktop automation

### OpenSUI v3.0 Design
- **Browser Secret Mode ต้องเป็น primitive ของ platform:** ห้าม implement เป็นคำแนะนำใน prompt; ต้องเป็น enforcement ที่ browser host layer เช่น capture blackout, input shield, DOM wipe, navigation boundary และ audit event
- **Takeover = first-class state machine:** `AGENT_DRIVING`, `HUMAN_TAKEOVER`, `SECRET_ENTRY_PROTECTED`, `RELEASED`, `EXPIRED` พร้อม timeout และ visible ownership indicator
- **Device/Browser Evidence Bundle:** ทุก visual verification เก็บ screenshot/video hash, viewport/device profile, timestamp, action trace และ secret-redacted flag เข้า verification evidence

---

## 2.8 Mobile, Voice, Notifications และ Apple Watch Ergonomics

### Evidence จาก OpenBot
- iPhone มี Live Activity ที่สรุปสถานะ/lead ของ agent โดย redact secret patterns ก่อนส่ง; Android ใช้ push notification ผ่าน sealed payload แต่ไม่มี action buttons เพราะ closed/frozen app ไม่สามารถสร้าง WebRTC connection กลับได้อย่างน่าเชื่อถือ
- Apple Watch มี direct encrypted link กับ hosts และสามารถ approve เฉพาะ approval ที่ watch แสดงอยู่จริง ลดการ approve ผิดรายการ
- Mobile connect ใช้ QR/one-time claim; self-hosted server แสดง `openbot mobile-connect` ได้
- มี voice recording attachments แต่ web/container ไม่มี voice prompts เทียบเท่า T3

### Evidence เสริมจาก T3 Code
- Voice input ของ T3 Code ครบกว่ามาก: on-device transcription บน mobile/macOS, local model บน connected environment, cloud STT providers, personal/project dictionaries, filler removal, optional transcript cleanup, max recording 5 นาที และ transcript ลง draft ก่อนส่งเสมอ ([voice-input.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/voice-input.md))

### OpenSUI v3.0 Design
- **Mobile-first Control, Desktop-first Execution:** มือถือต้องตอบ approvals, secrets, architecture questions, merge review และ steer ได้ครบ แต่ไม่จำเป็นต้องแสดงทุก panel หนัก
- **Voice-to-Draft, Never Voice-to-Execute:** เสียงต้องแปลงเป็น draft ที่คนแก้ได้ก่อนส่งเสมอ; คำสั่งเสี่ยงต้องยังผ่าน risk gate ปกติ
- **Watch/Compact Surfaces:** approval บน watch ต้องแสดง risk tier, diff stat, repo, branch และ sandbox tier แบบไม่คลุมเครือ ไม่ใช่ปุ่ม approve เปล่า

---

# 03 — Deep UX Research: T3 Code Workspace Panels ที่ OpenSUI ต้องถอดแบบเชิงลึก

## 3.1 Shared Live Preview Browser

### Evidence จาก T3 Code
- Built-in browser อยู่ข้าง conversation เพื่อให้คนและ agent inspect local dev servers, annotate UI issues, record flows และ test web apps โดยไม่ออกจาก thread ([browser.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/browser.md))
- Desktop local tabs รัน native; web/mobile/remote stream จาก host headless Chromium; desktop remote สามารถ load locally ผ่าน preview tunnel และ route `localhost` ไป host
- มี browser profiles, viewport presets/rotation/zoom/appearance, element picker, region annotations และ screen recordings
- Agent ใช้ `preview_*` tools: open/navigate/snapshot/click/type/press/scroll/evaluate/wait/recording, พร้อม ownership model: human ต้องกด **Take control** ก่อนแทรกแซง และ release เพื่อให้ agent ทำต่อ
- `preview_status` exposes tab owner, pending dialog, URL/title/loading/viewport/downloads/profiles และ tabs ของ thread

### OpenSUI v3.0 Design
- Preview browser ต้องเป็น **shared evidence surface** ของทุก implementation/review loop: agent เปิดแอป, user annotate, child reviewer เห็น snapshot เดียวกัน, verification engine attach recording/hash ให้ PR
- ต้องออกแบบ **ownership lock + audit**: ทุก click/type/evaluate ของ agent และ takeover ของมนุษย์อยู่ใน event log พร้อม actor
- ต้องรองรับ 3 modes: local native, remote streamed, offline static capture bundle

## 3.2 iOS Simulator / Android Emulator / Physical Device Panel

### Evidence จาก T3 Code
- Device panel stream และ interact กับ iOS Simulator, Android Emulator และ physical Android devices ข้าง thread ได้โดยตรง; agent ใช้ `device_*` tools และ `agent-device` CLI ([devices.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/devices.md))
- Tools drawer มี foreground app inspection, dark mode, text size, accessibility overlays, mock location, permissions, iOS VoiceOver/test push notifications และ Android orientation/network toggles
- รองรับ SSH device hosts และ Simlock device pool สำหรับ remote/pooled devices; physical device lease ต้องระวังเรื่อง data residue และ return-to-pool semantics

### OpenSUI v3.0 Design
- นี่คือ feature สำคัญสำหรับ Devin-style iOS➔Android parity mission: verification ไม่ใช่แค่ compile/test แต่ต้องเป็น **on-device behavioral proof**
- เพิ่ม **Device Evidence Matrix:** per feature parity item ระบุ expected screen/flow, device profile, accessibility locale/text size/network condition, pass/fail artifact และ reviewer
- Tier 3 sandbox ต้องครอบ device control ด้วย เพราะ emulator/simulator สามารถเข้าถึง network/files/sign-in ได้

## 3.3 Inline HTML/Chart Rendering และ MCP Apps

### Evidence จาก T3 Code
- `html_preview` ให้ agent ตรวจ HTML ก่อน publish โดยคืน PNG, contentHeight และ console output; `html_render` แสดง chart/diagram/mockup inline เหนือ final reply, inline local images, จำกัดขนาด และรัน sandboxed แยกจาก app origin ([html-renders.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/html-renders.md))
- MCP Apps render interactive UI ใต้ tool calls โดยมี consent ก่อน non-read-only tools, posting, opening links หรือ saving files

### OpenSUI v3.0 Design
- ใช้ `html_preview/html_render` เป็น standard output channel สำหรับ parity dashboards, audit reports, migration plans, benchmark charts และ visual diffs
- ต้องมี signed artifact metadata: source thread, producer agent, hash, generated_at, untrusted input flags และ expiry
- MCP Apps ต้องถูก wrap ด้วย consent proxy ของ OpenSUI ไม่ใช่ให้ server เข้าถึง privileged actions โดยตรง

## 3.4 Private Secret Request Cards

### Evidence จาก T3 Code
- `request_secret` แสดง private card แทนการขอ secret ใน chat; value ไม่เข้า conversation history ([secrets.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/secrets.md))
- Schema รองรับ label, reason, url, placeholder, delivery (`secretRef`/`file`), multi-field form สูงสุด 8 fields, timeout และ idempotent `clientRequestId`; outcome ที่ไม่ใช่การ save ได้แก่ `declined`, `cancelled`, `timed_out` และ status เหล่านั้นไม่เปิดเผยค่าใด ๆ
- `secretRef` เป็น one-use, project-scoped, TTL 24 ชั่วโมง; agent เห็นเฉพาะ ref ไม่เห็นค่า ส่วน delivery `file` เขียนเป็น owner-only file mode `0600` ใน directory `0700` และลบภายใน ~24 ชั่วโมง
- Server implementation ยืนยันเจตนา: answers stay behind one-use refs, orchestration records only status และ consuming tools keep values out of transcripts/projections/clients/model context

**ข้อจำกัดที่ OpenSUI ต้องเกิน:** การเก็บ local file mode `0600/0700` เป็น baseline ที่ดี แต่ยังไม่เท่ากับ encrypted vault ที่มี key management, rotation, shared team ACL, hardware backing และ centralized audit

## 3.5 Thread Organization: Pin/Snooze/Settle/Archive/Unread/Working

### Evidence จาก T3 Code
- Sidebar รองรับ pin/reorder, Working section, grouping by project, settle/snooze/archive, undo toast, offline settle/snooze sync, automatic settlement rules, per-thread override และ worktree cleanup hooks ([thread-sidebar.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/thread-sidebar.md))
- Snooze ไม่หยุด background work แต่ wake early เมื่อมี approvals/questions/errors/messages; archive ปิดรับ messages จนกว่า unarchive
- Side chats เปิดใน right panel, เริ่มด้วย parent context แต่ไม่ปน main history และ merge กลับเฉพาะผลลัพธ์

### OpenSUI v3.0 Design
- ต้องนำ thread organization นี้มาผสานกับ persistent agents: agent-centric inbox, mission-centric kanban และ thread-centric timeline เป็น 3 projections ของ state เดียวกัน
- เพิ่ม **Droplet-level attention state:** pin ไม่ใช่แค่ UI preference แต่ต้องเข้าใจ priority/SLA/risk ของงาน เช่น production credential request ไม่ควร snooze เงียบ ๆ เกิน policy

## 3.6 Custom Themes และ Environment Skinning

### Evidence จาก T3 Code
- Theme editor รองรับ palette, import T3/VS Code theme, export JSON, custom CSS, background image และ environment-published themes ที่ sync จาก server ([appearance.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/appearance.md))
- External resource loading ใน custom CSS ถูก block เพื่อ security และมี recovery path เมื่อ CSS ทำ UI ใช้ไม่ได้

### OpenSUI v3.0 Design
- Theme marketplace ควรรวม UI themes + droplet materials/skins แต่ต้องแยก executable scripts ออกจาก declarative assets; skin ที่มี shader/script ต้องผ่าน static scan และ sandboxed preview
- 3D droplet skins ต้องมี capability manifest เช่นใช้ network หรือไม่ ใช้ audio/particles/tracking หรือไม่

## 3.7 Outside Agents, T3 Connect และ Control-Plane Security

### Evidence จาก T3 Code
- Outside agents เชื่อมผ่าน OAuth MCP ได้ read-only หรือ supervised/full access แต่ tools ที่ act as running thread เช่น `delegate_task`, `request_secret`, `html_render`, `preview_*`, `device_*` ใช้ได้เฉพาะ agents ภายใน T3 ([outside-agents.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/outside-agents.md))
- T3 Connect relay เป็น trusted broker สำหรับ link/bootstrap/tunnel allocation แต่ไม่ได้อยู่ใน data path ของ HTTP/WebSocket ปกติ; bootstrap credential ผูก DPoP key และ relay ไม่เห็น environment session tokens ([06_t3-connect.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/internals/06_t3-connect.md))
- T3 Code ระบุชัดว่า environment **is not a sandbox** และ full-scope session เท่ากับ shell ของ OS user ([SECURITY.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/SECURITY.md))

### OpenSUI v3.0 Design
- OpenSUI Connect ควรเล็งสูงกว่า trusted relay: relay ต้องเป็น **zero-knowledge transport/broker** ที่ไม่เห็น plaintext thread/command/file content; use device keys + sealed session channels แม้ metadata บางส่วนยังจำเป็นต่อ routing
- Outside agents ต้องเป็น second-class-by-default: ไม่มีสิทธิ์เรียก secret/preview/device/delegate tools เว้นแต่ผ่าน scoped grant ที่ expire และถูก audit

---

# 04 — Pillar A: Tiered Sandboxing, Security & Secret Vault

## 4.1 ทำไมนี่คือช่องว่างเชิงหมวดหมู่

- OpenBot ระบุใน security policy ว่า agents ทำงานด้วย `danger-full-access` และ `approvalPolicy: never`; full local access เป็น product decision ไม่ใช่ security boundary
- T3 Code ระบุชัดว่า environment ไม่ใช่ sandbox และ full-scope client เท่ากับ shell ของ OS user
- Cursor Cloud Agents ไปทาง isolated cloud VM แต่ผูกกับ hosted cloud และ credentials/data plane ของผู้ให้บริการ
- Devin Enterprise มี isolated Devbox/VPC/SOC2 แต่เป็น closed-source commercial platform

**โอกาสของ OpenSUI:** เป็น open-source control plane เจ้าแรกที่ทำ **hybrid trust spectrum**: เร็วและสะดวกแบบ local agent เมื่อ trusted, แข็งแรงแบบ cloud microVM เมื่อ untrusted — โดย user เลือกและเห็น risk tier ตลอดเวลา

## 4.2 Threat Model ของ OpenSUI

### Assets ที่ต้องปกป้อง
1. User credentials/provider tokens/git credentials/cloud keys
2. Secret vault entries และ ephemeral secret files/env
3. Source code/private repos/local files outside workspace
4. Host OS account, browser profiles, cookies, device/emulator state
5. Team data, audit logs, memory/institutional knowledge
6. Control plane integrity: thread state, delegation lineage, checkpoint refs, PR operations

### Adversaries
- Malicious/compromised repository content, dependency scripts, prompt injection ในโค้ดหรือเว็บ
- Malicious skill/playbook/MCP server/theme/skin จาก marketplace
- Compromised provider CLI หรือ agent process
- Curious/compromised team member หรือ outside-agent MCP client
- Compromised relay/cloud operator เท่าที่ออกแบบได้
- Accidental damage จาก model hallucination หรือ command ผิดพลาด

### Security Invariants
1. **Prompt ไม่ใช่ policy enforcement point:** enforcement ต้องอยู่ที่ process broker, sandbox runtime, secret broker, network egress proxy และ audit pipeline
2. **Child never exceeds parent:** permission ceiling, sandbox tier, secret scope และ network scope ห้ามยกระดับข้าม lineage
3. **Secret never enters model context by default:** ถ้าจำเป็นต้อง expose ต้อง explicit classification และ redaction registration
4. **Every mutation is attributable:** ทุก file edit/command/browser action/delegation/secret use/approval มี actor, thread, sandbox tier, risk decision และ provenance
5. **Safe degradation:** ถ้า sandbox tier ที่ร้องขอใช้ไม่ได้ ให้ degrade เป็น `ASK_FIRST`/block ไม่ใช่ silently fallback ไป full access

## 4.3 Trusted Repository Model

“Trusted repository” ต้องเป็น explicit security state ไม่ใช่การเดาจากว่า repo ถูก clone มาแล้ว:

| Trust state | ความหมาย | ผลต่อ runtime |
| :--- | :--- | :--- |
| `owner_verified` | user/owner ยืนยัน local repo เองและ pin trust decision ไว้ | อนุญาต Tier 0/1 ได้, แต่ยัง audit และ warn เมื่อมี install scripts |
| `org_managed` | trust มาจาก org policy/SSO group/repository installation scope | minimum tier/network/secret scope ถูก admin policy ควบคุม เปลี่ยนโดย agent ไม่ได้ |
| `unverified_public` | public/unfamiliar repo หรือ fork ที่ยังไม่ reviewed | default Tier 2, no persistent secrets, first-run approval |
| `hostile_or_unknown` | marketplace code, suspicious injection, unknown binary, cross-tenant workload | default Tier 3, brokered network/secrets, mandatory approval สำหรับ output side effects |
| `quarantined` | เคยถูก report/malware scan/supply-chain incident | block execution จนกว่า owner/security admin review |

Trust decision ต้องมี provenance: ใคร trust, เมื่อไร, scope commit/branch/remote ใด, expiry หรือไม่ และเหตุผลใด การเปลี่ยน remote URL, default branch, owner หรือ install scripts ต้องทำให้ trust stale หรืออย่างน้อย trigger re-review ไม่ใช่คง trust เดิมอัตโนมัติ

## 4.4 Tiered Execution Sandboxing

| Tier | ชื่อ | Use case | การ implement เบื้องต้น | ข้อจำกัด/หมายเหตุ |
| :--- | :--- | :--- | :--- | :--- |
| **Tier 0** | **Local Trusted Process** | repo ของ user เอง, trusted team, เมื่อ latency/compat สำคัญสุด | Spawn provider CLI ปกติ + path/command policy broker + filesystem audit + checkpoint guard | **ไม่ใช่ security boundary** ต้อง label ชัดใน UI ว่า `Trusted/unsandboxed` |
| **Tier 1** | **OS Sandbox** | everyday coding, semi-trusted repos, low overhead | Linux: Landlock ruleset + Bubblewrap mount/PID/IPC/network namespaces + seccomp; macOS: Seatbelt/`sandbox-exec` เมื่อใช้ได้จริง; มิฉะนั้น container/VM/`ASK_FIRST` ไม่ใช่ App Sandbox สำหรับ arbitrary CLI | Landlock network rules ขึ้นกับ kernel ABI; Bubblewrap ไม่ใช่ complete sandbox policy เอง; `sandbox-exec` deprecated แต่ยังใช้ได้ในบางบริบท |
| **Tier 2** | **Rootless Container** | untrusted dependencies/build scripts, reproducible dev environments, team workspaces | Rootless Podman/Docker ด้วย user namespaces, dropped capabilities, no-new-privileges, seccomp, cgroup limits, read-only root, tmpfs scratch, explicit mounts, egress proxy | ยัง share host kernel; ห้าม mount Docker socket/home; networking ต้องผ่าน policy proxy |
| **Tier 3** | **Ephemeral MicroVM / Cloud Sandbox** | untrusted public repos, marketplace code, enterprise multi-tenant, high-risk browser/device automation | Firecracker/Kata lightweight VM หรือ managed cloud microVM; dedicated guest kernel, immutable image, snapshot/restore, no host credential, brokered network/secret access | ต้องการ KVM/hypervisor หรือ cloud infra; latency/cost สูงกว่าแต่เป็นค่า default สำหรับ high-risk workloads |

### Tier 0 Design: Local Trusted Process (with honest labeling)
- ใช้ `CommandPolicyBroker` intercept เฉพาะ process ที่ spawn ผ่าน OpenSUI; ไม่ใช่ kernel boundary
- Policy: allowed working roots, forbidden paths (`~/.ssh`, browser cookies, keychain, cloud config), forbidden commands (`rm -rf`, `git push --force`, `curl | sh`, credential export), network operations requiring approval
- แสดง badge **“Trusted local execution — not sandboxed”** เสมอ อย่าเรียกว่า secure mode

### Tier 1 Design: OS Sandbox
**Linux baseline:**
- ใช้ Landlock เพื่อจำกัด filesystem hierarchy และ network ports ตาม ABI ที่ kernel รองรับ; Landlock เป็น stackable LSM ที่ unprivileged process enforce เพิ่ม restriction บนตัวเองและ children ได้อย่างปลอดภัย
- ใช้ Bubblewrap เพื่อสร้าง mount namespace ว่างแล้ว bind เฉพาะ workspace read-write, system roots read-only, `/tmp` แยก, PID/IPC/UTS namespaces และ optional network namespace; เพิ่ม seccomp filter และ `--new-session` เพื่อลด terminal injection risk
- Bubblewrap documentation เองย้ำว่าเป็น toolkit ไม่ใช่ complete ready-made sandbox — OpenSUI ต้องเป็น policy layer ที่สร้าง arguments อย่างถูกต้องและทดสอบ escape vectors

**macOS baseline:**
- ใช้ Seatbelt profile ผ่าน `sandbox-exec` เมื่อมี เพื่อ deny write นอก writable roots และ protect provider/project settings; แต่ Apple ประกาศ deprecated และไม่มี replacement ที่เทียบเท่าสำหรับ arbitrary CLI processes
- ต้องเข้าใจข้อจำกัดตรง ๆ: profile แบบ write-deny ของ OpenBot/Seatbelt use case ไม่ใช่ general read/network/execution isolation ที่เทียบเท่า container หรือ VM; มันลดพื้นที่เขียนทับ host/config มากกว่าป้องกันการอ่านไฟล์หรือ network exfiltration ทั้งหมด
- v3.0 ต้องไม่ oversell: ถ้า Seatbelt ใช้ไม่ได้หรือ policy gap สูง ให้ fallback เป็น Tier 2/3 container/VM หรือ `ASK_FIRST` พร้อมแสดงเหตุผล

**Windows baseline และ accuracy boundary:**
- Microsoft มี AppContainer/LPAC, Job Objects/process mitigations และ experimental `CreateProcessInSandbox` แต่ API หลักบางส่วนยังเป็น experimental; Windows Sandbox CLI ของ Windows 11 24H2 ก็ยังมีข้อจำกัดสำคัญ เช่น `exec` ยังไม่ support process I/O และต้องมี active user session สำหรับบางการใช้งาน
- ดังนั้น v1 ไม่ควร claim Tier 1 parity บน Windows; ใช้ honest label เช่น `experimental windows confinement` หรือเลือก WSL2/Hyper-V/container-style isolation เป็น Tier 2/3 แทนเมื่อ workload เสี่ยง

### Tier 2 Design: Rootless Container
- Rootless Docker/Podman ใช้ user namespaces เพื่อให้ daemon/container ไม่ต้องรันด้วย root host; ต้องตั้ง `/etc/subuid`/`/etc/subgid` ตามเอกสาร official
- Container profile มาตรฐาน:
  - `read_only_rootfs: true`, `no_new_privileges: true`, `cap_drop: ["ALL"]`
  - seccomp profile ที่อนุญาต user namespaces เท่าที่จำเป็น ไม่ใช่ `unconfined`
  - cgroup CPU/memory/pids limits, disk quota, no host IPC, no host network เป็นค่า default
  - mount เฉพาะ repo worktree + toolchain cache ที่จำเป็น; secrets ผ่าน broker เท่านั้น
  - egress proxy allowlist ต่อ mission เช่น `github.com`, package registries, Linear/Jira
- แยก container ต่อ delegated child/worktree ไม่ใช่ share container เดียว เพื่อกัน cross-agent leakage

### Tier 3 Design: Ephemeral MicroVM/Cloud Sandbox
- Firecracker ใช้ KVM/hardware virtualization เป็น isolation layer, มี jailer สำหรับ cgroup/namespace/drop privileges และ seccomp default restrictive filters; รองรับ snapshot/restore
- Kata Containers ให้ container workflow แต่รัน workload ใน lightweight VM ที่มี guest kernel แยก เหมาะกับ Kubernetes/containerd ecosystem
- OpenSUI Tier 3 ต้องมี:
  1. Immutable base image ต่อ stack (`node`, `python`, `rust`, `android`, `ios-build-linux` ฯลฯ)
  2. Ephemeral VM per mission/child; no host home, no host cloud credentials, no persistent cookies unless explicitly exported
  3. Snapshot checkpoint เพื่อ fast resume แต่ scrub secrets ก่อน snapshot
  4. Cloud control plane สำหรับ multi-tenant isolation ใน Year 2/3

## 4.5 Trust/Risk Policy Matrix

| สถานการณ์ | Minimum tier | Secret posture | Network posture | Human gate |
| :--- | :---: | :--- | :--- | :--- |
| Repo private ของ user + no install scripts | Tier 0/1 | Vault refs เฉพาะจำเป็น | default allowlist | normal approval policy |
| Repo public/unfamiliar หรือมี dependency install/build scripts | Tier 2 | no persistent secrets; one-use only | registry/github allowlist | first run approval |
| Marketplace skill/MCP/theme ที่มี executable code | Tier 2 | no secrets until installed/reviewed | declared egress only | install consent + update diff review |
| Unknown binary/toolchain, suspicious prompt injection, enterprise tenant isolation | Tier 3 | brokered injection only | explicit egress policy | security admin/owner approval |
| Browser credential entry/payment/3DS | Tier 1+ browser protection | protected secret fill, no transcript | site-scoped | takeover/confirmation |
| Production deploy/cloud mutation | Tier 3 + RBAC | short-lived dynamic credentials | environment-specific | mandatory human or policy-as-code approval |

## 4.6 Encrypted Secret Vault + Private Secret Request Cards v2

### Architecture
1. **OpenSUI Secret Broker (`opensui-vault`)** เป็น process แยกจาก provider/agent processes; agents ไม่อ่าน vault โดยตรง
2. **Envelope encryption:** data encryption key (DEK) ต่อ vault namespace ถูก wrap ด้วย master key ที่เก็บใน OS keychain/TPM/Secure Enclave เมื่อมี; headless mode ใช้ passphrase/hardware-backed key หรือ external KMS
3. **Interoperability:** connector สำหรับ 1Password/Bitwarden/OpenBao/SOPS+age/cloud KMS; OpenSUI ไม่บังคับย้าย secrets แต่ resolve references ผ่าน broker
4. **Secret classes:** `login_password`, `api_key`, `webhook_signing_secret`, `ssh_private_key`, `provider_token`, `totp_seed`, `build_secret`, `runtime_secret`
5. **Scopes:** `host`, `project`, `repo`, `agent`, `thread`, `workflow node`, `sandbox tier`, `domain/origin`, `expires_at`, `one_use`

### Secret Request Card v2
สืบทอดจุดแข็งของ T3/OpenBot แต่เพิ่ม enterprise-grade semantics:
- Fields: label, reason, url, multi-field schema, sensitivity, requested scope, TTL, delivery (`secretRef`, `file`, `env`, `browser_fill`, `vault_reference`), justification text, risk explanation
- Result ที่ agent เห็น: `{status, secretRef}` หรือ ephemeral file path/env name เท่านั้น ไม่เห็นค่า
- One-use refs ถูก HMAC ผูกกับ `thread_id + turn_item_id + project_id + field + requesting_agent` และ expire
- `file` delivery: tmpfs/owner-only `0700` dir + `0600` file + delete-on-close/TTL; ห้ามอยู่ใน checkpoint/git/diff/log — แต่ต้องเข้าใจว่า agent command ที่อ่านไฟล์นั้นได้ย่อม exfiltrate ค่าได้ถ้า runtime ถูก compromise จึงต้อง scope ให้แคบและ prefer brokered use เมื่อเป็นไปได้
- `env` delivery: ห้ามใส่ใน interactive shell environment ทั่วไป เพราะ process env มองเห็นได้โดย child/process inspection ภายใต้ user เดียวกัน; ใช้เฉพาะ dedicated helper subprocess หรือ egress/auth proxy sidecar ที่ policy กำหนด ถ้า tool บังคับต้อง expose ใน agent shell ให้ classify เป็น `agent-visible secret` และแสดง warning/extra approval ชัดเจน
- `browser_fill`: browser host เติมผ่าน protected path พร้อม capture blackout/DOM wipe/origin binding
- `vault_reference`: resolve จาก 1Password/Bitwarden/OpenBao/SOPS ณ เวลาใช้ ไม่ copy ถาวร
- **Preferred zero-exposure pattern:** เมื่อใช้ API key กับ HTTP service ให้ agent เรียกผ่าน namespace-scoped/private socket หรือ brokered egress proxy ที่แนบ credential ออกนอกเครื่องแทนการส่ง secret เข้า process ของ agent; proxy ต้องไม่ bind เป็น open localhost service ให้ process อื่นใช้ และ enforce destination, method, rate limit และ audit ตาม scope

### Redaction Pipeline
- ทุก secret ที่ save/consume ต้อง register กับ centralized `RedactionRegistry` ทันที รวมทั้ง variants เช่น base64/url-encoded form เมื่อเหมาะสม
- Redaction ครอบคลุม transcripts, provider history import, tool outputs, logs, diagnostics, analytics, unified diffs, commit messages, checkpoint metadata, browser snapshots, video frames OCR เท่าที่ทำได้ และ exports
- มี canary tests: inject fake secret แล้วตรวจว่าไม่มีใน logs/transcripts/diffs/backups/telemetry
- Prompt/model context ไม่ใช่ที่เก็บ secrets; secret ที่ user paste ใน chat ต้องถูก detect, warn, migrate ไป vault และ redact retroactively เมื่อทำได้

## 4.7 Audit Log, Command Risk Classifier และ RBAC-ready Identity

### Append-only Audit Log
เก็บเป็น hash-chained event log แยกจาก operational event sourcing:
```text
audit_event = {
  id, timestamp, actor, actor_type, identity_session,
  host/environment, project/repo/thread/agent/delegation_lineage,
  action, target, sandbox_tier, risk_decision,
  policy_version, approval_id, result, evidence_refs,
  previous_event_hash, event_hash
}
```
- Export เป็น signed JSONL/SIEM webhook ใน Year 2/3
- Operational events อาจลบ/compaction ได้ แต่ security audit events ต้องมี retention policy แยก
- Accuracy boundary: hash chain บนเครื่องเดียวกันไม่กัน attacker ที่ control host ได้สมบูรณ์แล้วมา rewrite chain ทั้งหมด; high-assurance mode ต้อง forward ไป external signed log/WORM storage/SIEM ใกล้ real-time เท่าที่เป็นไปได้

### Command Risk Classifier
ใช้ layered classifier:
1. **Deterministic rules first:** destructive filesystem ops, force push, credential file access, package install scripts, network exfil patterns, shell injection, privilege escalation, git hooks, browser secret pages
2. **Contextual policy:** repo trust, actor type, thread mode, target paths, network destinations, sandbox tier, prior approvals
3. **LLM advisory only:** ใช้ model ช่วย explain risk/ลด false positive แต่ห้ามเป็นตัว allow ที่จริงเพียงลำพัง
4. **Decision levels:** `ALLOW`, `ALLOW_WITH_AUDIT`, `REQUIRE_APPROVAL`, `REQUIRE_TIER_UPGRADE`, `DENY`

### RBAC-ready Identity Model
เริ่ม local-first แต่ schema ต้องไม่ปิดทาง enterprise:
- Principals: `user`, `team_member`, `agent`, `service_account`, `outside_mcp_client`, `linked_environment`
- Roles: `owner`, `admin`, `maintainer`, `member`, `viewer`, `auditor`, `agent_operator`
- Permissions: `thread.write`, `delegate.create`, `sandbox.override`, `secret.approve`, `secret.use`, `workflow.publish`, `marketplace.install`, `audit.read`, `policy.manage`, `environment.link`
- ABAC/ReBAC attributes: project, repo, environment, agent owner, mission type, secret sensitivity, sandbox tier, device posture
- Enterprise later: SSO/OIDC/SAML, SCIM, group claims mapping, policy-as-code

## 4.8 SQLite Schema Additions สำหรับ SPEC v3.0

```sql
CREATE TABLE sandbox_policies (
    id TEXT PRIMARY KEY,
    scope TEXT NOT NULL,                  -- host, project, repo, agent, thread, workflow_node
    scope_id TEXT NOT NULL,
    minimum_tier INTEGER NOT NULL,        -- 0..3
    path_policy_json TEXT NOT NULL,
    network_policy_json TEXT NOT NULL,
    command_policy_json TEXT NOT NULL,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE execution_environments (
    id TEXT PRIMARY KEY,
    thread_id TEXT REFERENCES threads(id),
    delegated_task_id TEXT REFERENCES delegated_tasks(id),
    sandbox_tier INTEGER NOT NULL,
    runtime TEXT NOT NULL,                -- process, landlock_bwrap, seatbelt, rootless_container, microvm, cloud
    policy_id TEXT REFERENCES sandbox_policies(id),
    container_image TEXT,
    microvm_snapshot_ref TEXT,
    network_profile TEXT,
    started_at TEXT,
    ended_at TEXT,
    evidence_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE secret_requests (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id),
    turn_item_id TEXT,
    requester_agent_id TEXT REFERENCES agents(id),
    label TEXT NOT NULL,
    reason TEXT NOT NULL,
    delivery TEXT NOT NULL,               -- secretRef, file, env, browser_fill, vault_reference
    scope_json TEXT NOT NULL,
    status TEXT NOT NULL,                 -- pending, saved, declined, cancelled, timed_out, expired, consumed
    expires_at TEXT,
    consumed_at TEXT,
    created_at TEXT NOT NULL
    -- ห้ามเก็บ secret value ในตารางนี้เด็ดขาด
);

CREATE TABLE secret_usage_events (
    id TEXT PRIMARY KEY,
    secret_request_id TEXT REFERENCES secret_requests(id),
    secret_ref_hash TEXT NOT NULL,        -- hash เท่านั้น ไม่ใช่ value/ref ดิบ
    action TEXT NOT NULL,                 -- save, resolve, inject, consume, expire, delete, redact
    actor_type TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    sandbox_tier INTEGER,
    created_at TEXT NOT NULL
);

CREATE TABLE command_risk_decisions (
    id TEXT PRIMARY KEY,
    thread_id TEXT REFERENCES threads(id),
    command_hash TEXT NOT NULL,
    command_redacted TEXT NOT NULL,
    risk_level TEXT NOT NULL,             -- allow, audit, approval, tier_upgrade, deny
    reasons_json TEXT NOT NULL,
    policy_version TEXT NOT NULL,
    approval_id TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE audit_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    actor_type TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    action TEXT NOT NULL,
    target_type TEXT,
    target_id TEXT,
    thread_id TEXT,
    agent_id TEXT,
    environment_id TEXT,
    payload_json TEXT NOT NULL DEFAULT '{}',
    previous_hash TEXT,
    event_hash TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE principals (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,                   -- user, team_member, agent, service_account, mcp_client, linked_environment
    display_name TEXT NOT NULL,
    external_subject TEXT,
    disabled_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE role_assignments (
    id TEXT PRIMARY KEY,
    principal_id TEXT NOT NULL REFERENCES principals(id),
    role TEXT NOT NULL,
    scope TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    granted_by TEXT,
    expires_at TEXT,
    created_at TEXT NOT NULL
);
```

---

# 05 — Pillar B: Extensibility, Skills, Playbooks & Ecosystem

## 5.0 Evidence Baseline จาก OpenBot/T3 Code ที่ต้องใช้เป็น benchmark

- OpenBot ใช้ `.agents/skills` เป็น canonical workspace skill folder แต่ copy ไป `.claude/skills` ด้วยเพราะ Claude Code ไม่อ่าน `.agents/skills`; ไม่ใช้ symlink, มี `.openbot/skills-lock.json` เก็บ file hashes, `.openbot/skills-disabled/` สำหรับ disabled skills และ `.openbot-managed.json` สำหรับ managed bundles ([skills-and-plugins.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/skills-and-plugins.md))
- Workspace skill discovery เป็น read-only: OpenBot ไม่แตะ folder ของ user, skill ที่ขาด `SKILL.md` หรือ provider ปัจจุบันอ่านไม่ได้ถูก mark เป็น `problem` และไม่ถูกเสนอเป็น chat tag
- Local skill library เก็บ immutable revision bundles ใต้ user-data, publish แบบ atomic rename, serialize revisions, auto-repair เฉพาะ YAML colon mistake ใน bundle copy และ **ไม่ auto-update installed copies** เมื่อมี revision ใหม่
- Installed skill ที่ user แก้เองมี state `modified`; marketplace refresh/update ของ OpenBot ข้าม skill เหล่านั้นแทนที่จะเขียนทับเงียบ ๆ และ contract มี flags เช่น `replaceModified`/`removeModified` สำหรับการ overwrite อย่าง explicit
- Plugin distribution ของ OpenBot เป็น design ที่บางส่วน implement แล้ว: plugin หนึ่งรวม MCP server app, pinned skills และ listing metadata; catalog เป็น public static file set, detail/assets มี immutable content-addressed URLs และ `detailSha256`, deep link/public page ไม่ install อัตโนมัติ, app install เป็น host-global MCP server ส่วน skills install ให้ agent ที่เลือก ([plugin-distribution.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/plugin-distribution.md))
- เอกสาร OpenBot เองตั้งข้อสังเกตว่า HTTPS + hash เพียงพอเมื่อ catalog อยู่บน host เดียวกับผู้ deploy แต่ signature จะมีคุณค่าเมื่อ registry กระจายหรือมีผู้ publish อิสระ — นี่คือเหตุที่ OpenSUI Registry ต้องออกแบบ signatures/provenance ตั้งแต่ต้น
- T3 Code พิสูจน์อีกแนวหนึ่งว่า control plane สามารถเปิดให้ outside agents เข้าผ่าน scoped OAuth MCP โดยไม่เปิด privileged thread tools ทั้งหมด และมี durable TypeScript workflow runtime แบบ Labs ที่ checkpoint แต่ละ completed step เพื่อ resume หลัง server restart ได้

## 5.1 Zero-Lock-in Compatibility Layer

### `AGENTS.md`
- `AGENTS.md` เป็น open format แบบ Markdown ไม่มี schema บังคับ และ adoption แตกต่างกันในแต่ละ agent; OpenSUI ต้องทำ compatibility adapter ไม่ใช่สมมติว่าทุก harness อ่านเหมือนกัน
- Implement layered discovery: global user file ➔ repo root ➔ nested directories, พร้อม byte cap, provenance และ trust labels
- สำหรับ provider ที่ไม่อ่านโดยตรง ให้ inject เป็น instruction context หรือสร้าง symlink/import artifact อย่างโปร่งใส

### `SKILL.md`
- ใช้ Agent Skills specification: folder ที่มี `SKILL.md`, YAML frontmatter `name`/`description`, optional `license`, `compatibility`, `metadata`, `allowed-tools`, และโครง `scripts/`, `references/`, `assets/`
- รองรับ progressive disclosure: metadata เบา ๆ ตอน startup, body เมื่อ activate, resources เมื่อจำเป็น
- Compatibility matrix ตามแบบ OpenBot: `.agents/skills` เป็น canonical กลาง แต่ mirror/adapt ไป `.claude/skills`, `.opencode/skills`, `.gemini/skills` ฯลฯ เมื่อจำเป็น พร้อม lock hashes และไม่ทับ user-modified files

### `PLAYBOOK.md`
- ต้องระบุตามจริงว่า PLAYBOOK.md spec เป็น **emerging draft/open specification** ไม่ใช่มาตรฐานที่ stabilize เท่า SKILL/AGENTS แล้ว
- เพิ่มเติม: public documentation ของ Devin ระบุว่า Playbooks กำลังย้ายไปเป็น Skills สำหรับ accounts ใหม่ ดังนั้น OpenSUI ไม่ควรเดิมพันโครงสร้างระบบทั้งหมดกับไฟล์ `PLAYBOOK.md` แยกเดี่ยว ๆ ทางที่ปลอดภัยกว่าคือให้ `SKILL.md` เป็น unit ของ knowledge/procedure/capability ที่พกพาได้ ส่วน `PLAYBOOK.md` เป็น executable workflow interchange format ที่ compile เข้า runtime เดียวกัน
- OpenSUI ควร implement superset ที่ import ได้:
  - `INPUTS`, `SYSTEM`, sequential `STEP N`, output directives, conditional branches, artifacts
  - extensions ของ OpenSUI: parallel nodes, loops, human gates, delegation targets, sandbox tier, secret scopes, verification gates
- Compile เข้า **Playbook Intermediate Representation (PIR)** กลาง ไม่ผูก runtime กับ markdown parser โดยตรง; PIR ต้องรับ input ได้ทั้งจาก `PLAYBOOK.md`, visual DAG, TypeScript workflow และ skill directives เพื่อไม่ lock-in กับ format ใด format หนึ่ง

## 5.2 Skill/Playbook Lifecycle ที่ปลอดภัย

1. **Discover:** scan workspace/home/global/library/marketplace sources พร้อม provenance
2. **Validate:** schema, naming, size limits, YAML safety, path traversal, executable inventory, license, compatibility, capability requirements
3. **Install:** pin exact immutable revision, hash bundle, mirrored provider adapters, atomic rename, never execute install scripts by default
4. **Enable:** per-agent/per-project opt-in; show effective tools/network/secrets/sandbox implications
5. **Run:** activate progressively; scripts inherit sandbox tier; MCP/tool permissions mediated by OpenSUI broker
6. **Update:** show version diff + permission/capability diff + user-modified-file protection; never silent auto-update executable content
7. **Rollback/Disable:** keep previous revision; disable without deleting user edits; quarantine malicious revision
8. **Publish:** redaction scan + secret lint + license check + provenance/signing + review state

## 5.3 OpenSUI Playbook Runtime (PIR)

```yaml
playbook:
  id: android-parity-sync
  inputs:
    source_repo: string
    target_repo: string
  policies:
    minimumSandboxTier: 2
    secrets: [github_repo_write]
  nodes:
    discover:
      type: parallel_research
      output: parity_matrix
    implement:
      type: delegated_agents
      foreach: parity_matrix.ready_items
      isolation: worktree
      sandboxTier: 2
    verify:
      type: closed_loop
      commands: ["./gradlew testDebugUnitTest"]
      devices: ["android-emulator-pixel"]
    review:
      type: cross_model_review
      freshContext: true
    approval:
      type: human_gate
      card: diff_review
    publish:
      type: pull_request
      requires: [verify, review, approval]
```

PIR ต้อง serialize เป็น JSON ใน SQLite, render เป็น visual DAG, export เป็น `PLAYBOOK.md` และรันแบบ durable checkpointed ได้

## 5.4 OpenSUI Registry / Marketplace

### Artifact types
1. **Droplet Templates:** persona/instructions/model routing/delegation policy/skills references (ไม่มี memory/secrets/workspace files)
2. **Playbooks:** visual/PIR/markdown workflows
3. **Skills:** Agent Skills-compatible bundles
4. **MCP Connectors:** metadata + install recipe + capability manifest; metadata align กับ official MCP Registry `server.json` เท่าที่เป็นไปได้
5. **Themes & 3D Droplet Skins:** palettes, shaders, props, animation packs; executable shader/script ต้องมี capability manifest
6. **Sandbox Images/Environment Recipes:** rootless container/microVM base recipes และ verification harnesses

### Registry trust architecture
- Content-addressed immutable bundles (`sha256`), semver, artifact signatures (เช่น Sigstore/cosign ในอนาคต), SBOM/provenance, source repo link, build attestation
- Capability declaration: filesystem, network egress, secrets, browser/device control, process execution, model/provider access
- Install preview: exact permissions + transitive dependencies + sandbox recommendation + malware/yara/static scan + license scan
- Review states: `unverified`, `community`, `verified`, `official`, `quarantined`; user ยังติดตั้ง unverified ได้แต่ต้อง Tier 2/3 default
- Private org registries/sub-registries ใน Year 2/3 เช่นเดียวกับแนวคิด MCP Registry sub-registries
- ไม่ผูก artifact hosting เข้ากับ execution: registry เก็บ metadata/pointer ไป package registries (npm/PyPI/OCI/GitHub releases) เมื่อเหมาะสม

### Marketplace flywheel
```text
ผู้ใช้สร้าง playbook/skill ที่พิสูจน์แล้วใน production
  ➔ publish พร้อม telemetry/evidence (opt-in)
  ➔ community install เพราะเข้าใจ capabilities/risks
  ➔ ratings + successful-run attestations + automated compatibility matrix
  ➔ artifact ดีขึ้น ➔ OpenSUI มีค่าขึ้นโดยไม่ต้อง lock-in ผู้ใช้
```

## 5.5 Local Automation/API Ecosystem

OpenBot มี loopback local scripts API ที่ bearer token ถูกเก็บแบบจำกัดสิทธิ์, refuse web Origin/foreign Host และ rate limit ต่อ agent — OpenSUI ควรนำแนวคิดนี้มาเป็น **OpenSUI Local Automation API**:
- Unix socket/loopback-only default, scoped token per script, short-lived, file permission `0600`
- Operations: send message, answer attention card, trigger playbook/routine, inspect status, export audit slice
- Rate limit + coalescing + explicit actor identity (`script:<name>`)
- ห้ามใช้ automation token เพื่อ widen sandbox/approve owner-only destructive actions

---

# 06 — Pillar C: 1–3 Year Startup Product & Engineering Roadmap + Open-Core Strategy

## 6.1 Product Narrative 3 ปี

- **Year 1 — ทำให้ individual power user รู้สึกว่า “นี่คือ Devin/T3/OpenBot รวมกันแต่เปิดและปลอดภัยกว่า”**: local-first daemon, cross-provider orchestration, continuity, active engine, droplet UX, preview/device evidence, secret cards, Tier 1/2 baseline และ community launch
- **Year 2 — ทำให้ทีมเล็กถึงองค์กรกลางใช้ร่วมกันได้จริง**: multi-user workspaces, hosted connect relay/push, managed microVM sandboxes, marketplace, deep integrations, mobile native apps, audit/team administration
- **Year 3 — กลายเป็น autonomous engineering organization control plane**: fleet orchestration ข้ามเครื่อง/ข้าม org, self-improving institutional memory, enterprise governance, federated sandboxes, measurable benchmark leadership

### Beachhead และ GTM Motion
- **Year 1 ICP:** individual power users, AI coding tool builders, open-source maintainers และ small dev teams ที่มี Claude/Codex/Cursor/OpenCode subscriptions อยู่แล้วและต้องการ control plane ที่ local-first/ปลอดภัยกว่า
- **Year 1 GTM:** bottom-up open-source adoption — reproducible demos, public benchmark fixtures, security threat model ที่อ่านง่าย, high-quality docs, community playbooks/skills และ migration path จาก AGENTS/SKILL files ที่มีอยู่
- **Year 2 ICP/GTM:** product-led team conversion เมื่อหลายคนใน repo เดียวกันใช้ droplets/channels ร่วมกัน; ขาย hosted relay/push/managed sandboxes เป็น convenience ไม่ใช่ lock-in
- **Year 3 ICP/GTM:** enterprise/fleet expansion ผ่าน compliance, private registry, federated environments, support SLA และ certified artifact partner program

**Sequencing guardrail:** roadmap นี้ตั้งใจทะเยอทะยาน แต่ถ้า scope ต้องเลือก ให้เสียสละ visual polish/marketplace breadth/native apps ก่อน ไม่ใช่ security, continuity, orchestration correctness หรือ verification evidence เพราะ 4 อย่างหลังคือตัวตนของ OpenSUI

## 6.2 Year 1 (Q1–Q4): Foundation ➔ v1.0 Category-Defining MIT Platform

### Q1 — Secure Core & Orchestrator Alpha
**Engineering deliverables**
- Rust workspace skeleton, SQLite WAL/event store/outbox, provider adapters ผ่าน ACP/direct CLI
- `opensui-mcp` v0: `orchestrator_capabilities`, `delegate_task`, `task_status`, `task_cancel`, `submit_output`, `thread_read/send/transfer`
- Durable thread/provider session separation, worktree isolation, checkpoint refs, basic portable handoff
- Tier 0 policy broker + honest unsandboxed labeling; Tier 1 Linux prototype (`landlock_bwrap`) สำหรับ shell commands
- Secret Broker v0: owner-only local vault, encrypted-at-rest envelope design, one-use secret refs, redaction registry v0

**Exit criteria**
- Claude/Codex orchestrator แตกข้ามค่ายได้จริงอย่างน้อย 2 providers + 2 parallel worktrees
- 100% delegated child มี lineage, permission ceiling และ audit events
- Secret ทดสอบไม่ปรากฏใน transcript/log/diff/export ใน canary suite

### Q2 — Droplet PWA, Continuity & Workspace Panels Beta
**Engineering deliverables**
- 3D Droplet renderer, state animations, orbital child droplets, customizer และ prompt-driven creation
- 6-layer continuity ครบ: compaction, handoff cap, freshContext/fork/merge, hidden checkpoints, usage-limit recovery
- Live preview browser v0: shared tab, take control, snapshot/click/type/recording evidence
- HTML render/preview inline, context meter, Needs You inbox, queue/steer/branch interactions
- Thread organization v0: pin/settle/snooze/archive/unread/working section
- Secret Request Card v1 รองรับ `secretRef`/`file` + redaction pipeline

**Exit criteria**
- จบ end-to-end mission 1 ชม.+ โดย context ไม่พังหลัง compaction/failover/restart
- User approve/answer/secret จากมือถือผ่าน PWA/Tailscale ได้
- Browser verification artifact แนบกับ turn checkpoint/PR evidence ได้

### Q3 — Active Engine, Device Evidence & Connect Alpha
**Engineering deliverables**
- 24/7 mission engine, parity matrix, zero-LLM git watcher, closed-loop verification/self-healing
- Android emulator panel + device evidence matrix; iOS simulator support เมื่อรันบน macOS host
- OpenSUI Connect alpha: device keys, proof-of-possession bootstrap credential, end-to-end encrypted client-host channel, LAN/Tailscale direct path และ zero-knowledge relay fallback
- GitHub integration: PR open/watch/link, checks evidence, protected push-hook warnings, GitHub rate-limit telemetry
- Provider quota/cost telemetry v0: per-turn token/cost ledger, subscription-limit windows, multi-account pooling metadata, burn-rate projection และ budget guard hooks เพื่อเชื่อมกับ active mission scheduler
- Tier 2 rootless container runner beta for untrusted repos + egress allowlist
- Workflow/Playbook runtime alpha: typed nodes, human gate, schedule/webhook trigger, replay checkpoints

**Exit criteria**
- Cross-repo parity mission ทำงานต่อเนื่อง 72 ชม. โดย quiet watcher ไม่เผา token เมื่อไม่มี diff
- Untrusted repo fixture ที่พยายามอ่าน `~/.ssh` หรือ exfiltrate secret ถูก block และ audit
- Device proof อย่างน้อย Android happy path ถูกแนบใน verification evidence

### Q4 — v1.0 MIT Platform & Community Launch
**Engineering deliverables**
- Tauri desktop macOS beta + Linux/Windows packaging plan; PWA installability
- Marketplace alpha: local/private registry, skill/playbook/droplet template install with capability preview
- Agent templates/share links with secret scan and preview-before-install
- Custom themes + droplet skin format v0; voice-to-draft beta
- Audit export JSONL, risk classifier v1, security docs/threat model, upgrade/migration hardening
- Public docs, examples, benchmark fixtures, contributor guide, governance/trademark policy

**v1.0 quality bar**
- Crash recovery test suite ผ่าน: restart mid-turn/mid-delegation/mid-secret-request/mid-workflow
- 90% successful delegated tasks produce structured summary + verification evidence or explicit blocker
- Zero known critical secret leakage paths in canary/red-team suite
- Migration tests preserve user data across all shipped schemas

## 6.3 Year 2 (Q5–Q8): Team Scale, Cloud & Ecosystem

### Q5 — Multi-user Team Workspaces
- Team members, invitations, role assignments, channel permissions, shared project memory ACL, attention routing
- Multi-human approvals, four-eyes policy for production actions, audit review UI
- Team template galleries and private artifact sharing

### Q6 — Hosted OpenSUI Connect Cloud Relay & Push Service
- Hosted relay GA: zero-knowledge/sealed E2EE transport design, proof-of-possession device keys/device approval, scoped sessions, offline webhook inbox, mobile push broker
- Hosted notification service with redaction-first payloads; no plaintext task contents in push payload
- Managed status page/observability, abuse controls, customer data region options

### Q7 — Managed MicroVM Sandboxes & Deep Integrations
- Managed Tier 3 cloud microVM beta/GA: ephemeral images, snapshot restore, org-level egress policies, secret broker integration
- Linear/Jira/Slack/Discord/GitHub/GitLab enterprise connectors; issue-to-mission automation
- DeepWiki-style repo indexing at scale, semantic mission planning, institutional memory search

### Q8 — Marketplace & Mobile Native GA
- Public registry beta: verified/official artifacts, signatures, review pipeline, compatibility matrix, artifact telemetry opt-in
- Native iOS/Android apps: approvals, diff review, secret cards, Live Activity/push, voice-to-draft, device/browser viewing
- Team analytics: velocity, autonomy, cost, failure taxonomy, sandbox coverage, playbook ROI

## 6.4 Year 3 (Q9–Q12): Autonomous Engineering Organization

### Q9 — Fleet Orchestration
- Orchestrate 10–100+ parallel droplets across linked machines/cloud sandboxes
- Queueing/scheduling by repo ownership, cost, quota, sandbox capacity, dependency graph and priority
- Fleet health control plane: drain/pause/migrate workers, dead-letter queues, quota-aware load shedding

### Q10 — Cross-Org Federation
- Federated linked environments across organizations with least-privilege delegation and auditable task envelopes
- Cross-org artifact registries, signed mission contracts, customer/vendor collaboration mode
- Data residency and organization-bound memory controls

### Q11 — Self-Improving Institutional Memory & Benchmarks
- Skill/playbook learning loops with controlled promotion gates, benchmark harnesses, regression detection
- Organization-level benchmark: task completion, verification quality, human intervention rate, cost per verified PR
- Privacy-preserving opt-in telemetry/federated evals to improve routing and risk models

### Q12 — Enterprise Governance & Open-Core Scale
- SOC2 Type II readiness/audit, SSO/SAML/OIDC, SCIM, DLP/export controls, SIEM integrations, retention/legal hold
- Managed control plane HA, regional failover, enterprise support SLAs
- Ecosystem partner program and certified artifact program

## 6.5 North-Star Metrics (KPIs)

### North-Star Metric
**Weekly Verified Autonomous Outcomes (WVAO):** จำนวนงานต่อสัปดาห์ที่ระบบทำจนจบโดยมี evidence ตรวจสอบได้ เช่น verified PR, passing device flow, completed playbook run หรือ production-safe migration โดยไม่ต้องมีมนุษย์แก้ซ้ำหลัง handoff

เหตุผล: วัดคุณค่าจริงไม่ใช่แค่ token usage/message count

### Input/Guardrail Metrics
| กลุ่ม | KPI เป้าหมายเชิงออกแบบ |
| :--- | :--- |
| Activation | Time to first verified delegated task < 15 นาทีหลังติดตั้ง; >60% ของผู้ใช้ใหม่สร้าง/รัน droplet ตัวแรกในวันแรก |
| Autonomy | >70% implementation tasks เสร็จโดยไม่ต้อง human steering กลางทาง; human intervention per verified outcome ลดลงเรื่อย ๆ |
| Quality | >85% first-review pass rate สำหรับ cross-model reviewed PRs; <5% rollback-after-merge rate |
| Continuity | >99% successful resume after daemon restart; zero unrecoverable thread loss; median portable handoff fidelity score ตาม eval suite |
| Security | 100% high-risk/untrusted execution ใน Tier 2/3; 0 critical secret leakage in canary scans; >95% privileged actions have audit-attributable approval |
| Cost | Token spend per verified outcome; quiet watcher token avoidance; cache hit rate; cost budget adherence |
| Reliability | Delegation completion rate, child wakeup latency, orphan process count, crash-free sessions, SQLite write amplification within budget |
| Community | Weekly active contributors, artifact installs, verified artifact count, external PR merge rate, time-to-first-response |
| Business (Year 2+) | Hosted relay weekly active teams, managed sandbox minutes, enterprise pilot conversion, gross margin per sandbox minute |

## 6.6 Competitive Moat Analysis

**Licensing reality check:** T3 Code เป็น MIT-licensed open source อยู่แล้วและอนุญาต fork ภายใต้ trademark separation ดังนั้น “open source” เพียงอย่างเดียวไม่ใช่ moat ของ OpenSUI อีกต่อไป ส่วน OpenBot ใช้ PolyForm Noncommercial 1.0.0 (ใช้/แก้/แจกเพื่อ noncommercial purposes ได้ แต่ commercial use ต้องซื้อ license แยก) จึงต่างจาก OpenSUI ที่ตั้งใจให้ core เป็น MIT สำหรับ commercial adoption ด้วย Moat ที่แท้จริงของ OpenSUI ต้องมาจาก **secure-by-default execution + 24/7 active autonomy + verification evidence + persistent organization memory + neutral ecosystem** ไม่ใช่แค่การเปิดโค้ด

**Enterprise baseline ที่ตลาดคาดหวังแล้ว:** Devin Enterprise มี SOC 2 Type II posture, isolated Devbox ต่อ session และ dedicated deployment/VPC connectivity; Cursor Cloud Agents provision isolated VM ต่อ run, inherit repository access โดยไม่ widen เกิน triggering user และแยก secret types เป็น environment/runtime/build พร้อม redaction ดังนั้น OpenSUI จะขาย “agent รันได้” อย่างเดียวไม่ได้อีกต่อไป — ต้องมี isolation, scoped access, secret handling และ audit evidence ที่เทียบเคียงได้ แต่ชนะด้วย local-first/self-host/hybrid deployment และ MIT core

| คู่แข่ง/ทางเลือก | จุดแข็งของเขา | ช่องว่าง/จุดที่ OpenSUI ชนะได้ | Moat ที่ต้องสร้าง |
| :--- | :--- | :--- | :--- |
| **Devin** | autonomous execution, cloud Devbox, enterprise security/SOC2, integrations, dedicated deployment | closed-source, ผูกกับ Cognition cloud/brain, BYO local subscriptions ไม่ใช่แกนหลัก, extensibility/community จำกัดกว่า open platform | MIT core + local-first + cross-provider neutrality + open ecosystem + comparable sandbox/evidence discipline |
| **T3 Code** | best-in-class control plane, orchestrator V2, mobile/desktop/web, browser/device panels, thread UX, Connect architecture, workflows/scheduled tasks | เอกสารระบุว่า environment ไม่ใช่ sandbox; product center of gravity ยังเป็น user-supervised control plane มากกว่า persistent autonomous mission organization; institutional memory/droplet identity ไม่ใช่ core metaphor | 24/7 Active Engine + Tiered Sandboxing + Secret Vault + persistent droplet organization |
| **OpenBot** | persistent teammates, local-first team UX, channels, workflows, skills/marketplace, secure browser auth depth, memory/skill learning | license noncommercial, default full access warning, desktop/Electron weight, coding orchestration/verification/parity matrix ไม่ใช่หัวใจเท่า OpenSUI | MIT license + Rust lightweight daemon + full-session cross-provider coding engine + sandbox-first enterprise trust |
| **Cursor Cloud Agents** | isolated cloud VMs, strong environment setup, secrets/network policy, PR handoff | hosted cloud dependency, less local-first/provider-neutral, ecosystem tied to Cursor product | hybrid local/cloud choice + portable artifacts + no token resale + self-hosting |
| **Claude Code Channels/Remote Control** | direct MCP event channels, strong single-harness UX, remote control/mobile continuity | primarily one provider/harness, channels require persistent session, not a neutral multi-agent organization control plane | cross-provider orchestration, durable app-owned threads, delegated multi-model review, marketplace/ecosystem |

### Sustainable moats ที่ต้องลงทุน
1. **Open trust moat:** MIT core + transparent threat model + reproducible sandbox/security evidence — competitor ที่ปิดหรือ full-access จะตอบยาก
2. **Cross-provider neutrality moat:** control plane ที่ไม่ขาย token และไม่ล็อกกับค่ายใดค่ายหนึ่ง ทำให้ผู้ใช้นำ subscription/model เดิมมาใช้ได้
3. **Institutional memory + artifact graph moat:** memory, playbooks, verified outcomes, audit evidence และ marketplace artifacts สะสมเป็น network/data flywheel ที่ export ได้แต่มีคุณค่าเมื่ออยู่ในระบบ
4. **Verification evidence moat:** ไม่ใช่แค่ agent เขียนโค้ด แต่เป็นระบบที่พิสูจน์ด้วย build/test/browser/device/audit traces
5. **Hybrid deployment moat:** local-first เดียว, linked machines, self-host, hosted relay, managed microVM — ครอบคลุมตั้งแต่ hobbyist ถึง enterprise

## 6.7 Open-Core Sustainability Model

### หลักการปกป้อง MIT Core ตลอดกาล
OpenSUI Core ต้องมี covenant ชัดเจนในเอกสาร governance:
1. Core orchestration daemon, local UI, local sandbox runners, local secret vault, local workflows/playbooks, local registry support และ self-hosting path เป็น **MIT 100% ตลอดไป**
2. ไม่ถอด feature ที่เคย open-source ไปเป็น paid tier และไม่ใส่ artificial limits เช่น จำกัดจำนวน agents/repos/threads ใน core
3. แยกชัดว่าอะไรคือ hosted service convenience, managed infrastructure และ enterprise governance add-on
4. Trademark/branding แยกจาก code license: fork ได้ แต่ใช้ชื่อ/logo ต้องผ่าน trademark policy

### สิ่งที่ monetize ได้โดยไม่ทรยศ OSS
| Revenue layer | สิ่งที่ลูกค้าจ่ายจริง | เหตุผลที่ไม่ขัด MIT |
| :--- | :--- | :--- |
| **Hosted OpenSUI Connect Cloud** | relay uptime, push infra, device pairing convenience, offline webhook inbox, managed observability | self-host relay/connect ได้ใน core; จ่ายเพื่อ operations ไม่ใช่ feature lock |
| **Managed MicroVM Sandboxes** | compute, images, snapshot storage, hypervisor operations, regional capacity | local Tier 1/2/self-hosted Tier 3 ยัง open; จ่ายเพื่อ managed compute |
| **Enterprise Governance** | SSO/SCIM, audit retention/SIEM, policy-as-code, compliance reporting, support SLA | small teams use local RBAC/audit; จ่ายเพื่อ compliance/scale operations |
| **Marketplace operations** | verified artifact review, signing infrastructure, malware scanning, publisher analytics, optional revenue share | anyone can publish/install artifacts without marketplace approval |

### Pricing/package direction (ยังเป็น design hypothesis)
- **OpenSUI Core:** free MIT
- **OpenSUI Cloud Team:** per-seat + included relay/push + managed sandbox minutes
- **OpenSUI Enterprise:** annual platform fee + usage-based sandbox minutes + compliance/support
- **Marketplace:** free publishing; optional paid verification/featured review; future revenue share ถ้า community ต้องการ paid artifacts

## 6.8 Risks & Mitigations

| Risk | ผลกระทบ | Mitigation |
| :--- | :--- | :--- |
| Sandbox complexity ทำ v1 ช้าและ compatibility พัง | scope creep, adoption ตก | ใช้ tiered rollout: Tier 0 honest labeling + Tier 1 Linux/macOS subset + Tier 2 container ก่อน; Tier 3 เป็น beta/cloud ภายหลัง |
| Provider CLIs เปลี่ยน behavior/API บ่อย | orchestration แตกหลัง update | provider conformance fixtures, version pinning/detection, adapters isolation, graceful degraded mode |
| Secret redaction ไม่ครบทุก surface | catastrophic trust loss | centralize output pipeline, canary corpus, redaction-before-persistence, export scanners, security regression gate |
| Marketplace malware/supply-chain attack | users compromise hosts | capability manifests, immutable bundles, signatures/provenance, default Tier 2/3 for unverified, quarantine/reporting flow |
| Prompt injection ใน repo/web/memory | agent ถูกชักจูงให้ทำผิด | content trust labels, instruction/data separation, memory promotion gates, network/secret broker enforcement, cross-model review |
| Cloud relay กลายเป็น central trust/privacy liability | ขัด local-first promise | zero-knowledge design, device approval, self-host parity, publish threat model, minimize metadata retention |
| Open-core tension/community distrust | fork/adoption collapse | MIT covenant, transparent roadmap, no artificial core limits, community governance, clear trademark separation |
| Multi-agent cost explosion | users churn เพราะค่าโมเดลสูง | quota-aware scheduler, batch/incremental wakeup, lean worker profiles, zero-LLM prechecks, cost budgets per mission |
| Enterprise compliance ใช้เวลานาน | Year 3 revenue ล่าช้า | start SOC2 controls/audit logging Year 1, choose compliance-friendly architecture early, sell pilots before certification |
| Device/browser automation brittle | verification evidence ไม่น่าเชื่อถือ | deterministic harnesses, retries with evidence, versioned images/device profiles, manual review fallback |

---

# 07 — Recommended SPEC v3.0 Delta (สิ่งที่ควรเพิ่มเข้า Master Specification)

1. **เพิ่มบทใหม่ “Security, Sandboxing & Secret Vault”** ก่อนบทสถาปัตยกรรม technical implementation เพราะ security ต้องเป็น input ของ schema/runtime ไม่ใช่ feature แปะทีหลัง
2. **แก้ Phase/Scope ของ Routine Flows** เป็น OpenSUI Playbook Runtime: typed DAG, workflow nodes, human gates, PIR, PLAYBOOK.md import/export และ checkpoint recovery
3. **เพิ่ม Workspace Panels เป็น first-class product surface:** Live Preview Browser, Device Panel, HTML Render Evidence, Secret Request Cards, Thread Organization, Theme/Skin system
4. **เพิ่ม Trust Labels ทุก UI state:** sandbox tier, network scope, secret scope, repo trust, artifact provenance — user ต้องเห็นความเสี่ยงโดยไม่ต้องเปิด security docs
5. **เพิ่ม schema/security invariants:** sandbox policies, execution environments, secret request metadata, audit events, risk decisions, principals/roles
6. **เพิ่ม Extensibility Compatibility Contract:** AGENTS/SKILL/PLAYBOOK import behavior, skill lifecycle, registry artifact model และ zero-lock-in export guarantee
7. **เพิ่ม Business/Product Roadmap appendix:** North-Star Metrics, quarterly milestones, competitive moat, monetization boundary และ risk register เพื่อให้ engineering trade-offs มี compass เดียวกัน
8. **ปรับ positioning statement:** จากการรวม Devin+T3+OpenBot เป็น platform ที่มีตัวตนเองชัดเจน: secure open control plane สำหรับ persistent autonomous software organizations

---

# 08 — Key Public References

## OpenBot (`nightly-labs/openbot`)
- [README](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/README.md) — persistent teammates, provider matrix, full-access warning, marketplace/local skills
- [docs/architecture/agents.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/agents.md) — routines, quiet runs, calendar feed, routine flows, workflows, welcome, prompt-driven profiles, templates
- [docs/architecture/channels-and-messaging.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/channels-and-messaging.md) — channels, routing, Live Activity/mobile push
- [docs/architecture/browser.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/browser.md) — browser profiles, secure authentication, site memory
- [docs/architecture/computer-use.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/computer-use.md) — CUA driver lifecycle/remote desktop
- [docs/architecture/skills-and-plugins.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/architecture/skills-and-plugins.md) — skill folders, local skill library, password vault connectors, plugin distribution
- [SECURITY.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/SECURITY.md) — explicit current security model
- [docs/docker.md](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/docs/docker.md) — container boundary and hardening notes
- [src/backend/process-confinement.ts](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/src/backend/process-confinement.ts) — current macOS process confinement/write-deny implementation details

## T3 Code (`pingdotgg/t3code`)
- [docs/user/browser.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/browser.md) — shared preview browser
- [docs/user/devices.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/devices.md) — iOS/Android/physical device panel
- [docs/user/html-renders.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/html-renders.md) — HTML renders and MCP apps
- [docs/user/secrets.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/secrets.md) — secret references and private secret cards
- [docs/user/thread-sidebar.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/thread-sidebar.md) — pin/snooze/settle/archive/thread organization
- [docs/user/appearance.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/appearance.md) — custom themes
- [docs/user/voice-input.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/voice-input.md) — voice input architecture/UX
- [docs/user/outside-agents.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/outside-agents.md) — external MCP agents and scopes
- [docs/user/workflows.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/user/workflows.md) — durable TypeScript workflows (Labs), checkpoints, schedules, webhooks, approvals
- [docs/internals/06_t3-connect.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/docs/internals/06_t3-connect.md) — relay/bootstrap/DPoP trust architecture
- [SECURITY.md](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/SECURITY.md) — explicit non-sandbox threat model

## Standards, sandboxing, secrets, competitors และ business model
- [Agent Skills specification](https://agentskills.io/specification)
- [AGENTS.md](https://agents.md/)
- [PLAYBOOK.md open specification](https://docs.playbook.style/) — emerging draft, ไม่ใช่ mature standard
- [Devin Creating Playbooks](https://docs.devin.ai/product-guides/creating-playbooks) — public guidance ที่ระบุแนวโน้ม Playbooks moving to Skills
- [Official MCP Registry](https://modelcontextprotocol.io/registry/about)
- [Linux Landlock documentation](https://docs.kernel.org/userspace-api/landlock.html)
- [Bubblewrap README/SECURITY](https://github.com/containers/bubblewrap)
- [Docker Rootless mode](https://docs.docker.com/engine/security/rootless/)
- [Podman rootless documentation](https://docs.podman.io/en/latest/markdown/podman.1.html)
- [Microsoft Create Process in Sandbox](https://learn.microsoft.com/en-us/windows/win32/secauthz/createprocessinsandbox)
- [Windows Sandbox command line](https://learn.microsoft.com/en-us/windows/security/application-security/application-isolation/windows-sandbox/windows-sandbox-cli)
- [Firecracker production host setup](https://github.com/firecracker-microvm/firecracker/blob/main/docs/prod-host-setup.md)
- [Kata Containers](https://katacontainers.io/)
- [SOPS documentation](https://getsops.io/docs/)
- [OpenBao audit documentation](https://openbao.org/docs/audit/)
- [Devin Enterprise overview](https://docs.devin.ai/enterprise/overview)
- [Devin Enterprise deployment](https://docs.devin.ai/enterprise/deployment/overview)
- [Cursor Cloud Agent security](https://cursor.com/docs/cloud-agent/security)
- [Cursor secrets/network](https://cursor.com/docs/cloud-agent/security-network)
- [Claude Code Channels](https://code.claude.com/docs/en/channels)
- [Claude Code Remote Control](https://code.claude.com/docs/en/remote-control)
- [GitLab stewardship/open-core promises](https://handbook.gitlab.com/handbook/company/stewardship/)
- [T3 Code license and trademark notes](https://github.com/pingdotgg/t3code/blob/685b40de126f3c1ef4d12a03cf3720b9007538ff/README.md)
- [OpenBot PolyForm Noncommercial license](https://github.com/nightly-labs/openbot/blob/57668ad9ae683c3f84baa44b15ad0a02d6ff4c2d/LICENSE)

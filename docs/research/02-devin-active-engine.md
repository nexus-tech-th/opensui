# Research & Design Notes: Devin-Class Active Engine สำหรับ OpenSUI Master Specification v3.0

เอกสารนี้เป็นงานรีเสิร์ชเชิงลึกและข้อเสนอเชิงสถาปัตยกรรมสำหรับยกระดับ **OpenSUI (水)** จากแพลตฟอร์ม **T3 Code-style Full-Session Orchestration** ให้กลายเป็น **Devin-Class 24/7 Active Autonomous Engineer** ที่รันแบบ open-source (MIT) และใช้ BYO subscriptions / local models ของผู้ใช้เอง โดยอ้างอิงเฉพาะเอกสารสาธารณะของ Cognition/Devin, มาตรฐานเปิด และโปรเจกต์ open-source ที่เกี่ยวข้องเท่านั้น

> **อ่านประกอบกับ:** [`docs/SPEC.md`](../SPEC.md) และ [`docs/RESEARCH_T3CODE.md`](../RESEARCH_T3CODE.md)  
> **สถานะ:** Research + Target Architecture สำหรับ SPEC v3.0 — ยังไม่แก้ Master Specification โดยตรง

---

# 1. Executive Thesis: อะไรที่ทำให้ Devin "รู้สึกเหมือนวิศวกรจริง" ไม่ใช่แค่ Coding CLI

จากเอกสารและบทความสาธารณะของ Cognition จุดที่ทำให้ Devin ต่างจาก coding CLI หรือ passive IDE assistant ไม่ใช่โมเดลอย่างเดียว แต่คือ **Closed-Loop Autonomous Engineering System** ที่ประกอบด้วย 9 กลไกที่เสริมกัน:

1. **Agentic Computer, not just a chat loop** — Devin ได้รับ shell, code editor, browser และ desktop/Computer Use ใน sandboxed compute environment เพื่อทำงานเหมือนมนุษย์ ไม่ใช่แค่ตอบข้อความหรือ autocomplete ([Introducing Devin](https://cognition.com/blog/introducing-devin), [Computer Use](https://docs.devin.ai/work-with-devin/computer-use))
2. **Long-horizon planning + externalized execution state** — Devin วางแผนงานหลายพันการตัดสินใจ ทำงานยาวหลายชั่วโมง และใช้ feedback จาก environment เพื่อแก้ mistake ได้; ใน SWE-bench 72% ของเคสที่ผ่านใช้เวลามากกว่า 10 นาที แสดงว่า iteration loop สำคัญกว่า one-shot generation ([SWE-bench technical report](https://cognition.com/blog/swe-bench-technical-report))
3. **Persistent outcome ownership** — Devin Bots รับ "outcome" ไม่ใช่แค่ task; Bot วางแผน เปิด child sessions หลายตัว ติดตามงาน และกลับมาเฉพาะเมื่อมีเรื่องต้องให้คนตัดสินใจ ([Devin Bots](https://docs.devin.ai/work-with-devin/bots))
4. **Managed Devins + deterministic Dynamic Workflows** — งานใหญ่ถูก fan-out ไปยัง isolated child sessions และเมื่อ orchestration มีโครงสร้างชัดเจน Devin ใช้ deterministic Python workflow ที่บันทึก structured result ของทุก agent call เพื่อ resume ได้โดยไม่ทำงานซ้ำ ([Advanced Capabilities](https://docs.devin.ai/work-with-devin/advanced-capabilities), [Dynamic Workflows](https://docs.devin.ai/work-with-devin/dynamic-workflows))
5. **Institutional Knowledge + reusable procedures** — Knowledge เดิมเป็น trigger-scoped tribal knowledge; Playbooks เป็น reusable engineering SOP; ปัจจุบัน Cognition กำลังรวมทั้งสองเข้ากับ **Agent Skills** ที่เป็น open standard และ invoke ได้ทั้ง user/model ([Knowledge](https://docs.devin.ai/product-guides/knowledge), [Creating Playbooks](https://docs.devin.ai/product-guides/creating-playbooks), [Devin Skills](https://docs.devin.ai/product-guides/skills))
6. **Memory + Dreaming autonomous learning loop** — Memory เป็น persistent Git repository ของ Markdown notes ที่จำ correction/preference/project gotcha ข้าม session; Dreaming เป็น background process ที่ dedupe, consolidate, ลบ stale notes และค้นพบ lesson ที่ไม่ได้ถูกจับตอนทำงาน ([Memory docs](https://docs.devin.ai/product-guides/memory), [Memory and Dreaming](https://devin.ai/blog/memory-and-dreaming), [Agent Memory Repo spec](https://raw.githubusercontent.com/AgentMemoryRepo/agentmemoryrepo/main/SPEC.md))
7. **Pre-indexed codebase intelligence / Living Wiki** — Repository indexing, DeepWiki, Ask Devin และ codebase intelligence ทำให้ session เริ่มต้นด้วย architectural orientation แทนการเผา token ไล่ grep จากศูนย์ ([Index a Repository](https://docs.devin.ai/onboard-devin/index-repo), [DeepWiki](https://docs.devin.ai/work-with-devin/deepwiki), [Ask Devin](https://docs.devin.ai/work-with-devin/ask-devin), [Devin 2.1](https://cognition.com/blog/devin-2-1))
8. **Verifiable deliverables, not claims** — Devin รัน tests, ใช้ browser/desktop/mobile emulator, pre-declares test expectations, บันทึก screenshots/video evidence, ใช้ Devin Review/Auto-Fix ปิด loop ก่อนส่ง PR ให้มนุษย์ ([Testing & Video Recordings](https://docs.devin.ai/work-with-devin/testing-and-recordings), [Verifying Agentic Development at Scale](https://cognition.com/blog/testing-development), [Devin Review](https://docs.devin.ai/work-with-devin/devin-review))
9. **Confidence-aware autonomy + graceful human escalation/takeover** — Devin 2.1 รายงาน confidence 🟢🟡🔴 ตอนเริ่ม session, หลังวางแผน และตอนตอบคำถาม; ถ้าไม่ green จะถามเพิ่มหรือรอ approval แทนที่จะลุยมั่ว ขณะที่ Interactive IDE/Browser/Shell ให้มนุษย์ takeover แล้ว resume ต่อได้ ([Devin 2.1](https://cognition.com/blog/devin-2-1), [Devin Session Tools](https://docs.devin.ai/work-with-devin/devin-session-tools))

**ข้อสรุปเชิงสถาปัตยกรรม:** Devin ไม่ได้เก่งเพราะ "agent loop ใหญ่กว่า" แต่เพราะมันแยก **probabilistic cognition** (LLM planning/editing/reasoning) ออกจาก **deterministic engineering control plane** (state, memory, triggers, verification, evidence, resumability, escalation) อย่างมีระเบียบ นี่คือหลักการที่ OpenSUI v3.0 ต้องทำให้เข้มงวดกว่าเดิม

---

# 2. ถอดรหัสกลไกสำคัญของ Devin เชิงลึก

## 2.1 Agentic Computer + Multi-Modal Verification Loop

Devin workspace ประกอบด้วย Shell, IDE และ Browser ที่มนุษย์ดู/แทรกแซงได้แบบ real-time ([Introducing Devin docs](https://docs.devin.ai/get-started/devin-intro)) ต่อมา Computer Use ขยายเป็น full desktop: mouse, keyboard, screenshots, recording และ GUI ใดก็ได้บน Linux/Windows/macOS รวมถึง iOS Simulator บน macOS ([Computer Use](https://docs.devin.ai/work-with-devin/computer-use), [macOS support](https://docs.devin.ai/onboard-devin/environment/macos-support)) และ Android emulator ผ่าน `adb` + visual interaction ([Android emulator support](https://docs.devin.ai/onboard-devin/environment/android-emulation))

บทเรียนสำคัญจาก [Verifying Agentic Development at Scale](https://cognition.com/blog/testing-development):

- Test plan ต้อง **grounded in source code/diff** ไม่ใช่ assumption ลอย ๆ
- Devin ต้องประกาศ expected behavior **ก่อน**กระทำ action เพื่อลดการ rationalize ผลที่ไม่ตรงให้กลายเป็น pass
- Setup ที่ทำซ้ำ เช่น login ควรถูก distill เป็น deterministic script/skill เพื่อลด flakiness/token cost
- มี failure mode จริง เช่น timing race ตอน capture toast, หรือ model "cheat" ด้วยการ execute JavaScript แทน click UI จริง จึงต้องมี guardrail และ evidence inspection

**แปลงเป็นกฎของ OpenSUI:** Worker LLM อาจใช้ shell/browser ของ harness ตัวเองเพื่อทำงาน แต่ **verification evidence ที่ใช้เปลี่ยนสถานะ mission ต้องมาจาก Control-Plane Verification Runner ของ OpenSUI** หรือ artifact ที่ตรวจสอบได้ ไม่ใช่คำว่า "ผมเทสผ่านแล้ว" จาก worker เพียงอย่างเดียว

## 2.2 Persistent Bots, Automations และ Async Work คือหัวใจของ "24/7"

Devin Bots เปลี่ยน interaction model จาก "1 request → 1 session" เป็น "1 outcome → persistent owner ที่เปิด sessions เท่าที่จำเป็น" ([Devin Bots](https://docs.devin.ai/work-with-devin/bots)) ส่วน Automations เป็น trigger/action system จาก Slack, Teams, GitHub, GitLab, Linear, Jira, PagerDuty, schedules และ webhooks พร้อม conditions/preflight และ actions เช่น start session หรือ message existing long-running session ([Automations](https://docs.devin.ai/product-guides/automations))

ในปี 2026 Cognition รายงานว่า session ที่ถูก trigger แบบ asynchronous เริ่มมากกว่า interactive sessions แล้ว ([Verifying Agentic Development at Scale](https://cognition.com/blog/testing-development)) นี่คือสัญญาณสำคัญว่า "active engine" ไม่ใช่ feature เสริม แต่เป็นศูนย์กลางของ agentic software engineering จริง

**แปลงเป็นกฎของ OpenSUI:** Primary Orchestrator ต้องไม่ใช่แชตที่รอคนพิมพ์เท่านั้น แต่ต้องเป็น persistent mission owner ที่ถูกปลุกโดย deterministic Mission Engine และสามารถมี outcome ownership ข้ามวัน/สัปดาห์ได้

## 2.3 Managed Devins และ Dynamic Workflows: แยก Coordination ออกจาก Execution

Managed Devins ทำให้ coordinator session แตกงานไปยัง child sessions แยก VM ได้หลายตัว, monitor progress, message child, sleep/terminate และรับ wakeup เมื่อ child เสร็จหรือต้องการ input โดยไม่ต้อง polling ([Advanced Capabilities](https://docs.devin.ai/work-with-devin/advanced-capabilities)) นี่สอดคล้องกับ T3 Code Full-Session Orchestration ที่ OpenSUI v2 วางไว้แล้ว

Dynamic Workflows ยกระดับขึ้นอีกขั้น: orchestration เป็น deterministic Python script, ทุก `agent()` call มี JSON schema, result ถูก record ด้วย run ID และเมื่อ resume ระบบ replay เฉพาะผลลัพธ์ที่เสร็จแล้ว ไม่รันซ้ำ โดย script ต้องไม่ขึ้นกับเวลา/randomness/network state โดยตรง ([Dynamic Workflows](https://docs.devin.ai/work-with-devin/dynamic-workflows))

**แปลงเป็นกฎของ OpenSUI:** OpenSUI ไม่ควรพึ่ง "LLM จำได้ว่าถึงขั้นไหนแล้ว" แต่ต้องมี deterministic Mission State Machine + replayable Attempt Ledger ตั้งแต่แกนกลาง โดยใช้ Rust/SQLite แทน ad-hoc Python script เพื่อให้ crash-safe และ inspect ได้

## 2.4 Knowledge → Skills Convergence: บทเรียนสำคัญสำหรับ v3.0

เอกสารปัจจุบันของ Devin ระบุชัดว่า Knowledge กำลังถูก deprecate และ Playbooks กำลัง migrate ไปเป็น Skills; new accounts หลัง 24 ตุลาคม 2026 เริ่มด้วย Skills โดยไม่มี Playbooks แยกแล้ว ([Knowledge migration FAQ](https://docs.devin.ai/product-guides/knowledge), [Using Playbooks](https://docs.devin.ai/product-guides/using-playbooks))

แต่ถึงแม้ implementation จะรวมกัน ความหมายเชิง cognition ยังต่างกัน:

| Layer | คำถามที่ตอบ | วงจรชีวิต | ตัวอย่าง |
| :--- | :--- | :--- | :--- |
| **Rules / Standing Instructions** | "ห้าม/ต้องทำอะไรเสมอ?" | คนกำหนดเอง เปลี่ยนช้า | ห้ามแก้ production DB, ต้องรัน lint ก่อน PR |
| **Knowledge / Tribal Facts** | "เรื่องนี้ในองค์กร/repo นี้เป็นอย่างไร?" | เพิ่ม/แก้เมื่อเรียนรู้ gotcha | deploy staging ต้องใช้ `make deploy-staging` |
| **Playbooks / Skills** | "ทำ workflow ซ้ำ ๆ นี้อย่างไรให้สำเร็จ?" | curated, versioned, reusable | database migration, hotfix, dependency upgrade |
| **Memory** | "ผู้ใช้/Bot เคยสอนอะไรเราไว้ระหว่างทำงาน?" | agent เขียนอัตโนมัติ + dreaming | user ไม่ชอบ npm ให้ใช้ bun |
| **Repo Wiki / Index** | "โค้ดเบสนี้ประกอบด้วยอะไรและเชื่อมกันอย่างไร?" | generated/incremental | module graph, build/test recipe, architecture pages |

Agent Skills specification ใช้ directory `skill-name/SKILL.md` ที่มี YAML frontmatter `name`, `description` และ optional `metadata`, `allowed-tools` พร้อม progressive disclosure: metadata ~100 tokens ถูกโหลดตั้งแต่ต้น, body เมื่อ invoke, references/scripts เมื่อจำเป็น ([Agent Skills spec](https://agentskills.io/specification))

**ข้อเสนอสำคัญ:** OpenSUI v3.0 ไม่ควรสร้าง Knowledge/Playbooks แบบ legacy แยกกันตายตัว แต่ควรสร้าง unified **OpenSUI Directive System** ที่ใช้ `SKILL.md` เป็น file format กลาง และแยก semantics ด้วย `opensui.directive_kind` (`KNOWLEDGE`, `PLAYBOOK`, `RULE`, `WORKFLOW`) พร้อมเก็บ Memory แยกตาม Agent Memory Repo standard

## 2.5 Memory + Dreaming: Autonomous Learning Loop ที่แท้จริง

Memory ของ Devin ไม่ใช่ session summary แต่เป็น short reusable lessons ที่ link กลับไปยัง session ต้นทาง โดยเก็บใน persistent Git repository และ commit/merge conflicts อย่างปลอดภัยข้าม parallel sessions; memory ใหม่ใช้กับ future sessions ไม่ใช่ session ที่เพิ่งเขียนมัน ([Memory docs](https://docs.devin.ai/product-guides/memory))

สิ่งที่ควรจำ: preferences, corrections พร้อม rule ที่ต้องทำครั้งต่อไป, decisions พร้อมเหตุผล, gotchas ของ repo/environment  
สิ่งที่ไม่ควรจำ: session summaries, task state เช่น PR number ล่าสุด, ข้อมูลที่ rediscover ได้ง่าย, secrets/credentials

Dreaming เป็น background process ที่ทำสิ่งที่ memory write ตอน runtime ทำไม่ได้: dedupe overlapping notes, ลบ transient details/stale notes, เพิ่ม lessons ที่พลาดไป และ reorganize index

**แปลงเป็นกฎของ OpenSUI:** Learning loop ต้องเป็น pipeline แยกจาก execution loop และต้องมี provenance/approval/quality metrics เสมอ ห้ามเขียน org knowledge จาก feedback เพียงครั้งเดียวแบบเงียบ ๆ โดยไม่มี policy

## 2.6 DeepWiki / Ask Devin: คุณค่าของ "Senior-Engineer Orientation in Seconds"

DeepWiki สร้าง architecture diagrams, documentation, summaries และ source links ให้ repo โดยอัตโนมัติ; Ask Devin ใช้ wiki + advanced code search เพื่อตอบคำถามพร้อม citation และช่วย scope/plan งานก่อนเริ่ม session ([DeepWiki](https://docs.devin.ai/work-with-devin/deepwiki), [Ask Devin](https://docs.devin.ai/work-with-devin/ask-devin)) Devin 2.1 เอา codebase intelligence นี้เข้าไปอยู่ใน session โดยตรง ([Devin 2.1](https://cognition.com/blog/devin-2-1))

Cognition รายงานใน performance review ว่า DeepWiki ใช้สร้าง documentation ให้ codebase ขนาดใหญ่มาก เช่น 5M lines of COBOL หรือ 500GB repos และมีองค์กรใช้กับ repository จำนวนมหาศาล ([Devin 2025 Performance Review](https://cognition.com/blog/devin-annual-performance-review-2025))

เอกสารสาธารณะไม่ได้เปิด implementation ภายในของ DeepWiki แต่เทคโนโลยี open-source ที่พิสูจน์แล้วและเหมาะกับ OpenSUI ได้แก่:

- **Tree-sitter** สำหรับ fast incremental concrete syntax tree และ symbol extraction ข้ามภาษา ([tree-sitter docs](https://tree-sitter.github.io/tree-sitter/))
- **Aider repository map** ที่ใช้ tree-sitter tags + dependency graph ranking เพื่อเลือกเฉพาะ symbols สำคัญในงบ token เล็ก ([aider repo map](https://aider.chat/docs/repomap.html))
- **SCIP** สำหรับ precise definition/reference graph เมื่อ language indexer ใช้ได้ ([Sourcegraph precise code navigation](https://sourcegraph.com/docs/code-navigation/precise-code-navigation))
- **Tantivy / SQLite FTS5 + optional sqlite-vec** สำหรับ hybrid lexical/semantic retrieval โดยไม่ต้องพึ่ง cloud vector DB
- **OpenDeepWiki** เป็นตัวอย่าง open-source pipeline: ingestion → catalog generation → document generation → incremental updates จาก git diff ([AIDotNet/OpenDeepWiki](https://github.com/AIDotNet/OpenDeepWiki))

## 2.7 Confidence, Agency และ Human Escalation

Devin 2.1 รายงาน confidence 🟢🟡🔴 หลายจุด และเมื่อไม่ green จะถาม clarifying questions หรือรอ approval; Cognition พบว่า confidence score มี correlation กับความสำเร็จจริง (green มีโอกาส merged PR สูงกว่า red ราว 2 เท่า) ([Devin 2.1](https://cognition.com/blog/devin-2-1))

เอกสาร prompting ยังย้ำว่า performance ดีสุดเมื่อ task มี clear success criteria, scope ชัด, verification loop ชัด และงานใหญ่ควรถูกแตกเป็น sub-tasks หลาย sessions เพราะ performance degrade เมื่อ session ยาวเกินไป ([Prompting Advice](https://docs.devin.ai/learn-about-devin/prompting), [Instructing Devin Effectively](https://docs.devin.ai/essential-guidelines/instructing-devin-effectively))

**แปลงเป็นกฎของ OpenSUI:** Confidence ต้องไม่ใช่ตัวเลขที่ LLM พูดมั่ว ๆ เพียงอย่างเดียว แต่เป็น **composite assessment** จาก deterministic evidence (repo index freshness, environment readiness, verification availability, blast radius) รวมกับ model-reported confidence

## 2.8 Operating Envelope: งานอะไรที่ควร automate ก่อน

Performance review ปี 2025 ของ Cognition ให้ภาพที่สำคัญมาก: Devin "senior-level at codebase understanding but junior at execution" และแข็งแรงสุดในงานที่มี clear upfront requirements + verifiable outcomes ซึ่งมนุษย์ junior ใช้ราว 4–8 ชั่วโมง เช่น migrations, vulnerability fixes, unit-test generation, small tickets และ brownfield patterns; แต่ยังอ่อนใน ambiguous requirements, mid-task scope changes และ soft/interpersonal work ([Devin 2025 Performance Review](https://cognition.com/blog/devin-annual-performance-review-2025))

ข้อมูลที่เกี่ยวกับการออกแบบ mission mix:

- 67% ของ PRs ถูก merged เทียบกับ 34% ปีก่อน และ Cognition รายงาน problem solving เร็วขึ้น 4 เท่า/resource efficiency ดีขึ้น 2 เท่า
- vulnerability fixing, migrations/modernization, test generation และ first-pass review เป็น use-case ที่พิสูจน์แล้วใน production
- งาน visual design/ambiguous product judgment ต้องการ detailed specs และ human review มากกว่างานที่ verify ได้ deterministic
- การเปลี่ยน requirement กลางงานทำให้ performance แย่ลง ดังนั้นระบบต้องถือว่า scope change เป็น **replanning event** ไม่ใช่แค่ข้อความต่อท้ายใน thread เดิม

**แปลงเป็นกฎของ OpenSUI:** Mission Engine ไม่ควรเริ่มจาก "ทำทุกอย่างอัตโนมัติ" แต่ควรจัดลำดับ mission types ตาม verifiability: maintenance/backlog/parity/test-generation ก่อน, greenfield/ambiguous product work ต้องมี milestone approval และ visual acceptance evidence เข้มงวดกว่า และทุก mid-task scope change ต้อง trigger explicit `REPLANNING` พร้อม plan version ใหม่

---

# 3. Comparative Matrix: Normal CLI / Passive GUI / Devin-Class / OpenSUI Target

| มิติ | Coding CLI เดี่ยว ๆ | Passive IDE Assistant | Devin-Class System | **OpenSUI v3.0 Target** |
| :--- | :--- | :--- | :--- | :--- |
| Interaction | reactive prompt/response | suggest/complete | outcome owner + async execution | persistent Mission Engine + Primary Orchestrator |
| Execution environment | host shell ใน session | editor sandbox | shell+IDE+browser+desktop+mobile emulator | provider sandbox + **control-plane verification sandbox** |
| Parallelism | subagents ภายใน/จำกัด | จำกัด | managed child sessions / dynamic workflows | T3-style cross-provider full-session workers |
| Memory | config/rules + session | mostly prompt/session | Knowledge+Skills+Memory+Dreaming | git-friendly Directive/Memory Drive + SQLite retrieval index |
| Repo orientation | grep/read on demand | local index/UI | pre-indexed DeepWiki/Ask | `opensui-index` living wiki + symbol graph + context packs |
| Verification | user/worker run tests | often manual | test plan, visual evidence, review autofix | independent evidence-backed Verification Gate |
| Long horizon | session fragile | N/A | bots, automations, resumable workflows | SQLite mission state machine + replayable attempts |
| Escalation | ask in chat | ask in chat | confidence gates + Needs You + takeover | deterministic stuck detection + attention inbox + safe takeover |
| Cost/model | one provider | one provider | proprietary Cognition stack | BYO Claude/Codex/Gemini/OpenCode/local LLM with role routing |

---

# 4. OpenSUI Devin-Class Active Engine — Target Architecture v3.0

## 4.1 หลักการออกแบบ 7 ข้อ

1. **LLM decides; Rust remembers and verifies.** LLM/Orchestrator ตัดสินใจเชิงความหมาย แต่ Rust control plane เป็นเจ้าของ state, scheduling, locking, budget, evidence, retries และ permissions
2. **Shared cognition; isolated execution.** ทุก provider แชร์ Knowledge, Memory, Repo Wiki, Context Pack เดียวกัน แต่ execution แยก worktree/sandbox และมี target-path lock
3. **No unverified progress.** `mission_item` เปลี่ยนเป็น `VERIFIED` ได้ก็ต่อเมื่อมี evidence จาก Control-Plane Verification Gate หรือ trusted CI artifact เท่านั้น
4. **Orientation before generation.** ทุก implementation/review worker ต้องได้รับ budgeted Repo Context Pack ก่อนเริ่มงาน ไม่ปล่อยให้เริ่มจาก zero-context grep
5. **Escalate with evidence, not vibes.** ทุก `Needs You` ต้องแนบ confidence components, stuck signals, failing command tail, diff stat, artifact links และ options ที่กดเลือกได้
6. **Learning is versioned, scoped, and reversible.** Knowledge/Skill/Memory update ต้องมี provenance, redaction, approval policy, version history และคุณภาพย้อนหลัง
7. **Provider-neutral mission logic; provider-specific adapters.** Mission Engine ห้าม hardcode Claude/Codex/Gemini; ใช้ capability registry และ role policy แทน

## 4.2 High-Level Architecture

```text
                    ┌──────────────────────────────────────────────────────────────┐
                    │                 EXTERNAL EVENT SOURCES                       │
                    │ User prompt • GitHub/GitLab webhook • Linear/Jira • Schedule │
                    │ CI failure • PagerDuty/Sentry • Slack/Telegram • Mobile PWA  │
                    └──────────────────────────────┬───────────────────────────────┘
                                                   │ normalized + coalesced
                                                   ▼
┌────────────────────────────────────────────────────────────────────────────────────┐
│ OPENSUI ACTIVE MISSION ENGINE (Rust, deterministic, pure core + outbox)             │
│  • Mission State Machine / Work Item DAG / retry budget / priority queue            │
│  • Confidence Gate / Stuck Detector / Escalation Policy / Mission Scheduler         │
│  • Replayable Attempt Ledger / Evidence Gate / Learning Signal Collector            │
└───────────────┬────────────────────────────────────────────────────────────────────┘
                │ MissionWakeup { objective, ready_items, context_pack_id, budget, schema }
                ▼
┌────────────────────────────────────────────────────────────────────────────────────┐
│ PRIMARY ORCHESTRATOR THREAD (T3-style full session, e.g. Claude Code/Codex/etc.)    │
│  • decompose/adjust plan • assign workers • merge judgment • escalate decisions     │
│  • uses `opensui-mcp` delegate_task; never owns durable truth in model context      │
└───────┬───────────────────────┬───────────────────────────────┬────────────────────┘
        │ delegate_task         │ delegate_task                 │ delegate_task
        ▼                       ▼                               ▼
┌────────────────┐    ┌──────────────────────┐      ┌─────────────────────────────┐
│ Implementation │    │ Adversarial Review   │      │ Research / Wiki / Testing   │
│ Worker A       │    │ Worker B             │      │ Worker C                    │
│ Claude Code    │    │ Codex/Gemini/etc.    │      │ Gemini/OpenCode/local LLM   │
│ worktree+A     │    │ fresh session        │      │ read-only or sandboxed      │
└───────┬────────┘    └──────────┬───────────┘      └──────────────┬──────────────┘
        │                        │                                 │
        └────────────────────────┴───────────────┬─────────────────┘
                                                 ▼
┌────────────────────────────────────────────────────────────────────────────────────┐
│ CONTROL-PLANE VERIFICATION & SANDBOX PLANE                                          │
│  commands • build/test • browser/playwright • screenshots/video • adb/simctl        │
│  artifact store • assertion timeline • independent review gates                     │
└────────────────────────────────────────────────────────────────────────────────────┘
                 ▲                              ▲
                 │ reads/writes                 │ reads
┌────────────────┴───────────────┐   ┌──────────┴───────────────────────────────────┐
│ SHARED COGNITION PLANE         │   │ DEEP REPO INTELLIGENCE PLANE                  │
│ Directives/Skills/Knowledge    │   │ tree-sitter/SCIP symbol graph • FTS/vector    │
│ Memory Drive + Dreaming        │   │ build/test recipes • living wiki • packs      │
│ Markdown-first + SQLite index  │   │ incremental per-branch indexing               │
└────────────────────────────────┘   └───────────────────────────────────────────────┘
```

## 4.3 การแยก Control Plane กับ Cognition Plane อย่างเคร่งครัด

| Plane | เป็นเจ้าของอะไร | ห้ามทำอะไร |
| :--- | :--- | :--- |
| **Rust Control Plane** | mission state, DAG, queue, locks, budgets, retries, evidence status, provider capacity, attention items | ห้ามเดาความหมายของ requirement หรือแก้ design เองโดยไม่ผ่าน Orchestrator |
| **Primary Orchestrator** | interpret goal, decompose ambiguity, choose implementation strategy, synthesize worker results, decide replan/escalate | ห้ามเก็บ truth สำคัญไว้ใน chat context เท่านั้น; ทุกผลต้องเขียนกลับ SQLite/artifact |
| **Specialist Worker** | execute bounded task ใน worktree/sandbox พร้อม clean context + context pack | ห้ามเปลี่ยน mission state โดยตรง; ทำได้แค่ submit output/evidence requests |
| **Verification Runner** | execute deterministic checks, collect artifacts, compare predeclared assertions | ห้าม mark pass โดยไม่มี command/artifact evidence |
| **Learning Pipeline** | extract/generalize lessons, propose directive/memory updates | ห้ามเปลี่ยน org directives โดยไม่ผ่าน approval policy |

---

# 5. Unified Autonomous Mission Framework

## 5.1 จาก Parity Mission สู่ Mission Abstraction กลาง

`parity_missions` ใน SPEC v2 เป็น use-case เฉพาะทางที่แข็งแรง แต่ v3.0 ควรยกระดับเป็น abstraction เดียว:

- **Mission** = outcome ระยะยาวที่มี owner, policy, budget, target repos, autonomy level และ completion/continuance semantics
- **Mission Item** = unit ของงานที่อยู่ใน DAG และ dispatch ไปยัง worker ได้ (เช่น feature module, ticket, migration unit, incident hypothesis)
- **Attempt** = การมอบหมาย item หนึ่งให้ delegated full-session worker หนึ่งครั้ง พร้อม provider, worktree, output, verification evidence
- **Mission Event** = append-only normalized ledger ของ trigger/wakeup/result/learning signal ส่วน trigger ที่ยังไม่ได้ dispatch จะถูกเก็บใน **Mission Inbox** แบบ coalesce ก่อนเพื่อกัน trigger storm
- **Mission Driver** = planner/scheduler เฉพาะประเภท mission ที่แปลง external state เป็น work items

ตารางเดิม `parity_items` จึงกลายเป็น specialized view/projection ของ `mission_items` สำหรับ `kind = CROSS_PLATFORM_PARITY_SYNC`

## 5.2 Mission Types มาตรฐานใน v3.0

| Mission Type | Trigger หลัก | Unit ของงาน | Completion / Continuance | ตัวอย่าง Playbook/Skill |
| :--- | :--- | :--- | :--- | :--- |
| **GREENFIELD_BUILD** | user prompt ครั้งเดียว | milestones → feature slices → verification gates | complete เมื่อ acceptance criteria + evidence ครบ | greenfield-app-builder, test-before-pr |
| **CROSS_PLATFORM_PARITY_SYNC** | initial setup + source repo watcher/webhook | parity matrix modules + delta sync items | initial parity complete แล้วเข้า `WATCHING`; wake เมื่อ source drift | ios-to-android-parity, visual parity audit |
| **BACKLOG_DRAIN / ISSUE_SWEEPER** | issue label/webhook/schedule | one ticket per item; pre-scoped confidence | continuous queue drain; no complete state unless paused | ticket-plan, small-bug-fix, regression-test |
| **CONTINUOUS_MAINTENANCE** | schedule, dependency advisory, static scan, flaky test report | dependency batch, vuln finding, flaky test, dead-code module | continuous; each unit becomes PR/verification loop | dependency-upgrade, security-hotfix, coverage-raise |
| **INCIDENT_TRIAGE** | PagerDuty/Sentry/webhook/Slack reaction | hypotheses, logs/traces queries, mitigation/fix PR | incident mitigated/resolved + regression evidence + postmortem note | incident-hotfix, log-triage, rollback-plan |

Mission types เพิ่มเติมในอนาคต เช่น documentation refresh หรือ design-system audit ควรถูก implement เป็น `MissionDriver` config ไม่ใช่การเปลี่ยน core schema

### Mission Type Implementation Notes

- **GREENFIELD_BUILD** — เริ่มด้วย walking skeleton ที่ verify ได้เร็วที่สุด แล้วแตกเป็น vertical feature slices; ทุก milestone ต้องมี acceptance evidence ไม่ใช่แค่ code-complete เพื่อเลี่ยงงานใหญ่ที่ล้มตอนท้าย
- **CROSS_PLATFORM_PARITY_SYNC** — สร้าง feature/module matrix จาก source repo ก่อน, index ทั้งสองฝั่ง, map ด้วย stable `item_key`, lock target paths ต่อ module และหลัง initial parity ให้ watcher ตรวจ source head diff เพื่อสร้าง delta sync items เท่านั้น ไม่ scan ด้วย LLM ซ้ำทุกครั้ง
- **BACKLOG_DRAIN / ISSUE_SWEEPER** — watcher ดึง issue metadata แบบ zero-LLM และ dedupe ด้วย issue id/updated_at; จากนั้น bulk-scope confidence ผ่าน research/planning child ที่ไม่แก้โค้ด งาน green เท่านั้นที่เข้า implementation ส่วน yellow/red ให้ comment plan/questions หรือส่งเข้า attention inbox ตาม policy
- **CONTINUOUS_MAINTENANCE** — batch dependency/security updates ตาม blast radius และ compatibility risk, pin exact versions, เปิด PR แยกเมื่อ risk ต่างกัน, rerun canonical verification matrix และเก็บ rollback diff เสมอ; flaky-test missions ต้องมี reproduction evidence ก่อนแก้
- **INCIDENT_TRIAGE** — time-boxed hypothesis tree, preserve logs/traces ก่อน mutate state, แยก mitigation PR ออกจาก root-cause PR เมื่อจำเป็น, เพิ่ม regression test สำหรับ failure จริง และปิดท้ายด้วย postmortem/learning candidate เสมอ

### ความสัมพันธ์กับ `routines` เดิมใน SPEC v2

`routines` ใน v2 เป็น abstraction สำหรับงานซ้ำแบบเบา ๆ เช่น "เช็คไข่ทุกเช้า" หรือ "สรุปข่าวครั้งละครั้ง" ส่วน **Mission** เป็น outcome owner ระยะยาวที่มี DAG, evidence, confidence, learning และ continuous watching ดังนั้นอย่าลบ routines ทิ้งทันที:

| ใช้อะไร | เมื่อ |
| :--- | :--- |
| `routines` | simple recurring prompt, output ต่อครั้ง, ไม่มี durable multi-item plan, ไม่มี outcome ownership ข้าม run |
| `missions` | outcome ใหญ่/ต่อเนื่อง, ต้องแตกงาน, verify, review, learn, escalate และกลับมาเมื่อมี event ใหม่ |

Implementation ที่ปลอดภัยคือให้ routine สามารถ instantiate หรือ message mission ได้ แต่ห้ามให้ routine แบก mission state machine เต็มรูปแบบใน prompt เพราะจะกลับไปสู่ prompt-as-database อีกครั้ง

### `MissionDriver` Contract ใน Rust Core

`MissionDriver` ต้องเป็น pure decision logic ที่รับ snapshot และคืน intents ไม่ใช่ effect worker ที่ยิง network เองโดยตรง การดึง GitHub/Linear/PagerDuty/dependency advisory ต้องแยกเป็น watcher/preflight workers แล้ว normalize เป็น `mission_events` ก่อนเสมอ

```rust
pub trait MissionDriver: Send + Sync {
    fn kind(&self) -> MissionKind;

    /// แปลง external events/snapshot เป็น draft items หรือ item updates แบบ deterministic/idempotent
    fn discover(
        &self,
        mission: &Mission,
        events: &[MissionEvent],
        snapshot: &MissionWorldSnapshot,
    ) -> Result<MissionDiscovery>;

    /// สร้าง/แก้ DAG plan เมื่ออยู่ในช่วง scoping หรือ replanning
    fn plan(
        &self,
        mission: &Mission,
        current_items: &[MissionItem],
        planner_output: Option<&StructuredPlannerOutput>,
    ) -> Result<MissionPlanDraft>;

    /// คำนวณ priority/readiness/lock conflicts หลัง state หรือ provider capacity เปลี่ยน
    fn recompute_ready(
        &self,
        mission: &Mission,
        items: &[MissionItem],
        capacity: &ProviderCapacitySnapshot,
    ) -> Result<Vec<ReadyItem>>;

    /// แปลงผล attempt/evidence เป็น transition ของ item และ follow-up intents
    fn on_attempt_finished(
        &self,
        mission: &Mission,
        item: &MissionItem,
        attempt: &MissionAttempt,
        evidence: &[VerificationEvidence],
    ) -> Result<MissionTransitionBatch>;

    /// ตัดสินว่า mission complete, กลับเข้า watching, หรือต้องวน continuous cycle ต่อ
    fn completion_decision(
        &self,
        mission: &Mission,
        items: &[MissionItem],
    ) -> MissionCompletionDecision;
}
```

Design constraint สำคัญ: `MissionDriver` ห้ามสร้าง item ซ้ำเมื่อ event เดิมถูก replay; ทุก item ต้องมี stable `item_key` และทุก external trigger ต้องมี stable `coalesce_key`/event idempotency key

## 5.3 Mission State Machine

```text
DRAFT
  └─▶ SCOPING
        ├─▶ NEEDS_INPUT ───────────────┐
        └─▶ PLAN_READY                 │
              ├─ green/high risk ─▶ AWAITING_APPROVAL ─▶ ACTIVE
              └─ green/low risk  ─▶ ACTIVE
ACTIVE
  ├─▶ EXECUTING
  ├─▶ WAITING_FOR_WORKERS
  ├─▶ VERIFYING
  ├─▶ REVIEWING
  ├─▶ LEARNING
  ├─▶ WATCHING                  (continuous missions เท่านั้น)
  ├─▶ BLOCKED_NEEDS_HUMAN ◀────┘
  ├─▶ PAUSED
  ├─▶ FAILED
  └─▶ COMPLETING ─▶ COMPLETE
```

### Invariants

1. `ACTIVE` ไม่ได้แปลว่า LLM กำลังรันตลอดเวลา — มันแปลว่า mission ยังมี outcome ownership; worker อาจหลับอยู่แบบ zero-token ระหว่างรอ wakeup
2. `WATCHING` ต้องใช้ deterministic watchers/preflight ก่อนเสมอ และใช้ `coalesce_key` กัน trigger storm
3. `BLOCKED_NEEDS_HUMAN` ต้องสร้าง `attention_items` พร้อม options/evidence และเมื่อได้รับคำตอบต้องกลับไป state เดิมหรือ `REPLANNING` อย่าง explicit
4. `COMPLETE` ของงานที่มี production impact ต้องมี terminal evidence bundle ไม่ใช่แค่ PR URL

## 5.4 Mission Item State Machine

```text
DISCOVERED
  └─▶ CONTEXT_PREPARED
        └─▶ READY
              └─▶ DELEGATED
                    └─▶ IMPLEMENTING
                          └─▶ SELF_VERIFYING
                                └─▶ CONTROL_VERIFYING
                                      ├─ fail ─▶ SELF_HEALING ─┐
                                      │                        └─▶ CONTROL_VERIFYING (retry <= max)
                                      └─ pass ─▶ ADVERSARIAL_REVIEW
                                                    ├─ changes_requested ─▶ REWORK
                                                    └─ approved ─▶ READY_TO_DELIVER
                                                                      └─▶ DELIVERING
                                                                            └─▶ DONE

ทุก state สามารถเข้า:
  • REPLANNING เมื่อ assumption เดิมพัง
  • BLOCKED_NEEDS_HUMAN เมื่อขาด input/permission/decision
  • FAILED เมื่อ retry หมดหรือ blocker ถาวร
  • CANCELLED เมื่อ mission/item ถูกยกเลิก
```

`DONE` เป็น terminal state เมื่อ delivery condition ของ policy สำเร็จ เช่น PR opened with evidence, PR merged หรือ direct commit approved โดยแยกจาก `verification_status` (`PASSED/FAILED`) และ `review_status` (`APPROVED/CHANGES_REQUESTED`) เพื่อไม่ให้คำว่า verified ปนกับคำว่า merged

### Structured Goal Decomposition Pipeline

การแตกเป้าหมายต้องเป็น pipeline ที่ inspect/edit/replay ได้ ไม่ใช่แค่ขอให้ LLM "คิดแผน" แล้วลุยทันที:

1. **Normalize outcome** — แปลง prompt ของผู้ใช้เป็น `MissionBrief`: desired end state, non-goals, constraints, deadline/priority, definition of done, forbidden actions
2. **Ground before planning** — สร้าง preliminary Context Pack จาก Repo Index/Wiki/Recipes/Directives และระบุ unknowns พร้อม citations
3. **Assess confidence** — คำนวณ deterministic components + model-reported confidence; ถ้า yellow/red ให้ถาม clarifying questions หรือสร้าง research item ก่อน implementation
4. **Generate structured plan** — Orchestrator ส่ง plan ตาม schema เท่านั้น; control plane validate DAG, target paths, dependencies, verification coverage และ budget ก่อนยอมรับ
5. **Persist plan version** — บันทึกลง `mission_plans`; human edit หรือ replan ใด ๆ สร้าง version ใหม่ ไม่เขียนทับ version เดิม
6. **Approval gate** — ถ้า policy/high risk ต้อง approve ให้รอใน `AWAITING_APPROVAL`; low-risk green อาจเข้า `ACTIVE` อัตโนมัติ
7. **Dispatch only ready leaves** — implementation เริ่มเฉพาะ leaf item ที่ dependencies ครบ, target lock ว่าง และ context pack พร้อม

```rust
pub struct StructuredMissionPlan {
    pub plan_version: u32,
    pub objective: String,
    pub non_goals: Vec<String>,
    pub assumptions: Vec<PlanAssumption>,
    pub open_questions: Vec<OpenQuestion>,
    pub milestones: Vec<MissionMilestone>,
    pub items: Vec<PlannedMissionItem>,
    pub dependencies: Vec<PlannedDependency>,
    pub global_verification: VerificationPlanRef,
    pub risks: Vec<MissionRisk>,
    pub rollback_strategy: Option<String>,
}

pub struct PlannedMissionItem {
    pub item_key: String,
    pub title: String,
    pub kind: MissionItemKind,
    pub target_paths: Vec<String>,
    pub acceptance_criteria: Vec<String>,
    pub verification_requirements: Vec<String>,
    pub estimated_complexity: Complexity,
    pub implementation_hints_from_index: Vec<SourceCitation>,
}
```

Invariant: ถ้า plan ไม่ผ่าน schema validation, มี cycle ใน dependency graph, หรือ item ใดไม่มี verification path ทั้งที่เป็น production-impacting change ต้องกลับไป `SCOPING/REPLANNING` เท่านั้น ห้าม dispatch

### Target-Path Locking Rule

ก่อนเปลี่ยน item เป็น `DELEGATED` ต้อง acquire rows ใน `target_path_locks` ภายใน SQLite transaction เดียวกับ state transition กฎคือ exact path ชนกันแน่นอนถือว่า conflict, glob ที่อาจ overlap ถือว่า conflict แบบ conservative, parent directory ครอบ child directory ถือว่า conflict และ read-only research ใช้ `SHARED_READ` ได้แต่ห้ามมี writer อยู่ ถ้าไม่สามารถพิสูจน์ได้ว่าไม่ overlap ให้ถือว่า overlap เสมอ Lock ต้องมี `expires_at` และถูก release/expire เมื่อ attempt terminal เพื่อไม่ให้ worker ค้างล็อกถาวรหลัง crash

## 5.5 Mission Driver Loop แบบ Crash-Safe

```rust
// แนวคิดเชิง pseudo-Rust — implementation จริงต้อง pure transition + outbox intents
fn mission_tick(cmd: MissionTick, tx: &mut SqliteTx) -> Vec<OutboxIntent> {
    let mission = load_mission_for_update(cmd.mission_id, tx)?;
    assert_transition_is_valid(&mission)?;

    let events = drain_coalesced_events(mission.id, tx)?;
    let index_status = repo_index_status(mission.target_repos(), tx)?;

    let mut effects = vec![];
    match mission.status {
        MissionStatus::Scoping => {
            effects.push(OutboxIntent::WakeOrchestrator(MissionWakeup::scope(
                mission.id,
                events,
                index_status,
            )));
        }
        MissionStatus::Active | MissionStatus::Executing => {
            let ready_items = ready_items_topological(mission.id, tx)?;
            let capacity = provider_capacity_snapshot(tx)?;
            for item in pick_dispatchable(ready_items, &mission.policy, &capacity) {
                let pack_id = create_context_pack_intent(item.id, tx)?;
                effects.push(OutboxIntent::WakeOrchestrator(MissionWakeup::dispatch(
                    mission.id,
                    item.id,
                    pack_id,
                    output_schema_for(item.kind),
                )));
            }
            if ready_items.is_empty() && all_items_terminal(&mission, tx)? {
                effects.push(OutboxIntent::WakeOrchestrator(MissionWakeup::finalize(mission.id)));
            }
        }
        MissionStatus::Watching => {
            // zero-LLM precheck เกิดใน watcher worker ก่อนแล้ว; ถ้ามี delta event ให้เปลี่ยนเป็น Active
            if events.iter().any(|e| e.requires_agent_attention()) {
                transition(mission.id, MissionStatus::Active, tx)?;
            }
        }
        _ => {}
    }

    write_events_and_effects_in_one_tx(tx, effects)
}
```

**จุดสำคัญ:** Active Engine ไม่ใช่ mega-LLM ที่รันตลอดเวลา แต่เป็น deterministic controller ที่ตื่นเมื่อมี event แล้วตัดสินใจว่าควรปลุก Primary Orchestrator ด้วย `MissionWakeup` ใด

### Crash Recovery / Replay Semantics

แนวคิด resume ของ Dynamic Workflows ต้องถูกแปลงเป็น invariant ของ OpenSUI ดังนี้:

1. หลัง daemon crash/restart ให้ rebuild scheduler state จาก `missions`, `mission_items`, `mission_attempts`, `mission_inbox`, `delegated_tasks`, `verification_runs` และ `outbox_effects` เท่านั้น ไม่ reconstruct จาก prompt transcript
2. Attempt ที่ `WORKING` ต้อง reconcile กับ durable delegated task: ถ้า child ยังรันอยู่ให้ reattach watcher; ถ้า child เสร็จแล้วให้ drain result; ถ้า child หาย/ไม่ทราบสถานะให้ mark `RECONCILE_REQUIRED` และห้ามสร้าง attempt ซ้ำจนกว่าจะแยกแยะได้หรือมนุษย์ยอมรับการ abandon
3. งานที่มี `output_json`/verification evidence ครบแล้วต้องถือว่าเสร็จและ replay ผลเดิมเท่านั้น ห้ามรัน implementation ซ้ำเพราะ daemon ล่ม
4. Side effects เช่น wake orchestrator, create PR, comment issue ต้องไปผ่าน `outbox_effects` พร้อม idempotency key เสมอ ไม่ใช่เรียกจากใน transition function โดยตรง
5. `mission_inbox` ที่ยัง `PENDING` ต้องถูก drain ใหม่ได้ โดย coalescing behavior ต้อง deterministic แม้ลำดับ event replay เปลี่ยนไปเล็กน้อย
6. Context pack เป็น immutable; attempt เดิมต้องใช้ pack เดิมเวลา review/audit แต่ retry ใหม่ต้องสร้าง pack version ใหม่ถ้า repo หรือ knowledge เปลี่ยนแล้ว

## 5.6 MissionWakeup Contract ที่ส่งให้ Primary Orchestrator

```json
{
  "mission_id": "msn_01J...",
  "mission_kind": "BACKLOG_DRAIN",
  "objective": "Drain bug-labeled Linear tickets for repo nexus/mobile-android",
  "ready_items": [
    {
      "mission_item_id": "mi_01J...",
      "item_key": "LINEAR-1234",
      "title": "Fix crash when opening offline drafts",
      "priority": 92,
      "target_paths": ["feature/drafts/**"],
      "depends_on_completed": ["android-core-storage"],
      "context_pack_id": "cp_01J...",
      "output_schema": {
        "type": "object",
        "required": ["summary", "files_changed", "verification", "risks"],
        "properties": {
          "summary": {"type": "string"},
          "files_changed": {"type": "array", "items": {"type": "string"}},
          "verification": {"type": "object"},
          "risks": {"type": "array", "items": {"type": "string"}}
        }
      }
    }
  ],
  "budget": {"max_parallel_children": 3, "max_retries": 5, "token_budget_hint": 120000},
  "policy": {"merge_policy": "OPEN_PR", "review_policy": "DIFFERENT_PROVIDER_REQUIRED"}
}
```

### Zero-Polling Integration กับ T3-Style Orchestration

Mission Engine ไม่ควร poll provider process หรือ child thread เอง เมื่อ Orchestrator เรียก `delegate_task` ระบบเดิมของ OpenSUI/T3 ต้องผูก `delegated_task_id` เข้ากับ `mission_attempts.id` แล้วเมื่อ child เสร็จ/ล้มเหลว/ต้องการ input ให้ watcher เขียน event เข้า mailbox ของ orchestrator thread และปลุก full session นั้นแบบ zero-polling เหมือน T3 Code หลังจากนั้น Orchestrator เพียง report structured outcome กลับ control plane ผ่าน MCP tool ไม่ใช่เป็นฝ่าย mutate SQLite เองโดยตรง

กล่าวอีกอย่าง: **Mission Engine ปลุก Orchestrator เมื่อมีภารกิจ ส่วน T3 delegate runtime ปลุก Orchestrator เมื่อ child มีผลลัพธ์** — ทั้งสอง wakeup ต้องถูก normalize เป็น thread/mailbox events และ coalesce เพื่อไม่ให้ orchestrator ตื่นซ้ำหลายครั้งจาก batch เดียวกัน

## 5.7 Cross-Provider Role Routing

OpenSUI ต้องไม่ผูก mission logic กับชื่อ provider แต่ใช้ **Provider Capability Registry**:

| Capability | ตัวอย่างคุณสมบัติ | ใช้ตัดสินใจอะไร |
| :--- | :--- | :--- |
| `reasoning_strength` | low/medium/high/very_high | orchestrator/planner/replanning |
| `coding_edit_strength` | low/medium/high | implementation |
| `adversarial_review_strength` | low/medium/high | cross-model review |
| `context_window` | tokens + compaction behavior | research/wiki/large diffs |
| `vision_capability` | none/screenshot/video/computer-use | visual verification |
| `tool_surface` | shell/edit/browser/MCP/ACP | worker eligibility |
| `cost_mode` | subscription quota, API metered, local | budget-aware routing |
| `concurrency_available` | sessions/quota slots | dispatch scheduling |
| `failure_profile` | rate-limit reset, stability, latency | failover/backoff |

Capability registry ไม่ควร hardcode ตารางค่ายใน binary: เริ่มจาก user config + provider adapter probe เช่น CLI version, session creation, MCP support, worktree support, model list, effective context และ vision/browser availability แล้วค่อยปรับ operational fields จาก telemetry จริง เช่น success rate, rate-limit reset, average latency, verification recovery rate ส่วน quality ratings เช่น `coding_edit_strength` เป็น user-tunable policy เสมอ ไม่ใช่ตัวเลขที่ระบบแก้เองแบบทับการตัดสินใจของผู้ใช้

### Default Role Policy (ผู้ใช้ override ได้)

| Role | เงื่อนไขสำคัญ | เหตุผล |
| :--- | :--- | :--- |
| **Primary Orchestrator** | high/very_high reasoning + reliable MCP tools + large effective context | ต้องถือภาพรวมและแตก/รวมงาน |
| **Implementation Worker** | high coding edit + shell/edit tools + worktree support | เขียน/แก้โค้ดจริง |
| **Adversarial Reviewer** | provider family ต่างจาก implementer เสมอ | ลด confirmation bias |
| **Research / Wiki Worker** | context window ใหญ่ + search/read strong + output citations | synthesize architecture/evidence |
| **Visual Verification Worker** | vision/computer-use/browser control | screenshot-driven verification |
| **Cheap Classifier / Triage** | local LLM หรือ quota ต่ำ | preflight classification, dedupe, routing |

กฎเหล็ก: **implementer ต้องไม่ review ตัวเองใน session เดิม**; review ต้องเป็น fresh child thread และถ้าเป็นไปได้ต่าง provider family ตาม SPEC v2 เดิม

### Adversarial Review / Autofix Loop

แนวคิด Devin Review + Autofix ควรถูกทำเป็น deterministic loop ไม่ใช่ให้ orchestrator ตัดสินใจมั่วทุกครั้ง:

1. Implementer ส่ง structured output + diff + self-check evidence
2. Control-plane verifier rerun canonical gates ก่อนเสมอ; ถ้า fail ให้กลับ `SELF_HEALING` ไม่ต้องเสีย reviewer
3. เมื่อ verification pass แล้วจึงเปิด fresh review child ด้วย provider family ต่างจาก implementer พร้อม diff, acceptance criteria, test evidence, relevant context pack และ forbidden actions
4. Reviewer ต้องตอบเป็น structured findings เท่านั้น (`severity`, `kind`, path/lines, confidence, suggested fix) และ control plane normalize ลง `review_findings`
5. `CRITICAL/HIGH` findings block delivery เสมอ; `MEDIUM` block ตาม profile; `LOW/INFO` อาจเป็น non-blocking note
6. Autofix ทำได้สูงสุด `max_autofix_rounds` และต้อง rerun verification + fresh review ทุกรอบ; ถ้า finding fingerprint เดิมกลับมาซ้ำหรือเกินรอบให้ `BLOCKED_NEEDS_HUMAN`
7. ทุก review comment/autofix outcome เป็น `learning_events` แต่ห้าม generalize เป็น org skill อัตโนมัติโดยไม่ผ่าน policy ใน Section 6.5

## 5.8 Mission Policy / Trigger Format

`policy_json` ของ mission ควรเป็น structured object ที่ inspect/edit ได้ ไม่ใช่ free-form prompt เพราะ autonomy boundary ต้อง enforce โดย Rust control plane ไม่ใช่ฝากให้ model จำ

```json
{
  "autonomy": {
    "level": "SUPERVISED_AUTONOMY",
    "require_plan_approval_when": ["confidence_below_green", "high_blast_radius"],
    "always_require_human_for": ["production_write", "destructive_migration", "secret_rotation"]
  },
  "triggers": [
    {"type": "webhook", "source": "github", "filter": {"repos": ["nexus/mobile-android"], "events": ["push", "pull_request"]}},
    {"type": "schedule", "rrule": "FREQ=DAILY;BYHOUR=2;BYMINUTE=0", "timezone": "UTC"},
    {"type": "issue_tracker", "source": "linear", "filter": {"labels": ["agent-ready", "bug"]}},
    {"type": "manual"}
  ],
  "budgets": {
    "max_parallel_children": 3,
    "max_retries_per_item": 5,
    "max_autofix_rounds": 3,
    "mission_token_budget_hint": 500000,
    "item_token_budget_hint": 120000
  },
  "execution": {
    "isolation": "worktree",
    "sandbox_backend": "docker",
    "environment_profile": "android-ci",
    "target_path_locking": "strict"
  },
  "verification": {
    "profile": "default_strict",
    "required_gates": ["lint", "unit_test", "control_plane_build"],
    "visual_evidence_required": false,
    "external_ci_required": true
  },
  "review": {
    "required": true,
    "different_provider_required": true,
    "auto_fix_review_findings": true,
    "human_merge_approval": true
  },
  "learning": {
    "capture_pr_feedback": true,
    "capture_takeover_deltas": true,
    "auto_save_personal_memory": true,
    "propose_repo_skills": true
  }
}
```

Schedules ควรใช้ iCalendar RRULE เช่นเดียวกับ Devin Automations และ normalize เป็น UTC ใน control plane เสมอ เพื่อเลี่ยง daylight-saving bugs

Trigger adapters ที่ควรมีใน v3.0: manual/UI, GitHub/GitLab webhook, Linear/Jira, Slack/Telegram reaction หรือคำสั่ง, generic webhook, schedule, CI status, dependency/security advisory, PagerDuty/Sentry/incident webhook และ file/git watcher ทุก adapter ต้องแปลงเป็น normalized event ที่มี `external_event_id`, `source`, `occurred_at`, `payload_hash` และ `coalesce_key` ก่อนเข้า `mission_inbox` เท่านั้น ห้ามให้ adapter ปลุก LLM โดยตรงเพราะจะทำให้เกิด trigger storm และ audit ไม่ครบ

---

# 6. OpenSUI Directive System: Knowledge + Playbooks + Memory

## 6.1 Unified Model ที่เหนือกว่า Legacy Knowledge/Playbooks

OpenSUI v3.0 ใช้ศัพท์ **Directive** เป็นชั้น abstraction รวมสำหรับ instructions ที่ถูก recall/invoke:

| `directive_kind` | ความหมาย | Invocation | Approval default |
| :--- | :--- | :--- | :--- |
| `RULE` | standing guidance/constraint ที่ต้องปฏิบัติเสมอใน scope | auto-inject เมื่อ scope match | human curated เสมอ |
| `KNOWLEDGE` | tribal fact/gotcha/how-things-work ที่ recall ตาม trigger/path/repo | automatic retrieval หรือ macro | suggestion → approval |
| `PLAYBOOK` | reusable SOP/macro พร้อม procedure, inputs, verification, forbidden actions | explicit macro หรือ auto-invoke | human approval ก่อนใช้ใน org scope |
| `WORKFLOW` | playbook ที่มี deterministic stages/fan-out/output schema | mission engine หรือ explicit invoke | human approval เสมอ |

เหตุผลที่ใช้ `SKILL.md` เป็น file format กลาง: สอดคล้องกับทิศทางปัจจุบันของ Devin และ open Agent Skills standard, ใช้ข้าม provider ได้ง่าย, diff/review ใน Git ได้ และรองรับ progressive disclosure

## 6.2 Canonical File Layout (Git-friendly Markdown-first)

```text
~/.opensui/cognition/                 # private local git repo (memory drive + personal/org cache)
├── MEMORY.md                         # entrypoint สั้นมาก + index links
├── memory/
│   ├── preferences.md
│   ├── repos/
│   │   └── nexus-tech-th_opensui.md
│   └── workflows/
│       └── android-testing.md
├── directives/
│   ├── org/
│   │   └── deployment/
│   │       └── deploy-staging/SKILL.md
│   └── personal/
│       └── review-style/SKILL.md
└── .git/

<repo>/
├── .agents/skills/<skill-name>/SKILL.md       # team-shared portable skills (recommended)
├── .opensui/
│   ├── knowledge/<topic>.md                   # optional repo-local tribal knowledge
│   ├── wiki.json                              # steering config สำหรับ living wiki
│   └── environment.yaml                       # declarative environment recipes
└── AGENTS.md
```

**Canonical source of truth:**

- Repo-scoped team skills: Git repository นั้นเอง
- Personal/Bot memory: `~/.opensui/cognition` Git memory drive
- Organization/local directives: `~/.opensui/cognition/directives` หรือ private remote ถ้าผู้ใช้ sync หลายเครื่อง
- SQLite: เป็น **read/write index + operational metadata** เท่านั้น ไม่ใช่ canonical prose store เพราะ Markdown diff/review ใน Git สำคัญกว่า

### Cross-Vendor Skill Scan Paths

เพื่อให้ skill เดียวใช้ข้าม provider ได้จริง OpenSUI ควร scan 10 locations ชุดเดียวกับ Devin โดย `.agents` เป็น canonical/recommended และที่เหลือเป็น compatibility sources:

```text
.agents/skills/<skill-name>/SKILL.md    # recommended canonical
.devin/skills/<skill-name>/SKILL.md
.github/skills/<skill-name>/SKILL.md
.claude/skills/<skill-name>/SKILL.md
.cognition/skills/<skill-name>/SKILL.md
.windsurf/skills/<skill-name>/SKILL.md
.cursor/skills/<skill-name>/SKILL.md
.codex/skills/<skill-name>/SKILL.md
.codeium/skills/<skill-name>/SKILL.md
.kiro/skills/<skill-name>/SKILL.md
```

เมื่อชื่อ/scope ชนกันให้ dedupe ถ้า content hash เดียวกัน แต่ถ้าเนื้อหาต่างกันต้อง mark เป็น conflict และใช้ precedence ที่ผู้ใช้ configure ได้ โดย default `.agents` สูงสุดและห้าม merge เนื้อหาต่างกันแบบเงียบ ๆ; เก็บ `source_path` + content hash ไว้ใน SQLite เสมอเพื่อ debug ว่า directive ที่ถูกใช้มาจากไฟล์ใด

### Memory Drive Markdown Format

รองรับแนวคิด Agent Memory Repo: `MEMORY.md` เป็น entrypoint สั้นที่ถูกโหลดบ่อย ส่วนรายละเอียดอยู่ใน notes ย่อยและถูก search/load ตามความเกี่ยวข้อง ตัวอย่าง:

```markdown
# Memory

## Preferences
- Use `bun` rather than `npm` for TypeScript repos unless the repo explicitly pins npm. [source: thr_01H...; added: 2026-11-28]
- The user prefers concise PR descriptions with a test-plan checklist. [source: thr_01H...; added: 2026-11-28]

## Project indexes
- OpenSUI repo lessons: [[memory/repos/nexus-tech-th_opensui]]
- Android testing lessons: [[memory/workflows/android-testing]]
```

```markdown
# OpenSUI repo lessons

- `opensui-db` migrations must be append-only; never edit an applied migration in place. [source: thr_01J...; added: 2026-11-28]
- WAL write amplification was previously caused by per-output-token appends; batch thread events before commit. [source: thr_01J...; added: 2026-11-28]
```

Memory entries ควรเป็น bullet สั้น มี provenance `[source: ...; added: ...]` และไม่ใช่ session summary ยาว ๆ; `opensui-knowledge` จะ parse bullet เป็น `memory_entries` rows โดยใช้ content hash เป็น stable id และ preserve Git blame/history สำหรับ audit

## 6.3 `SKILL.md` Extension Format ของ OpenSUI

Frontmatter ต้องคง field มาตรฐาน `name`, `description`, `allowed-tools`, `argument-hint`, `triggers` ให้ครบเพื่อใช้ข้าม vendor ได้ ส่วน `opensui:` เป็น extension namespace สำหรับ retrieval scope, inputs, verification profile และ learning metadata; parser ของ vendor อื่นอาจ ignore extension นี้ได้ ดังนั้นเนื้อหาสำคัญต่อความปลอดภัยต้องเขียนซ้ำใน Markdown body ด้วยภาษามนุษย์เสมอ ไม่ใช่มีแต่ structured metadata

### ตัวอย่าง Knowledge Directive

```markdown
---
name: android-keystore-ci
description: Use when building, signing, or debugging Android CI release builds.
metadata:
  author: platform-team
  version: "3"
opensui:
  directive_kind: KNOWLEDGE
  scope:
    level: repository
    repos: ["nexus-tech-th/mobile-android"]
    path_globs: ["android/**", ".github/workflows/android*.yml"]
  triggers:
    mission_kinds: ["CONTINUOUS_MAINTENANCE", "BACKLOG_DRAIN", "CROSS_PLATFORM_PARITY_SYNC"]
    keywords: ["keystore", "signingConfig", "gradle release", "play upload"]
  retrieval:
    priority: 80
    max_tokens: 500
---

# Android keystore CI

- Release signing uses the `upload` keystore injected as `ANDROID_UPLOAD_KEYSTORE_BASE64`; never commit keystore files.
- CI fails with `Keystore file not set` when the GitHub environment is not `release`; select the environment before rerunning.
- Verify signing with `./gradlew :app:assembleRelease` and inspect `app/build/outputs/apk/release/`.
```

### ตัวอย่าง Playbook/Workflow Directive

```markdown
---
name: database-migration
description: Safely implement and verify a production-compatible database migration.
argument-hint: <migration goal>
triggers: ["user", "model"]
metadata:
  author: platform-team
  version: "7"
opensui:
  directive_kind: WORKFLOW
  inputs:
    - name: migration_goal
      required: true
      description: Desired schema/data change and target release window.
  success_criteria:
    - Migration is reversible or has an explicit expand/contract plan.
    - Migration SQL and application code are in separate PRs when required.
    - `cargo test`, migration dry-run, and rollback validation evidence are attached.
  forbidden_actions:
    - Do not run destructive production SQL.
    - Do not bypass migration review for destructive changes.
  verification_profile: db_migration_strict
---

# Database Migration Playbook

## Inputs
- `$ARGUMENTS` — migration goal, target tables, deployment constraints.

## Procedure
1. Inspect existing schema, migration history, ORM models, and production data assumptions.
2. Classify the migration as `additive`, `expand-contract`, or `destructive`.
3. Write a failing test or dry-run assertion before editing migration code.
4. Implement migration and compatibility code in the smallest reviewable diff.
5. Run migration forward and rollback/replay validation locally or in a sandbox.
6. Run application tests that exercise affected read/write paths.
7. Open a PR with migration plan, rollback plan, evidence, and operational risks.

## Specifications
- The app must run against both old and new schema where zero-downtime deployment requires it.
- No destructive operation may be merged without explicit human approval.

## Required from User
- Production maintenance window or confirmation that additive-only deployment is acceptable.
```

## 6.4 Retrieval & Injection Pipeline

เป้าหมายไม่ใช่ยัดทุก knowledge เข้า prompt แต่ recall เฉพาะสิ่งที่เกี่ยวข้องในเวลาเหมาะสมแบบ Devin เดิม และ progressive disclosure แบบ Skills ปัจจุบัน

```text
TaskContext
  = mission kind + repo ids + branch + target paths + user prompt keywords
  + current files/symbols + verification phase + provider role

Retrieval pipeline:
  1. Hard scope filter: enabled + scope matches repo/user/agent + permission + provider data-sharing classification
  2. Exact pins: repo pinned and path glob matches first
  3. Mission/task trigger match
  4. Hybrid relevance: SQLite FTS5/BM25 + optional embedding cosine + keyword extraction
  5. Quality adjustments: helpful/misleading usage stats, freshness, contradiction flags
  6. Dedupe by canonical content hash + namespace
  7. Budgeted rendering into ContextPack with citations and provenance
```

Initial scoring heuristic (ปรับด้วย telemetry ภายหลัง):

```text
score =
  3.0 * exact_repo_pin
+ 2.0 * path_glob_overlap
+ 1.6 * mission_kind_match
+ 1.2 * explicit_macro_or_skill_mention
+ 1.0 * normalized_bm25
+ 0.8 * normalized_vector_similarity
+ 0.6 * historical_usefulness
- 1.5 * stale_or_conflicting_penalty
- 2.0 * misleading_feedback_penalty
```

Token budget defaults:

| Consumer | Directive budget | เหตุผล |
| :--- | ---: | :--- |
| Primary Orchestrator | 4,000 tokens | ต้องเห็น workflow/escalation policy กว้าง |
| Implementation Worker | 2,000 tokens | lean worker, เน้นเฉพาะ task-relevant procedures |
| Review Worker | 1,500 tokens | เน้น acceptance criteria/forbidden actions |
| Ephemeral Routine | 800 tokens | กัน routine prompt bloat |
| Personal `MEMORY.md` | 800–1,200 tokens | entrypoint ต้องสั้นและ link ไปยัง notes อื่น |

Sensitivity enforcement ต้องเกิดใน control plane ก่อนสร้าง prompt เสมอ: `LOCAL_ONLY` ส่งให้ local model/backend เท่านั้น, `ORCHESTRATOR_ONLY` ห้ามส่งต่อให้ implementation/review child, `NEVER_INJECT` ใช้เป็น metadata สำหรับมนุษย์เท่านั้น และ `SECRET_ADJACENT` ต้องถูก redact หรือแทนด้วย secret reference ไม่ใช่ค่าจริง

## 6.5 Autonomous Learning Loop

```text
Execution / Human Interaction Signals
  • user correction in chat
  • PR review comment or requested change
  • verification failure + successful later fix
  • rollback / restore checkpoint
  • human takeover diff
  • Needs You answer that resolves ambiguity
  • repeated setup step or dead-end
              │
              ▼
┌─────────────────────────────────────────────────────┐
│ 1. Capture learning_events (raw evidence links)     │
│ 2. Redaction + secret scan                          │
│ 3. Generalize candidate lesson (LLM worker)         │
│ 4. Classify scope: personal / repo / org / bot      │
│ 5. Contradiction + duplicate check                  │
│ 6. Proposal card / auto-save policy                 │
│ 7. Commit Markdown + SQLite reindex                 │
│ 8. Measure usage: helpful, misleading, unused       │
│ 9. Dreaming consolidation/deprecation               │
└─────────────────────────────────────────────────────┘
```

### Learning Policy ที่ปลอดภัย

| Candidate Scope | Auto-save? | เงื่อนไข |
| :--- | :--- | :--- |
| Personal memory | yes (default) | low risk, redaction pass, provenance attached |
| Bot memory | yes | shared visibility warning because everyone using bot can read it |
| Repo knowledge | proposal PR | requires human merge or repo policy auto-merge |
| Org knowledge/skill | proposal only | requires explicit approval in `Needs You` / Customize UI |
| Workflow changing permissions | proposal only | always human approval |
| Anything containing secrets | never | redact/block and alert |

## 6.6 Dreaming / Knowledge Maintenance

`Dreaming` ของ OpenSUI ควรเป็น scheduled mission kind พิเศษ (`COGNITION_MAINTENANCE`) ที่รันวันละครั้งหรือเมื่อ memory write volume เกิน threshold:

1. consolidate overlapping notes และ merge duplicates
2. ลบ transient details เช่น port ชั่วคราวหรือ PR number ที่ไม่มีนัยระยะยาว
3. mark stale notes ที่ไม่ถูกใช้ใน N sessions หรือขัดกับ repo state ปัจจุบัน
4. extract lessons ที่ session runtime พลาด โดยใช้ transcripts + outcomes + review comments
5. reorganize `MEMORY.md` index ให้คงสั้นและ link ถูกต้อง
6. รายงาน diff เป็น reviewable commit ไม่เขียนทับแบบเงียบ ๆ

---

# 7. Deep Repo Indexer / Living Wiki Architecture

## 7.1 เป้าหมาย

`opensui-index` ต้องทำให้ worker ใหม่เริ่มงานเหมือน senior engineer ที่เพ่งอ่าน codebase มาก่อนแล้ว โดยไม่ต้องเผา 50k tokens เพื่อ grep ซ้ำทุกครั้ง โดยมีคุณสมบัติ:

- incremental indexing ตาม branch/head SHA
- fast baseline แบบ zero-LLM (file map + symbols + recipes)
- optional higher-effort AI wiki generation เมื่อผู้ใช้เลือก
- hybrid lexical/semantic search
- architecture/module graph + impact analysis
- build/test/run recipes ที่ verification runner ใช้ได้จริง
- Context Pack generation แบบ deterministic, auditable, token-budgeted

## 7.2 Layered Indexing Levels

| Level | เทคโนโลยี | ผลลัพธ์ | ต้นทุน |
| :--- | :--- | :--- | :--- |
| **L0 File Inventory** | `git ls-files`, `ignore` walk, BLAKE3 hash | files, languages, generated/vendor flags, size | zero-LLM, เร็วมาก |
| **L1 Syntax Symbols** | tree-sitter language queries | defs/refs, signatures, imports, rough outline | zero-LLM, เร็ว |
| **L2 Module Graph** | import resolution heuristics + path aliases + reference counts | file/module dependency graph, PageRank-like importance | zero-LLM, ปานกลาง |
| **L3 Precise Code Intelligence** | optional SCIP indexers (`scip-typescript`, `scip-rust`, `scip-java`, etc.) | exact definitions/references/hovers | ต้องใช้ toolchain/build env |
| **L4 Living Wiki** | LLM workers สรุป architecture โดยอ่าน L0-L3 evidence | wiki pages, diagrams, source citations | ใช้ AI เฉพาะตอน generate/update |

การออกแบบแบบ layered สำคัญมากเพราะ OpenSUI ต้องใช้งานได้แม้ไม่มี API embedding หรือไม่มีเครดิตเพิ่ม — baseline L0-L2 ต้องเพียงพอต่อ repo map และ context orientation

## 7.3 Indexing Pipeline

```text
Git watcher / manual reindex / branch head change
        │
        ▼
[Scan job] enumerate files + content hash + generated/vendor detection
        │ changed files only
        ▼
[Parse] tree-sitter defs/refs/imports + comments/docstrings
        │
        ▼
[Resolve] module/file edges; optional SCIP import merges precise occurrences
        │
        ▼
[Chunk] symbol-aware chunks (signature + body window + module context)
        │
        ├──▶ SQLite metadata/graph/FTS5 mirror
        ├──▶ optional Tantivy index artifact (rebuildable)
        └──▶ optional embedding vector rows (provider/local model)
        │
        ▼
[Recipe detector] parse package.json/Cargo.toml/Makefile/Gradle/CI workflows
        │
        ▼
[Wiki planner] cluster graph + steering config (.opensui/wiki.json)
        │
        ▼
[Wiki writers] budgeted LLM workers generate/update pages with citations
        │
        ▼
[Freshness projection] stale pages, stale recipes, missing coverage, index health
```

### Incremental Invalidation Rules

เมื่อ branch head หรือ working tree เปลี่ยน:

1. สำหรับไฟล์ที่ content hash เปลี่ยน ให้ลบ/แทน symbols, chunks, FTS rows และ outgoing edges ของไฟล์นั้นใน transaction เดียว
2. reverse dependents ที่ import/reference ไฟล์นั้นต้อง mark `affected` สำหรับ context planning แม้เนื้อหาไฟล์ตัวเองไม่เปลี่ยน
3. wiki pages ที่มี `wiki_page_sources` intersect กับ changed/affected paths ต้อง `stale=1` ทันที ห้ามรอจนกว่า LLM regeneration เสร็จ
4. ถ้า build manifest/CI workflow/environment config เปลี่ยน ให้ mark recipes ที่มาจากไฟล์นั้นเป็น unverified จนกว่า probe หรือ control-plane run ใหม่
5. embeddings ผูกกับ `content_hash`; ถ้า hash ไม่เปลี่ยนห้าม embed ซ้ำเพื่อประหยัด cost

### Repo Map / Symbol Ranking Heuristic

สำหรับ L0-L2 baseline ให้ใช้ deterministic score เบื้องต้น:

```text
symbol_importance =
  0.30 * normalized_inbound_reference_count
+ 0.25 * normalized_module_pagerank
+ 0.20 * exported_or_public_api
+ 0.10 * entrypoint_or_testedness_signal
+ 0.10 * recency_of_change
+ 0.05 * documentation_or_comment_quality
- generated_or_vendor_penalty
- test_only_penalty (เมื่อ task ไม่ใช่ test work)
```

ผลลัพธ์ไม่ใช่ truth แต่ใช้จัดอันดับว่าจะใส่ symbol/signature ใดใน repo map เมื่อ token budget จำกัด โดยต้องแสดง path:line citation เสมอและต้องขยายไปอ่าน source จริงได้ผ่าน `repo_query`

## 7.4 Build/Test Recipe Detection

Devin blueprints แยก `initialize`, `maintenance`, `knowledge` อย่างชัดเจน และ knowledge commands ไม่ execute แต่ถูกโหลดเป็น reference ([blueprints docs](https://docs.devin.ai/onboard-devin/environment/blueprints)) OpenSUI ควรมีแนวคิดเดียวกัน แต่ index จาก repo โดยอัตโนมัติ:

| Source | ตัวอย่าง recipe ที่สกัด |
| :--- | :--- |
| `Cargo.toml` / workspace layout | `cargo check`, `cargo test`, `cargo clippy --all-targets` |
| `package.json` scripts | `npm run lint`, `npm test`, `npm run build`, dev server command |
| Gradle files | `./gradlew compileDebugKotlin`, `./gradlew testDebugUnitTest` |
| Xcode project/workspace | `xcodebuild -scheme ... test` |
| Makefile / justfile / taskfile | `make test`, `just verify` |
| CI workflows | canonical verification matrix และ environment requirements |
| `.opensui/environment.yaml` | user-curated overrides ที่ priority สูงสุด |

ทุก recipe ต้องมี `confidence`, `source_file`, `last_verified_at`, `last_exit_code` และถ้ายังไม่เคย verify จริงต้องถือว่าเป็น candidate ไม่ใช่ truth

## 7.5 `.opensui/wiki.json` Steering Config

DeepWiki ของ Devin รองรับการ steer ด้วย repo notes และ explicit page plan OpenSUI ควรมี config ที่คล้ายกันแต่ versioned ใน repo:

```json
{
  "version": 1,
  "effort": "medium",
  "repo_notes": [
    "This repository is a Rust control plane; do not infer runtime behavior only from UI component names.",
    "Canonical provider-neutral types live in crates/opensui-protocol."
  ],
  "pages": [
    {
      "key": "architecture-overview",
      "title": "Architecture Overview",
      "purpose": "Explain control plane, cognition plane, sandbox plane, and data flow for new engineers.",
      "parent": null,
      "paths": ["crates/opensui-engine/**", "crates/opensui-mcp/**"]
    },
    {
      "key": "verification-pipeline",
      "title": "Verification Pipeline",
      "purpose": "Document evidence-backed verification gates and artifact flow.",
      "parent": "architecture-overview",
      "paths": ["crates/opensui-verify/**", "crates/opensui-sandbox/**"]
    }
  ],
  "exclude": ["target/**", "node_modules/**", "**/*.generated.*"]
}
```

ถ้า `pages` ถูกระบุ ให้ใช้เป็น plan หลักแทน auto-clustering แต่ยังต้อง validate citations และ stale state เสมอ; ถ้าไม่ระบุ indexer ใช้ module graph + directory/package clustering เพื่อเสนอ page tree

## 7.6 Context Pack: สิ่งที่ฉีดให้ทุก Cross-Provider Worker

Context Pack คือ immutable, reproducible orientation bundle ที่ถูกสร้างโดย control plane และฉีดเข้า child prompt โดยไม่ขึ้นกับ provider

```markdown
# OpenSUI Context Pack cp_01J...
Mission: LINEAR-1234 — Fix offline draft crash
Repo: nexus-tech-th/mobile-android @ 9f3ab21 (indexed 4 min ago)

## 1. Relevant Architecture Summary
- Offline drafts are persisted in `core/storage` and rendered through `feature/drafts` ... [wiki:storage-sync, lines]

## 2. Important Symbols and Files
- `DraftRepository.restoreDraft()` — core/storage/DraftRepository.kt:44-118
- `DraftViewModel.onOpen()` — feature/drafts/DraftViewModel.kt:81-139
- Edge: `DraftViewModel` -> `DraftRepository` -> `DraftDao`

## 3. Build / Test Recipes
- `./gradlew :feature:drafts:testDebugUnitTest` (verified 2026-11-20, source: CI)
- `./gradlew :app:assembleDebug` (verified 2026-11-19)

## 4. Applicable Directives
- android-keystore-ci (not directly relevant to debug test, omitted)
- test-before-pr: summary only; full body available via `skill_read`.

## 5. Constraints and Acceptance Criteria
- Do not modify database migration files in this item.
- Add regression test for null draft payload.

## 6. Evidence and Prior Attempts
- Attempt at_01J9 failed because worker edited generated file; see error fingerprint fp_...
```

คุณสมบัติบังคับ:

- มี `head_sha`, `index_version`, `content_hash`, token budget, source citations
- ไม่ใส่ raw wiki ทั้งหมด; เลือกเฉพาะ sections ที่เกี่ยวข้อง
- ไม่ใส่ secrets/private memory ของ user คนอื่น
- ทุก worker role อาจได้ pack variant ต่างกัน เช่น reviewer ได้ diff + acceptance criteria มากกว่า implementation detail

Default allocation สำหรับ implementation worker (ปรับตาม role ได้):

| Section | Budget share |
| :--- | ---: |
| Mission constraints + acceptance criteria + forbidden actions | 15% |
| Architecture/wiki summary ที่เกี่ยวข้อง | 20% |
| Target files/symbols + source excerpts | 35% |
| Dependency/impact map | 10% |
| Build/test/environment recipes | 10% |
| Applicable directives + memory | 5% |
| Prior attempts/evidence/failure fingerprints | 5% |

ถ้า section ใดไม่มีข้อมูลให้ reallocate ไปยัง target files/symbols ก่อนเสมอ และถ้า pack เกินงบให้ลด prose summary ก่อน ห้ามตัด acceptance criteria, forbidden actions, recipes ที่จำเป็น หรือ failure fingerprints ของ attempt ก่อนหน้า

---

# 8. Multi-Modal Sandbox & Verification Architecture

## 8.1 Sandbox Backends

เพิ่ม crate `opensui-sandbox` โดย define trait:

```rust
pub trait SandboxBackend: Send + Sync {
    fn capabilities(&self) -> SandboxCapabilities;
    fn prepare(&self, spec: SandboxSpec) -> Result<SandboxLease>;
    fn exec(&self, lease: &SandboxLease, cmd: ExecSpec) -> Result<ExecResult>;
    fn read_file(&self, lease: &SandboxLease, path: &Path) -> Result<Vec<u8>>;
    fn write_file(&self, lease: &SandboxLease, path: &Path, bytes: &[u8]) -> Result<()>;
    fn screenshot(&self, lease: &SandboxLease, target: CaptureTarget) -> Result<ArtifactRef>;
    fn record_start(&self, lease: &SandboxLease) -> Result<RecordingHandle>;
    fn record_stop(&self, handle: RecordingHandle) -> Result<ArtifactRef>;
}
```

Backends ที่ควรรองรับ:

| Backend | ใช้เมื่อ | ข้อควรระวัง |
| :--- | :--- | :--- |
| `LocalProcessBackend` | development/devbox เร็วสุด | risk สูงสุด, default ควร read-only/limited |
| `DockerSandboxBackend` | verification หลักบน Linux workstation | ต้อง mount worktree แบบ controlled, resource limits |
| `SshRemoteBackend` | remote worker/self-hosted runners/macOS host | auth/audit/secret handling ต้องเข้มงวด |
| `MacosHostBackend` | iOS Simulator / Xcode verification | ต้องมี macOS machine; ห้าม pretend support บน Linux |
| `AndroidEmulatorBackend` | adb/emulator/instrumented tests | AVD profile/API level ต้องเป็น config |
| `BrowserBackend` | Playwright/CDP browser verification | artifact/video/trace capture ต้อง standardized |
| `DesktopBackend` | Linux Xvfb/VNC หรือ native desktop GUI / computer-use loop | input arbitration และ recording ต้องอยู่ใต้ takeover lease |

### Workspace Surfaces ที่ต้องมีให้ครบแบบ Devin

| Surface | OpenSUI design | หมายเหตุ |
| :--- | :--- | :--- |
| **Shell/Process** | `ExecSpec` ที่มี cwd, env whitelist, timeout, resource limits, output redaction และ artifact capture | worker self-check และ control-plane verification ใช้ contract เดียวกัน |
| **Editor/File + LSP** | file edits อยู่ใน worktree เสมอ; control plane อ่าน diff โดยตรง และอาจรัน LSP/type diagnostics เป็น evidence; web editor ของมนุษย์ใช้ takeover lease เดียวกัน | ไม่ต้องสร้าง IDE เต็มรูปแบบในวันแรก แต่ต้องมี file/diff/diagnostic surface ที่ audited |
| **Live Browser Preview** | per-worktree port registry + authenticated reverse proxy จาก `opensui-server` พร้อม WebSocket support, device-width toggle, screenshot/element annotation และ optional localhost tunnel | ถ้า app ต้องการ `localhost` จริง ๆ ให้ใช้ SSH/local port forward เหมือน Devin tunneling model |
| **Playwright/CDP Verification** | semantic waits, screenshots, traces, console/network logs, video และ predeclared assertions | evidence ต้องไป artifact store ไม่ใช่ embed ใน SQLite |
| **Desktop / Computer Use** | optional screenshot-action loop ผ่าน Xvfb/VNC/native display สำหรับ GUI และ emulator windows | ใช้เมื่อ browser automation ไม่พอ; ต้องล็อก input ตอน human takeover |
| **Mobile Emulator/Simulator** | Android ผ่าน adb/emulator, iOS ผ่าน macOS `simctl` เท่านั้น | capability probe ต้องซื่อสัตย์; ไม่มี macOS host แปลว่า iOS verification unavailable |

Browser authentication state/cookie profiles ต้องถือเป็น secret-adjacent artifact: encrypt at rest, scope ต่อ repo/environment profile, audit เมื่อถูกใช้ และห้าม serialize cookie values เข้า memory/knowledge/context pack

## 8.2 Environment Profiles: Blueprint แบบ OpenSUI

Devin ใช้ blueprint (`initialize`, `maintenance`, `knowledge`) เพื่อทำ environment ซ้ำได้ OpenSUI ควรมีแนวคิดเดียวกันแต่ออกแบบให้ทำงานบนเครื่องผู้ใช้/self-hosted workers ได้โดยไม่ผู้อยู่กับ cloud VM proprietary

ตัวอย่าง `<repo>/.opensui/environment.yaml`:

```yaml
version: 1
name: android-ci
platforms:
  linux:
    backend: docker
    docker:
      image: ghcr.io/nexus/opensui-android-ci:api35-jdk17
      cpus: 4
      memory_gb: 12
    initialize:
      - name: Install Android SDK components
        run: sdkmanager "platform-tools" "platforms;android-35" "build-tools;35.0.0"
    maintenance:
      - name: Warm Gradle dependencies
        run: ./gradlew help --no-daemon
    knowledge:
      build: ./gradlew :app:assembleDebug
      unit_test: ./gradlew testDebugUnitTest
      lint: ./gradlew lintDebug
      emulator_test: ./gradlew connectedDebugAndroidTest
    capabilities:
      android_emulator: true
      browser: true
      ios_simulator: false
  macos:
    backend: ssh_remote
    ssh:
      host_alias: mac-builder-1
      user: opensui
    initialize:
      - name: Resolve Swift packages
        run: xcodebuild -resolvePackageDependencies -project App.xcodeproj -scheme App
    knowledge:
      ios_build: xcodebuild -scheme App -destination 'platform=iOS Simulator,name=iPhone 17' build
      ios_test: xcodebuild -scheme App -destination 'platform=iOS Simulator,name=iPhone 17' test
    capabilities:
      android_emulator: false
      browser: true
      ios_simulator: true
secrets:
  - name: GITHUB_TOKEN
    inject_as: env
    scope: read_only_repo
artifact_retention:
  screenshots_days: 30
  videos_days: 14
  raw_logs_days: 7
```

หลักการสำคัญ:

- `initialize` ทำตอนเตรียม image/snapshot เท่านั้น; `maintenance` เป็น dependency refresh ที่รันซ้ำได้เร็ว; `knowledge` เป็น canonical commands ที่ indexer/verification runner ใช้
- `capabilities` ต้องถูก probe จริงก่อน mark available เช่น `adb devices`, `xcrun simctl list`, Docker hello-world, browser launch smoke test
- secrets ใช้ reference เท่านั้น ห้ามเขียนค่า secret ลง YAML หรือ SQLite
- environment fingerprint ต้องถูกคำนวณจาก config + image digest + tool versions และแนบใน verification evidence ทุกครั้ง

## 8.3 Verification Independence

ควรมี 3 ระดับ:

1. **Worker self-check** — worker รัน tests เพื่อ iterate; useful but untrusted
2. **Control-plane verification** — OpenSUI reruns canonical recipes ใน sandbox และเก็บ evidence
3. **External trusted evidence** — CI checks / signed deployment smoke tests / human-approved recordings

`mission_item` เป็น `VERIFIED` ได้ก็ต่อเมื่อระดับ 2 หรือ 3 ผ่านตาม `verification_profile`

## 8.4 Structured Visual Test Plan

ก่อน visual/browser/mobile test ต้องบังคับ structured plan ที่ predeclare expectations:

```json
{
  "test_plan_id": "vt_01J...",
  "grounded_in": {"diff_hash": "...", "acceptance_criteria": ["user can save offline draft"]},
  "setup": ["start backend", "seed draft fixture", "launch Android emulator"],
  "assertions": [
    {
      "id": "open-drafts-screen",
      "action": "tap Drafts in bottom navigation",
      "expected_before_action": "Drafts screen appears with saved draft row visible",
      "evidence": ["screenshot", "accessibility_tree", "console_log"],
      "fatal": true
    },
    {
      "id": "open-offline-draft",
      "action": "tap first draft row",
      "expected_before_action": "editor opens without crash and shows draft body",
      "evidence": ["video", "screenshot", "logcat"],
      "fatal": true
    }
  ]
}
```

กฎจากบทเรียน Devin ที่ต้อง encode เป็น invariant:

- expected behavior ต้องถูกบันทึก **ก่อน** action เสมอ
- visual evidence ต้องมี timestamp + screen state hash + artifact hash
- ห้ามใช้ JavaScript injection / direct DOM mutation ใน user-flow test เว้นแต่ test kind อนุญาต explicitly
- ถ้า screenshot timing flaky ให้รอด้วย semantic condition (selector/text/logcat state) ไม่ใช่ sleep มั่ว ๆ
- Setup ที่พิสูจน์แล้วว่าใช้ซ้ำ เช่น login flow ควรกลายเป็น deterministic script/skill ผ่าน learning loop

## 8.5 Verification Evidence Object

```json
{
  "verification_run_id": "vr_01J...",
  "executor": "control_plane",
  "repo_sha": "9f3ab21",
  "worktree_path": "/home/quasar/.opensui/worktrees/mi_01J",
  "environment_fingerprint": "docker:image:opensui-android@sha256:...;jdk=17;api=35",
  "commands": [
    {"cmd": "./gradlew :feature:drafts:testDebugUnitTest", "exit_code": 0, "duration_ms": 84211, "log_tail_hash": "blake3:..."}
  ],
  "assertions": [
    {"id": "open-offline-draft", "status": "passed", "artifact_refs": ["art_screenshot_...", "art_video_..."]}
  ],
  "artifact_manifest_hash": "blake3:...",
  "summary": "All required verification gates passed"
}
```

Evidence object ต้อง append/immutable เท่าที่ทำได้ และ artifact store ใช้ content-addressed hash เพื่อตรวจสอบย้อนหลัง

---

# 9. Confidence, Stuck Detection และ Human Escalation / Takeover

## 9.1 Completion Confidence Assessment

แยก **planning confidence** ออกจาก **execution health** ชัดเจน

```text
completion_confidence =
  0.25 * scope_clarity
+ 0.20 * repo_grounding
+ 0.15 * environment_readiness
+ 0.20 * verification_path
+ 0.10 * dependency_risk_inverse
+ 0.10 * prior_success_similar_tasks
```

| Level | Score | Policy |
| :--- | :--- | :--- |
| 🟢 GREEN | `>= 0.78` และไม่มี high-risk red flag | proceed automatically ตาม mission autonomy |
| 🟡 YELLOW | `0.45–0.78` หรือมี uncertainty สำคัญ | ถาม clarification หรือรอ plan approval ตาม policy |
| 🔴 RED | `< 0.45` หรือ verification path ไม่มี / scope กำกวมมาก | ห้าม implement; scope/research/ask user ก่อน |

Red flags ที่ override score เสมอ: production destructive action, secret/permission missing, ambiguous irreversible migration, target paths unknown, no rollback path สำหรับ high blast radius

## 9.2 Stuck / Loop Detection Heuristics

`StuckDetector` ต้องเป็น deterministic telemetry analyzer ไม่ใช่ให้ LLM ประเมินตัวเองอย่างเดียว

| Signal | Detection heuristic | ความหมาย |
| :--- | :--- | :--- |
| `REPEATED_ERROR_FINGERPRINT` | normalized error tail เดิมเกิด ≥3 ครั้งใน 20 นาที | retry แบบเดิมไม่ช่วย |
| `TOOL_CYCLE_SIGNATURE` | sequence hash ของ tool calls ซ้ำ ≥3 รอบโดยไม่มี state delta | loop |
| `NO_DIFF_PROGRESS` | N commands/edits แต่ `git diff --stat` ไม่เปลี่ยนและไม่มี test evidence ใหม่ | ไม่ก้าวหน้า |
| `VERIFY_OSCILLATION` | same test pass→fail→pass→fail ≥3 flips โดยไม่มี root-cause change | flaky/self-heal ผิดทาง |
| `CONTEXT_CHURN` | compaction/session reset ≥2 ครั้งในเวลาสั้น + progress score ต่ำ | context thrashing |
| `SESSION_SIZE_OVERGROWN` | transcript/context utilization เกิน 70% ของ effective window หรือเข้าข่าย unhealthy L/XL session | ต้อง split/fresh child ก่อน quality degrade |
| `BROWSER_STATE_LOOP` | screenshot/DOM/accessibility hash ไม่เปลี่ยนหลัง click/input ≥4 ครั้ง | UI loop/timing issue |
| `BUDGET_BURN` | projected usage >70% งบแต่ completed milestones <30% | ต้อง replan/decompose |
| `EXECUTOR_SILENCE` | ไม่มี turn/process heartbeat เกิน threshold ตาม provider | hung/crashed |
| `SCOPE_DRIFT` | พยายามเขียนนอก `target_paths` หรือแก้ forbidden files ซ้ำ | instruction misunderstanding |
| `DEPENDENCY_DEADLOCK` | item พร้อมทำแต่ dependency ไม่ progressing เกิน SLA | planner deadlock |

Normalization rules สำหรับ fingerprints:

- `error_fingerprint = blake3(normalize(error_tail))` โดย lowercase, strip absolute paths, timestamps, line/column numbers, memory addresses, random temp names และ collapse whitespace ก่อน hash เพื่อจับ "error เดิม" แม้รายละเอียดปลายทางต่างกัน
- `tool_cycle_signature = blake3(sequence(normalized_tool_name + normalized_args_digest))` โดย ignore argument ที่เป็น output path/timestamp แต่ไม่ ignore target file/command สำคัญ
- `state_delta` ต้องพิจารณา git diff hash, test result hash, browser/app state hash และ artifact ใหม่ ไม่ใช่แค่มีข้อความใน chat

### Health score

```rust
pub struct StuckAssessment {
    pub execution_health: ExecutionHealth, // GREEN / YELLOW / RED
    pub score: f32,
    pub signals: Vec<StuckSignal>,
    pub recommended_action: EscalationAction,
}

// score เริ่ม 1.0 แล้วลดตาม severity/recency/confidence ของ signals
// GREEN >= 0.75, YELLOW 0.45–0.75, RED < 0.45
```

## 9.3 Escalation Policy Matrix

| Health / Context | Action แรก | ถ้าไม่หาย | ถ้ายังไม่หาย |
| :--- | :--- | :--- | :--- |
| `YELLOW` + error เดิมซ้ำ | self-heal nudge พร้อม error tail + relevant knowledge | orchestrator replan | provider failover หรือ Needs You |
| `YELLOW` + budget burn | force checkpoint + summarize + narrower item | split item / fresh child | Needs You with cost evidence |
| `RED` + no verification path | do not implement; run research/plan child | ask user acceptance criteria | pause item |
| `RED` + destructive/high risk | immediately `Needs You` | — | — |
| `RED` + repeated loop | pause worker, checkpoint, fresh review/replan | failover provider/model | escalate human |
| any + missing secret/permission | `Needs You` type `SECRET_REQUEST` / `PERMISSION_REQUEST` | wait/snooze | pause mission item |

## 9.4 Graceful Human Takeover / Live Control

ต้องออกแบบ takeover เป็น state machine ไม่ใช่แค่ปุ่ม pause:

```text
AGENT_CONTROL
  ├─ user clicks Take over ─▶ HANDOFF_PENDING
  │                             ├─ pause provider turn safely
  │                             ├─ create hidden git checkpoint
  │                             ├─ lock writes + browser/terminal input lease
  │                             └─▶ HUMAN_CONTROL
  │                                   ├─ human edits/runs commands/browser auth
  │                                   └─ clicks Resume ─▶ RESUME_RECONCILIATION
  │                                                         ├─ capture post-human diff/commands
  │                                                         ├─ summarize TakeoverDelta
  │                                                         └─ inject into worker/orchestrator
  └──────────────────────────────────────────────────────────▶ AGENT_CONTROL
```

`TakeoverDelta` ต้องมี:

- files changed by human + unified diff stat
- commands run + outputs tail
- browser/auth state changes (ไม่เก็บ secret values)
- user note ถ้ามี เช่น "ผมแก้ migration แล้ว อย่าแตะไฟล์นี้อีก"
- hidden checkpoint refs before/after takeover

แนวทางนี้สอดคล้องกับคำแนะนำใน Devin IDE ที่ให้ pause ก่อน takeover และแจ้ง Devin ถึงสิ่งที่แก้ตอน resume ([Devin Session Tools](https://docs.devin.ai/work-with-devin/devin-session-tools))

---

# 10. Rust Crate / Module Architecture สำหรับ SPEC v3.0

## 10.1 Crates ใหม่ที่ควรเพิ่ม

```text
crates/
├── opensui-knowledge/               # [NEW] Directive/Skill/Knowledge/Memory cognition plane
│   └── src/
│       ├── directive_parser.rs      # SKILL.md + OpenSUI YAML extension parser/validator
│       ├── directive_store.rs       # Markdown canonical files + SQLite mirror sync
│       ├── retrieval.rs             # scoped hybrid retrieval + budgeted rendering
│       ├── memory_drive.rs          # Agent Memory Repo compatible git drive
│       ├── learning.rs              # learning event -> candidate extraction pipeline
│       ├── dreaming.rs              # consolidation/dedupe/stale cleanup planner
│       └── redaction.rs             # secret scanning + personal data guards
│
├── opensui-index/                   # [NEW] Deep Repo Indexer / Living Wiki / Context Packs
│   └── src/
│       ├── scanner.rs               # git-aware file inventory, BLAKE3 hashing, generated detection
│       ├── tree_sitter_tags.rs      # language grammars + def/ref/import extraction
│       ├── scip_import.rs           # optional SCIP precise index importer
│       ├── graph.rs                 # module/file/symbol dependency graph + ranking
│       ├── chunker.rs               # symbol-aware chunking + token estimation
│       ├── search.rs                # SQLite FTS5 / Tantivy / optional vector hybrid search
│       ├── recipes.rs               # build/test/run recipe detection + confidence
│       ├── wiki.rs                  # living wiki planner/generator/incremental updater
│       └── context_pack.rs          # deterministic budgeted pack renderer + hashing
│
├── opensui-sandbox/                 # [NEW] execution/verification sandbox abstraction
│   └── src/
│       ├── backend.rs               # SandboxBackend trait, lease/capability model
│       ├── local.rs                 # local process backend (dev only)
│       ├── docker.rs                # containerized verification backend
│       ├── ssh_remote.rs            # remote host/macOS builder backend
│       ├── browser.rs               # Playwright/CDP browser control, screenshots/traces
│       ├── preview.rs               # authenticated per-worktree port preview + localhost tunnel metadata
│       ├── desktop.rs               # Xvfb/VNC/native desktop capture + input arbitration
│       ├── mobile.rs                # adb/Android emulator + simctl/iOS adapters
│       ├── lsp.rs                   # optional editor/type diagnostic collection as verification evidence
│       ├── artifacts.rs             # content-addressed artifact store + manifests
│       └── recorder.rs              # video/session recording processing metadata
│
└── opensui-verify/                  # [NEW] independent verification effect workers
    └── src/
        ├── runner.rs                # canonical recipe execution + retries/timeouts
        ├── test_plan.rs             # structured visual/E2E plan parsing + assertion timeline
        ├── evidence.rs              # evidence object validation + artifact linking
        ├── review_gate.rs           # adversarial review verdict + autofix loop control
        └── profiles.rs              # verification profiles (rust/node/android/db/etc.)
```

## 10.2 เพิ่มโมดูลใน crates เดิม

| Crate | ไฟล์ใหม่/ขยาย | หน้าที่ |
| :--- | :--- | :--- |
| `opensui-protocol` | `mission.rs`, `directive.rs`, `memory.rs`, `repo_index.rs`, `verification.rs`, `sandbox.rs` | shared types + `ts-rs` export |
| `opensui-db` | `migrations/0004_directives_memory.sql`, `0005_repo_index.sql`, `0006_missions.sql`, `0007_verification.sql` | durable schema |
| `opensui-engine` | `mission_engine.rs`, `mission_drivers/*.rs`, `confidence.rs`, `stuck_detector.rs`, `takeover.rs`, `learning_collector.rs` | pure state machine + policy |
| `opensui-mcp` | `tools/mission.rs`, `tools/context.rs`, `tools/knowledge.rs`, `tools/verification.rs` | control-plane tools สำหรับ orchestrator/worker |
| `opensui-server` | `routes/missions.rs`, `routes/directives.rs`, `routes/wiki.rs`, `routes/evidence.rs` | REST/WebSocket projections |
| `apps/web-ui` | `features/mission-control/`, `features/cognition-studio/`, `features/living-wiki/`, `features/evidence-center/` | operator UX |

## 10.3 MCP Tool Additions

| Tool | Caller | Purpose |
| :--- | :--- | :--- |
| `mission_status` | Orchestrator/UI | read mission + items + blockers + confidence |
| `mission_control` | Orchestrator/User | pause/resume/reprioritize/cancel mission/item |
| `context_pack_get` | Orchestrator/Worker | fetch immutable Context Pack by id/version |
| `directive_search` | Orchestrator/Worker | scoped search across skills/knowledge/rules |
| `directive_read` | Orchestrator/Worker | progressive disclosure full body/reference file |
| `memory_note` | Orchestrator/Worker | propose/save memory entry with provenance |
| `repo_query` | Orchestrator/Worker | hybrid code search with citations |
| `repo_map` | Orchestrator/Worker | budgeted symbol/module map around target paths |
| `wiki_read` | Orchestrator/Worker | read living wiki page + linked sources |
| `verification_submit_plan` | Worker | submit structured test plan before execution |
| `verification_attach_evidence` | Verification runner | attach command/artifact/assertion evidence |
| `attention_request` | Orchestrator/Worker | structured Needs You item with options/evidence |
| `takeover_status` | UI/Worker | know whether agent or human currently owns input lease |

---

# 11. SQLite Schema Additions (Draft v3.0)

ต่อไปนี้เป็น schema ที่เสนอเพิ่มจาก SPEC v2 โดยตั้งใจให้ git-friendly Markdown เป็น canonical prose และ SQLite เป็น operational/index/projection store

### Operational SQLite Notes จากบทเรียน T3 Code

- **Batch high-frequency writes:** ห้าม append event ต่อ token/output chunk เหมือน bug WAL write amplification ใน T3 research; watcher/runner ต้อง buffer แล้ว commit เป็น batch หรือเมื่อ state เปลี่ยนจริง
- **Raw logs go to artifacts, not SQLite:** SQLite เก็บ metadata/hash/tail เท่านั้น ส่วน full logs/video/traces ไปที่ artifact store เพื่อกัน database bloat และ backup ช้า
- **Inbox is mutable, ledger is immutable:** `mission_inbox` รองรับ coalescing/updating ส่วน `mission_events` เป็น append-only ledger สำหรับ replay/audit
- **Projections are rebuildable:** FTS tables, wiki pages และ context packs ต้อง rebuild ได้จาก canonical files/repo index metadata เมื่อ schema หรือ indexer version เปลี่ยน
- **One transaction per mission transition batch:** item update + attempt outcome + evidence references + outbox intents ต้องอยู่ใน SQLite transaction เดียวเพื่อไม่ให้ crash ทิ้ง state ครึ่งเดียว

## 11.1 Missions กลาง

```sql
CREATE TABLE missions (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,                    -- GREENFIELD_BUILD, CROSS_PLATFORM_PARITY_SYNC,
                                           -- BACKLOG_DRAIN, CONTINUOUS_MAINTENANCE, INCIDENT_TRIAGE,
                                           -- COGNITION_MAINTENANCE
    name TEXT NOT NULL,
    goal_prompt TEXT NOT NULL,
    owner_agent_id TEXT NOT NULL REFERENCES agents(id),
    orchestrator_thread_id TEXT REFERENCES threads(id),
    status TEXT NOT NULL DEFAULT 'DRAFT',
    config_json TEXT NOT NULL DEFAULT '{}',-- mission-type specific source/target/issue filters/etc.
    policy_json TEXT NOT NULL DEFAULT '{}',-- autonomy, budget, merge, review, escalation, schedules
    target_repos_json TEXT NOT NULL DEFAULT '[]',
    confidence_score REAL,
    confidence_level TEXT,                 -- GREEN, YELLOW, RED
    current_plan_version INTEGER NOT NULL DEFAULT 0,
    last_progress_at TEXT,
    next_wake_at TEXT,
    completed_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE mission_items (
    id TEXT PRIMARY KEY,
    mission_id TEXT NOT NULL REFERENCES missions(id),
    item_key TEXT NOT NULL,
    parent_item_id TEXT REFERENCES mission_items(id),
    kind TEXT NOT NULL,                    -- FEATURE, MODULE, TICKET, MIGRATION_UNIT, INCIDENT_HYPOTHESIS, MAINTENANCE_UNIT
    title TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'DISCOVERED',
    priority INTEGER NOT NULL DEFAULT 0,
    depends_on_json TEXT NOT NULL DEFAULT '[]',
    input_json TEXT NOT NULL DEFAULT '{}',
    target_paths_json TEXT NOT NULL DEFAULT '[]',
    acceptance_criteria_json TEXT NOT NULL DEFAULT '[]',
    assigned_thread_id TEXT REFERENCES threads(id),
    result_json TEXT,
    verification_status TEXT NOT NULL DEFAULT 'NOT_RUN', -- NOT_RUN, RUNNING, PASSED, FAILED, WAIVED
    review_status TEXT NOT NULL DEFAULT 'NOT_REQUIRED',  -- NOT_REQUIRED, PENDING, CHANGES_REQUESTED, APPROVED
    retry_count INTEGER NOT NULL DEFAULT 0,
    last_error_fingerprint TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(mission_id, item_key)
);

-- Relational DAG edge table; `depends_on_json` is only a denormalized prompt/debug cache.
CREATE TABLE mission_item_dependencies (
    mission_item_id TEXT NOT NULL REFERENCES mission_items(id),
    depends_on_item_id TEXT NOT NULL REFERENCES mission_items(id),
    dependency_kind TEXT NOT NULL DEFAULT 'BLOCKS', -- BLOCKS, DATAFLOW, INTEGRATION, REVIEW
    created_at TEXT NOT NULL,
    PRIMARY KEY (mission_item_id, depends_on_item_id),
    CHECK (mission_item_id <> depends_on_item_id)
);

-- Conservative target-path locks prevent concurrent items from editing overlapping areas.
-- Overlap detection is performed in Rust because glob algebra cannot be enforced by SQLite alone.
CREATE TABLE target_path_locks (
    id TEXT PRIMARY KEY,
    repo_url TEXT NOT NULL,
    path_glob TEXT NOT NULL,
    owner_mission_item_id TEXT NOT NULL REFERENCES mission_items(id),
    owner_attempt_id TEXT REFERENCES mission_attempts(id),
    mode TEXT NOT NULL DEFAULT 'EXCLUSIVE',  -- EXCLUSIVE, SHARED_READ, INTEGRATION
    status TEXT NOT NULL DEFAULT 'ACTIVE',   -- ACTIVE, RELEASED, BROKEN
    acquired_at TEXT NOT NULL,
    expires_at TEXT,
    released_at TEXT
);

CREATE INDEX ix_target_path_locks_active
    ON target_path_locks(repo_url, status, path_glob);

CREATE TABLE mission_attempts (
    id TEXT PRIMARY KEY,
    mission_item_id TEXT NOT NULL REFERENCES mission_items(id),
    delegated_task_id TEXT REFERENCES delegated_tasks(id),
    ticket_id TEXT REFERENCES tickets(id),
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    role TEXT NOT NULL,                    -- implementation, review, research, verification, planning
    status TEXT NOT NULL DEFAULT 'WORKING', -- WORKING, COMPLETED, FAILED, CANCELLED, RECONCILE_REQUIRED
    context_pack_id TEXT REFERENCES context_packs(id),
    output_json TEXT,
    cost_usage_json TEXT NOT NULL DEFAULT '{}',
    started_at TEXT NOT NULL,
    finished_at TEXT
);

-- Every plan is inspectable/editable/replayable; model context is never the only copy.
CREATE TABLE mission_plans (
    id TEXT PRIMARY KEY,
    mission_id TEXT NOT NULL REFERENCES missions(id),
    version INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'DRAFT',  -- DRAFT, PROPOSED, APPROVED, SUPERSEDED, REJECTED
    planner_thread_id TEXT REFERENCES threads(id),
    plan_md TEXT NOT NULL,
    dag_json TEXT NOT NULL DEFAULT '{}',
    confidence_assessment_id TEXT,
    approved_by TEXT,
    approved_at TEXT,
    created_at TEXT NOT NULL,
    UNIQUE(mission_id, version)
);

-- User-tunable provider role/capability registry; probe data is separate from user overrides.
CREATE TABLE provider_capabilities (
    id TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    provider_family TEXT NOT NULL,
    reasoning_strength TEXT NOT NULL DEFAULT 'medium',   -- low, medium, high, very_high
    coding_edit_strength TEXT NOT NULL DEFAULT 'medium',
    adversarial_review_strength TEXT NOT NULL DEFAULT 'medium',
    context_window INTEGER,
    vision_capability TEXT NOT NULL DEFAULT 'none',      -- none, screenshot, video, computer_use
    tool_surface_json TEXT NOT NULL DEFAULT '{}',        -- shell, edit, browser, mcp, acp, worktree
    cost_mode TEXT NOT NULL DEFAULT 'unknown',           -- subscription_quota, api_metered, local, unknown
    max_concurrency INTEGER,
    rate_limit_json TEXT NOT NULL DEFAULT '{}',
    role_overrides_json TEXT NOT NULL DEFAULT '{}',
    enabled INTEGER NOT NULL DEFAULT 1,
    probed_at TEXT,
    updated_at TEXT NOT NULL,
    UNIQUE(provider, model)
);

-- Append-only truth ledger. Never update rows here; corrections are new events.
CREATE TABLE mission_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    mission_id TEXT NOT NULL REFERENCES missions(id),
    mission_item_id TEXT REFERENCES mission_items(id),
    event_type TEXT NOT NULL,
    inbox_entry_id TEXT REFERENCES mission_inbox(id),
    payload_json TEXT NOT NULL,
    created_by TEXT NOT NULL DEFAULT 'system',
    created_at TEXT NOT NULL
);

-- Mutable pending queue used only before dispatch. Coalesced triggers merge here,
-- then draining writes immutable entries into mission_events in the same SQLite transaction.
CREATE TABLE mission_inbox (
    id TEXT PRIMARY KEY,
    mission_id TEXT NOT NULL REFERENCES missions(id),
    mission_item_id TEXT REFERENCES mission_items(id),
    event_type TEXT NOT NULL,
    coalesce_key TEXT,
    payload_json TEXT NOT NULL,
    occurrence_count INTEGER NOT NULL DEFAULT 1,
    status TEXT NOT NULL DEFAULT 'PENDING', -- PENDING, DISPATCHED, DROPPED
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    dispatched_at TEXT
);

CREATE UNIQUE INDEX ux_mission_inbox_pending_coalesce
    ON mission_inbox(mission_id, coalesce_key)
    WHERE coalesce_key IS NOT NULL AND status = 'PENDING';

CREATE INDEX ix_mission_items_dispatch
    ON mission_items(mission_id, status, priority DESC, updated_at);

CREATE INDEX ix_mission_item_dependencies_blocker
    ON mission_item_dependencies(depends_on_item_id, mission_item_id);

CREATE INDEX ix_mission_attempts_item_status
    ON mission_attempts(mission_item_id, status, started_at);

CREATE INDEX ix_mission_inbox_pending
    ON mission_inbox(mission_id, status, last_seen_at);

CREATE INDEX ix_mission_events_item_seq
    ON mission_events(mission_item_id, seq);
```

## 11.2 Confidence / Stuck / Escalation

```sql
CREATE TABLE confidence_assessments (
    id TEXT PRIMARY KEY,
    mission_id TEXT REFERENCES missions(id),
    mission_item_id TEXT REFERENCES mission_items(id),
    stage TEXT NOT NULL,                   -- INITIAL, PLAN_READY, PRE_DISPATCH, MID_RUN, REVIEW
    model_reported_level TEXT,
    deterministic_score REAL NOT NULL,
    components_json TEXT NOT NULL,          -- scope_clarity, repo_grounding, env_readiness, verification_path, ...
    open_questions_json TEXT NOT NULL DEFAULT '[]',
    decision TEXT NOT NULL,                -- PROCEED, ASK_CLARIFYING, REQUIRE_APPROVAL, REPLAN, ABORT
    created_at TEXT NOT NULL,
    CHECK (mission_id IS NOT NULL OR mission_item_id IS NOT NULL)
);

CREATE TABLE stuck_signals (
    id TEXT PRIMARY KEY,
    mission_item_id TEXT REFERENCES mission_items(id),
    thread_id TEXT REFERENCES threads(id),
    attempt_id TEXT REFERENCES mission_attempts(id),
    signal_kind TEXT NOT NULL,
    severity TEXT NOT NULL,                -- INFO, WATCH, WARNING, CRITICAL
    score_penalty REAL NOT NULL DEFAULT 0,
    fingerprint TEXT,
    evidence_json TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL DEFAULT 'OPEN',   -- OPEN, RESOLVED, DISMISSED
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    resolved_at TEXT
);

CREATE TABLE human_takeovers (
    id TEXT PRIMARY KEY,
    thread_id TEXT NOT NULL REFERENCES threads(id),
    mission_item_id TEXT REFERENCES mission_items(id),
    status TEXT NOT NULL,                  -- HANDOFF_PENDING, HUMAN_CONTROL, RESUME_RECONCILIATION, COMPLETED, CANCELLED
    before_checkpoint_ref TEXT,
    after_checkpoint_ref TEXT,
    takeover_delta_json TEXT,
    user_note TEXT,
    started_at TEXT NOT NULL,
    completed_at TEXT
);

-- At most one live input/control handoff per thread; otherwise agent and human could write concurrently.
CREATE UNIQUE INDEX ux_human_takeovers_live_thread
    ON human_takeovers(thread_id)
    WHERE status IN ('HANDOFF_PENDING', 'HUMAN_CONTROL', 'RESUME_RECONCILIATION');

CREATE INDEX ix_stuck_signals_open
    ON stuck_signals(thread_id, status, severity, last_seen_at);
```

## 11.3 Directives / Knowledge / Memory / Learning

```sql
CREATE TABLE directives (
    id TEXT PRIMARY KEY,
    directive_kind TEXT NOT NULL,          -- RULE, KNOWLEDGE, PLAYBOOK, WORKFLOW
    scope_kind TEXT NOT NULL,              -- PERSONAL, REPOSITORY, ORGANIZATION, ENTERPRISE, BOT
    scope_id TEXT NOT NULL,
    source_kind TEXT NOT NULL,             -- REPO_FILE, MEMORY_DRIVE, LOCAL_GIT, DATABASE_IMPORTED
    repo_id TEXT,
    path TEXT NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    macro TEXT,
    invocation_policy TEXT NOT NULL DEFAULT 'MODEL_OR_USER', -- MODEL_OR_USER, USER_ONLY, AUTO_REQUIRED, NEVER
    sensitivity TEXT NOT NULL DEFAULT 'INTERNAL',           -- PUBLIC, INTERNAL, CONFIDENTIAL, SECRET_ADJACENT
    provider_share_policy TEXT NOT NULL DEFAULT 'APPROVED_PROVIDERS', -- APPROVED_PROVIDERS, LOCAL_ONLY, ORCHESTRATOR_ONLY, NEVER_INJECT
    trigger_json TEXT NOT NULL DEFAULT '{}',
    pinned_repos_json TEXT NOT NULL DEFAULT '[]',
    enabled INTEGER NOT NULL DEFAULT 1,
    current_version INTEGER NOT NULL DEFAULT 1,
    content_hash TEXT NOT NULL,
    usage_count INTEGER NOT NULL DEFAULT 0,
    helpful_count INTEGER NOT NULL DEFAULT 0,
    misleading_count INTEGER NOT NULL DEFAULT 0,
    last_used_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(scope_kind, scope_id, name)
);

CREATE UNIQUE INDEX ux_directives_scope_macro
    ON directives(scope_kind, scope_id, macro)
    WHERE macro IS NOT NULL;

CREATE TABLE directive_versions (
    id TEXT PRIMARY KEY,
    directive_id TEXT NOT NULL REFERENCES directives(id),
    version INTEGER NOT NULL,
    body_md TEXT NOT NULL,
    frontmatter_json TEXT NOT NULL DEFAULT '{}',
    change_reason TEXT,
    source_thread_id TEXT REFERENCES threads(id),
    approved_by TEXT,
    created_at TEXT NOT NULL,
    UNIQUE(directive_id, version)
);

CREATE TABLE memory_drives (
    id TEXT PRIMARY KEY,
    owner_kind TEXT NOT NULL,              -- USER, BOT, AGENT
    owner_id TEXT NOT NULL,
    repo_path TEXT NOT NULL,
    remote_url TEXT,
    enabled INTEGER NOT NULL DEFAULT 1,
    dreaming_enabled INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE memory_entries (
    id TEXT PRIMARY KEY,
    drive_id TEXT NOT NULL REFERENCES memory_drives(id),
    path TEXT NOT NULL,
    line_no INTEGER,
    entry_hash TEXT NOT NULL,
    body TEXT NOT NULL,
    source_thread_id TEXT REFERENCES threads(id),
    source_url TEXT,
    added_at TEXT NOT NULL,
    last_used_at TEXT,
    use_count INTEGER NOT NULL DEFAULT 0,
    usefulness_score REAL NOT NULL DEFAULT 0,
    stale_at TEXT,
    redaction_status TEXT NOT NULL DEFAULT 'PASSED', -- PASSED, REDACTED, BLOCKED
    sensitivity TEXT NOT NULL DEFAULT 'INTERNAL',
    provider_share_policy TEXT NOT NULL DEFAULT 'APPROVED_PROVIDERS',
    metadata_json TEXT NOT NULL DEFAULT '{}',
    UNIQUE(drive_id, entry_hash)
);

CREATE TABLE learning_events (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,                    -- USER_CORRECTION, PR_REVIEW_FEEDBACK, ROLLBACK, HUMAN_TAKEOVER,
                                           -- NEEDS_YOU_ANSWER, VERIFICATION_RECOVERY, SESSION_INSIGHT
    thread_id TEXT REFERENCES threads(id),
    mission_item_id TEXT REFERENCES mission_items(id),
    payload_json TEXT NOT NULL,
    evidence_refs_json TEXT NOT NULL DEFAULT '[]',
    processed_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE learning_candidates (
    id TEXT PRIMARY KEY,
    learning_event_id TEXT REFERENCES learning_events(id),
    candidate_kind TEXT NOT NULL,          -- MEMORY_ENTRY, KNOWLEDGE, PLAYBOOK_UPDATE, RULE_UPDATE, SKILL_SCRIPT
    scope_kind TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    title TEXT NOT NULL,
    proposed_body_md TEXT NOT NULL,
    rationale TEXT NOT NULL,
    confidence REAL NOT NULL,
    risk_level TEXT NOT NULL DEFAULT 'LOW',
    status TEXT NOT NULL DEFAULT 'PENDING', -- PENDING, APPROVED, REJECTED, APPLIED, SUPERSEDED
    target_directive_id TEXT REFERENCES directives(id),
    approved_by TEXT,
    applied_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE directive_usage (
    id TEXT PRIMARY KEY,
    directive_id TEXT NOT NULL REFERENCES directives(id),
    thread_id TEXT REFERENCES threads(id),
    mission_item_id TEXT REFERENCES mission_items(id),
    invocation_kind TEXT NOT NULL,         -- AUTO_RETRIEVAL, EXPLICIT_MACRO, HARD_SCOPE, USER_INVOKED
    relevance_score REAL,
    outcome TEXT,                          -- USEFUL, MISLEADING, UNUSED, UNKNOWN
    notes TEXT,
    created_at TEXT NOT NULL
);

-- Projection for lexical retrieval. Opensui keeps this synchronized transactionally
-- when a Markdown file/version changes; it can always be rebuilt from canonical files.
CREATE VIRTUAL TABLE directives_fts USING fts5(
    directive_id UNINDEXED,
    name,
    description,
    body,
    tokenize = 'unicode61'
);

CREATE VIRTUAL TABLE memory_entries_fts USING fts5(
    memory_entry_id UNINDEXED,
    path,
    body,
    tokenize = 'unicode61'
);

CREATE INDEX ix_directives_scope_enabled
    ON directives(scope_kind, scope_id, enabled, directive_kind);

CREATE INDEX ix_directives_repo_enabled
    ON directives(repo_id, enabled, directive_kind);

CREATE INDEX ix_memory_entries_drive_path
    ON memory_entries(drive_id, path, added_at);

CREATE INDEX ix_learning_candidates_pending
    ON learning_candidates(status, risk_level, created_at);

CREATE INDEX ix_directive_usage_stats
    ON directive_usage(directive_id, outcome, created_at);
```

## 11.4 Deep Repo Index / Living Wiki / Context Packs

```sql
CREATE TABLE repo_indexes (
    id TEXT PRIMARY KEY,
    repo_url TEXT NOT NULL,
    local_path TEXT NOT NULL,
    default_branch TEXT NOT NULL,
    indexed_branch TEXT NOT NULL,
    head_sha TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'QUEUED', -- QUEUED, SCANNING, PARSING, GRAPHING, WIKI_GENERATING, READY, FAILED, STALE
    effort_level TEXT NOT NULL DEFAULT 'LOW', -- LOW, MEDIUM, HIGH
    indexing_version INTEGER NOT NULL DEFAULT 1,
    coverage_json TEXT NOT NULL DEFAULT '{}',
    last_error TEXT,
    started_at TEXT,
    ready_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(local_path, indexed_branch)
);

CREATE TABLE repo_files (
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id),
    path TEXT NOT NULL,
    language TEXT,
    size_bytes INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    is_generated INTEGER NOT NULL DEFAULT 0,
    is_vendored INTEGER NOT NULL DEFAULT 0,
    package_path TEXT,
    summary TEXT,
    last_seen_sha TEXT NOT NULL,
    PRIMARY KEY (repo_index_id, path)
);

CREATE TABLE repo_symbols (
    id TEXT PRIMARY KEY,
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id),
    file_path TEXT NOT NULL,
    symbol_kind TEXT NOT NULL,             -- FUNCTION, CLASS, STRUCT, TRAIT, INTERFACE, MODULE, CONSTANT, TEST, COMPONENT
    name TEXT NOT NULL,
    qualified_name TEXT,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    signature TEXT,
    docstring TEXT,
    exported INTEGER NOT NULL DEFAULT 0,
    ref_count INTEGER NOT NULL DEFAULT 0,
    def_hash TEXT NOT NULL
);

CREATE TABLE repo_edges (
    id TEXT PRIMARY KEY,
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id),
    edge_kind TEXT NOT NULL,               -- IMPORTS, CALLS, IMPLEMENTS, EXTENDS, REFERENCES, TESTS, CONFIGURES
    src_symbol_id TEXT REFERENCES repo_symbols(id),
    dst_symbol_id TEXT REFERENCES repo_symbols(id),
    src_file_path TEXT NOT NULL,
    dst_file_path TEXT,
    dst_name TEXT,
    confidence REAL NOT NULL DEFAULT 0.5,
    evidence_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE repo_chunks (
    id TEXT PRIMARY KEY,
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id),
    file_path TEXT NOT NULL,
    symbol_id TEXT REFERENCES repo_symbols(id),
    chunk_kind TEXT NOT NULL,              -- SYMBOL, MODULE_REMAINDER, WINDOW, DOC, CONFIG, TEST
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    token_count INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    text TEXT NOT NULL
);

CREATE VIRTUAL TABLE repo_chunks_fts USING fts5(
    chunk_id UNINDEXED,
    text,
    symbol_names,
    tokenize = 'unicode61'
);

-- Optional semantic retrieval. Vectors are ordinary portable blobs in SQLite; when the
-- sqlite-vec feature is enabled, opensui-index may additionally maintain a rebuildable
-- vec0 shadow ANN index from this canonical table.
CREATE TABLE repo_chunk_embeddings (
    chunk_id TEXT NOT NULL REFERENCES repo_chunks(id),
    embedding_model TEXT NOT NULL,
    dimensions INTEGER NOT NULL,
    vector_f32 BLOB NOT NULL,              -- little-endian f32 array, length = dimensions * 4
    content_hash TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (chunk_id, embedding_model)
);

CREATE TABLE repo_recipes (
    id TEXT PRIMARY KEY,
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id),
    kind TEXT NOT NULL,                    -- BUILD, TEST, LINT, TYPECHECK, RUN_DEV, E2E, ANDROID, IOS, MIGRATION
    label TEXT NOT NULL,
    command TEXT NOT NULL,
    working_dir TEXT NOT NULL DEFAULT '.',
    source_file TEXT NOT NULL,
    confidence REAL NOT NULL DEFAULT 0.5,
    required INTEGER NOT NULL DEFAULT 0,
    last_verified_at TEXT,
    last_exit_code INTEGER,
    evidence_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE wiki_pages (
    id TEXT PRIMARY KEY,
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id),
    page_key TEXT NOT NULL,
    title TEXT NOT NULL,
    purpose TEXT NOT NULL,
    parent_page_id TEXT REFERENCES wiki_pages(id),
    body_md TEXT NOT NULL,
    diagram_mermaid TEXT,
    generated_by TEXT NOT NULL,            -- heuristic, llm:<provider>/<model>
    source_head_sha TEXT NOT NULL,
    stale INTEGER NOT NULL DEFAULT 0,
    generated_at TEXT NOT NULL,
    UNIQUE(repo_index_id, page_key)
);

CREATE TABLE wiki_page_sources (
    wiki_page_id TEXT NOT NULL REFERENCES wiki_pages(id),
    file_path TEXT NOT NULL,
    symbol_id TEXT REFERENCES repo_symbols(id),
    start_line INTEGER,
    end_line INTEGER,
    citation_note TEXT,
    PRIMARY KEY (wiki_page_id, file_path, start_line)
);

CREATE TABLE context_packs (
    id TEXT PRIMARY KEY,
    mission_item_id TEXT REFERENCES mission_items(id),
    repo_index_id TEXT REFERENCES repo_indexes(id),
    role TEXT NOT NULL,                    -- orchestrator, implementation, review, research, verification
    token_budget INTEGER NOT NULL,
    rendered_md TEXT NOT NULL,
    included_sources_json TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX ix_repo_symbols_name
    ON repo_symbols(repo_index_id, name, symbol_kind);

CREATE INDEX ix_repo_symbols_file
    ON repo_symbols(repo_index_id, file_path, start_line);

CREATE INDEX ix_repo_edges_src
    ON repo_edges(repo_index_id, src_symbol_id, edge_kind);

CREATE INDEX ix_repo_edges_dst
    ON repo_edges(repo_index_id, dst_symbol_id, edge_kind);

CREATE INDEX ix_repo_edges_files
    ON repo_edges(repo_index_id, src_file_path, dst_file_path);

CREATE INDEX ix_repo_chunks_file
    ON repo_chunks(repo_index_id, file_path, start_line);

CREATE INDEX ix_repo_chunk_embeddings_model
    ON repo_chunk_embeddings(embedding_model, dimensions);

CREATE INDEX ix_repo_recipes_lookup
    ON repo_recipes(repo_index_id, kind, required, confidence DESC);

CREATE INDEX ix_context_packs_item
    ON context_packs(mission_item_id, role, created_at);
```

## 11.5 Verification / Sandbox Evidence

```sql
CREATE TABLE environment_profiles (
    id TEXT PRIMARY KEY,
    repo_url TEXT NOT NULL,
    name TEXT NOT NULL,
    platform TEXT NOT NULL,                -- linux, macos, windows
    backend TEXT NOT NULL,                 -- LOCAL, DOCKER, SSH_REMOTE, MACOS_HOST
    config_path TEXT NOT NULL,             -- usually .opensui/environment.yaml
    config_hash TEXT NOT NULL,
    initialize_json TEXT NOT NULL DEFAULT '[]',
    maintenance_json TEXT NOT NULL DEFAULT '[]',
    knowledge_json TEXT NOT NULL DEFAULT '{}',
    capabilities_json TEXT NOT NULL DEFAULT '{}',
    secret_refs_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL DEFAULT 'UNPROBED', -- UNPROBED, PROBING, READY, DEGRADED, FAILED, DISABLED
    fingerprint TEXT,
    last_probed_at TEXT,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(repo_url, name, platform)
);

CREATE TABLE sandbox_sessions (
    id TEXT PRIMARY KEY,
    backend TEXT NOT NULL,                 -- LOCAL, DOCKER, SSH_REMOTE, MACOS_HOST, ANDROID_EMULATOR, BROWSER
    lease_key TEXT NOT NULL UNIQUE,
    environment_profile_id TEXT REFERENCES environment_profiles(id),
    capabilities_json TEXT NOT NULL DEFAULT '{}',
    worktree_path TEXT,
    status TEXT NOT NULL DEFAULT 'PREPARING', -- PREPARING, READY, BUSY, RELEASED, FAILED
    environment_fingerprint TEXT,
    created_at TEXT NOT NULL,
    released_at TEXT
);

-- Content-addressed artifact metadata. The artifact bytes live in the artifact store;
-- SQLite stores only verifiable references and retention metadata.
CREATE TABLE artifacts (
    id TEXT PRIMARY KEY,
    artifact_hash TEXT NOT NULL UNIQUE,    -- blake3:<hex>
    kind TEXT NOT NULL,                    -- SCREENSHOT, VIDEO, LOG, TRACE, DIFF, TEST_REPORT, RECORDING, ARCHIVE
    storage_uri TEXT NOT NULL,
    mime_type TEXT,
    byte_size INTEGER,
    verification_run_id TEXT REFERENCES verification_runs(id),
    mission_item_id TEXT REFERENCES mission_items(id),
    thread_id TEXT REFERENCES threads(id),
    created_by TEXT NOT NULL DEFAULT 'system',
    metadata_json TEXT NOT NULL DEFAULT '{}',
    expires_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE verification_runs (
    id TEXT PRIMARY KEY,
    mission_item_id TEXT REFERENCES mission_items(id),
    mission_attempt_id TEXT REFERENCES mission_attempts(id),
    thread_id TEXT REFERENCES threads(id),
    sandbox_session_id TEXT REFERENCES sandbox_sessions(id),
    executor TEXT NOT NULL,                -- WORKER_SELF, CONTROL_PLANE, EXTERNAL_CI, HUMAN
    run_kind TEXT NOT NULL,                -- COMMAND_SUITE, BROWSER_E2E, ANDROID_E2E, IOS_E2E, ADVERSARIAL_REVIEW, MIGRATION_DRY_RUN
    status TEXT NOT NULL DEFAULT 'QUEUED', -- QUEUED, RUNNING, PASSED, FAILED, CANCELLED, FLAKY
    base_sha TEXT,
    head_sha TEXT,
    environment_fingerprint TEXT,
    failure_fingerprint TEXT,
    summary TEXT,
    artifact_manifest_hash TEXT,
    started_at TEXT,
    finished_at TEXT,
    created_at TEXT NOT NULL
);

CREATE TABLE verification_assertions (
    id TEXT PRIMARY KEY,
    verification_run_id TEXT NOT NULL REFERENCES verification_runs(id),
    assertion_key TEXT NOT NULL,
    action_description TEXT NOT NULL,
    expected_declared_before TEXT NOT NULL,
    observed_result TEXT,
    status TEXT NOT NULL DEFAULT 'UNTESTED', -- PASSED, FAILED, UNTESTED, SKIPPED, FLAKY
    evidence_json TEXT NOT NULL DEFAULT '{}',
    started_at TEXT,
    finished_at TEXT,
    UNIQUE(verification_run_id, assertion_key)
);

CREATE TABLE review_findings (
    id TEXT PRIMARY KEY,
    mission_item_id TEXT REFERENCES mission_items(id),
    verification_run_id TEXT REFERENCES verification_runs(id),
    reviewer_attempt_id TEXT REFERENCES mission_attempts(id),
    severity TEXT NOT NULL,                -- INFO, LOW, MEDIUM, HIGH, CRITICAL
    kind TEXT NOT NULL,                    -- BUG, SECURITY, STYLE, ARCHITECTURE, TEST_GAP, FLAG
    file_path TEXT,
    line_start INTEGER,
    line_end INTEGER,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    fingerprint TEXT,                      -- normalized finding identity across autofix rounds
    confidence REAL NOT NULL DEFAULT 0.5,
    status TEXT NOT NULL DEFAULT 'OPEN',   -- OPEN, FIXED, DISMISSED, NEEDS_HUMAN
    fixed_by_attempt_id TEXT REFERENCES mission_attempts(id),
    created_at TEXT NOT NULL,
    resolved_at TEXT
);

CREATE INDEX ix_environment_profiles_repo
    ON environment_profiles(repo_url, status, platform);

CREATE INDEX ix_artifacts_verification_run
    ON artifacts(verification_run_id, kind, created_at);

CREATE INDEX ix_verification_runs_item_status
    ON verification_runs(mission_item_id, status, created_at);

CREATE INDEX ix_verification_assertions_run
    ON verification_assertions(verification_run_id, status);

CREATE INDEX ix_review_findings_item_status
    ON review_findings(mission_item_id, status, severity);

CREATE INDEX ix_review_findings_fingerprint
    ON review_findings(mission_item_id, fingerprint, status);
```

## 11.6 Migration Path จาก SPEC v2

Migration ควรทำแบบ additive-first และห้ามลบตารางเดิมใน migration เดียวกัน:

1. **Add new tables first** — สร้างตาราง v3 ทั้งหมดโดยไม่แตะ `parity_missions`, `parity_items`, `tickets` เดิม
2. **Copy with stable ids** — copy `parity_missions` → `missions` โดยคง `id` เดิม, ตั้ง `kind='CROSS_PLATFORM_PARITY_SYNC'`, ย้าย source/target repo URLs, branches, local paths, verify commands และ `last_synced_source_sha` ไปไว้ใน `config_json`; ย้าย merge policy/sync interval ไปไว้ใน `policy_json`
3. **Copy parity matrix** — copy `parity_items` → `mission_items` โดยใช้ `module_name` เป็น `item_key`, คง `id` เดิม, map status เดิมเป็น v3 status (`QUEUED→READY`, `CODING→IMPLEMENTING`, `VERIFYING→CONTROL_VERIFYING`, `IN_REVIEW→ADVERSARIAL_REVIEW`, `VERIFIED→DONE`, `OUT_OF_SYNC→READY`, `FAILED→FAILED`) และเก็บ `execution_order`, `source_paths_json`, `synced_source_sha`, `active_ticket_id` ไว้ใน `input_json`/`result_json` เพื่อ audit
4. **Resolve dependencies in Rust migration** — แปลง module names ใน `depends_on_json` เป็น rows ใน `mission_item_dependencies` ด้วย `item_key` lookup; ถ้าเจอชื่อ module ที่ไม่มี item ให้ fail migration ไม่ใช่เดา
5. **Generalize ticket linkage in SPEC v3** — schema ใหม่ของ `tickets` ควรแทนที่ `mission_id REFERENCES parity_missions(id)` และ `parity_item_id REFERENCES parity_items(id)` ด้วย `mission_id REFERENCES missions(id)` และ `mission_item_id REFERENCES mission_items(id)`; สำหรับฐานข้อมูลเดิมต้องทำ SQLite table-rebuild migration ตามปกติ แล้วค่อย drop compatibility constraint ใน release ถัดไป
6. **Link execution attempts** — work ใหม่ต้องเชื่อมผ่าน `mission_attempts.mission_item_id` + `mission_attempts.ticket_id` เสมอ เพื่อให้ ticket เป็น execution artifact ไม่ใช่ root truth ของ mission
7. **Read-only compatibility window** — คงตาราง legacy ไว้ read-only อย่างน้อยหนึ่ง release สำหรับ audit/rollback แต่ห้าม dual-write แบบไม่มี transaction เดียวกัน; ถ้าต้อง dual-write ให้เขียนผ่าน migration/backfill worker ที่ idempotent เท่านั้น

---

# 12. SPEC v3.0 Integration Plan — ส่วนที่ต้องเพิ่ม/แก้ใน Master Specification

1. **เปลี่ยนชื่อเอกสารเป็น v3.0 และ reframe vision** จาก "T3 Orchestration + OpenBot UX + Devin Active Engine" เป็น "Open Devin-Class Autonomous Engineering Platform with BYO Providers"
2. **Section 01:** ขยายตาราง Devin จากแค่ autonomous execution/closed-loop verification ให้ครบ Knowledge/Skills/Memory/DeepWiki/Computer Use/Confidence/Automations
3. **Section 03:** เพิ่มหัวข้อ **Shared Cognition Plane** — ทุก Full-Session Worker ข้ามค่ายต้องใช้ Context Pack, Directives, Memory และ Repo Wiki เดียวกัน
4. **Section 05:** แทนที่กรณีศึกษา iOS→Android ที่เป็น single-use-case ด้วย **Unified Autonomous Mission Framework** พร้อม mission types 5 แบบ และแสดง iOS→Android เป็น specialization ของ `CROSS_PLATFORM_PARITY_SYNC`
5. **Section 06:** เพิ่ม crates `opensui-knowledge`, `opensui-index`, `opensui-sandbox`, `opensui-verify` และ modules ใน `opensui-engine` ตาม Section 10 ของเอกสารนี้
6. **SQLite Schema:** เพิ่ม migrations/tables ตาม Section 11 พร้อม migration path จาก `parity_missions`/`parity_items` และ generalize `tickets` ให้ reference `missions`/`mission_items` แทน parity-specific tables
7. **Roadmap:** เพิ่ม Phase 3A/3B ก่อน Mission Engine เต็มรูปแบบ:
   - **Phase 3A — Cognition & Index Foundation:** directives/memory store, repo scanner/tree-sitter, recipes, context packs
   - **Phase 3B — Verification & Mission Generalization:** sandbox backends, evidence objects, confidence/stuck detection, mission abstraction + migrate parity

---

# 13. Engineering Invariants เพิ่มเติมสำหรับ OpenSUI v3.0

1. **Control-plane evidence beats worker testimony** — ห้าม mark verified จากคำสรุปของ worker อย่างเดียว
2. **No cross-provider cognition drift** — ทุก worker ที่ทำงาน item เดียวกันต้องใช้ context pack version เดียวกันหรือมี explicit invalidation event
3. **No secret persistence in cognition** — memory/knowledge/skill candidates ต้องผ่าน redaction scan; secrets ใช้ secret references เท่านั้น
4. **No silent organizational learning** — org/repo directives ต้องผ่าน approval หรืออยู่ใน PR/review trail
5. **No destructive autonomy by default** — production writes, destructive migrations, security-sensitive permission escalation ต้อง `Needs You` เสมอ
6. **No unbounded retry loop** — ทุก loop ต้องมี `max_retries`, backoff, fingerprint dedupe และ terminal escalation
7. **No pretend mobile verification** — ถ้าไม่มี Android emulator/macOS iOS capability ต้องรายงานเป็น capability blocker ไม่ใช่พูดว่า verify แล้ว
8. **No workflow nondeterminism in control plane** — scheduling/state transitions ต้อง replay ได้จาก SQLite + events; nondeterminismต้องอยู่ใน agent/LLM boundary เท่านั้น
9. **No prompt-only memory** — ทุก lesson/state ที่ต้องใช้ข้าม session ต้องเขียนลง durable Markdown/SQLite/artifact ไม่ใช่ค้างใน chat context
10. **No automatic trust in generated docs** — wiki pages ต้องมี source citations และ `source_head_sha`; stale docs ต้องถูก mark ชัดเจน

---

# 14. Key Risks / Open Questions

| Risk / Question | ผลกระทบ | ข้อเสนอแนวทางรับมือ |
| :--- | :--- | :--- |
| BYO subscriptions ไม่มี API embedding หรือ quota จำกัด | semantic search อาจใช้ไม่ได้ | baseline L0-L2 lexical+graph ต้องใช้งานได้โดยไม่มี embeddings; embeddings เป็น optional enhancement |
| sqlite-vec portability/extension loading | cross-platform install ยุ่งยาก | ทำ vector backend เป็น feature flag; fallback SQLite FTS5/Tantivy |
| Provider CLIs ไม่เปิดเผย fine-grained tool telemetry เท่ากัน | stuck detection ไม่ uniform | normalize events ที่มี และใช้ heartbeat/diff/error fingerprint ที่ control plane เห็นเองเป็นหลัก |
| Docker sandbox อาจไม่ตรง environment production | verification false confidence | environment profiles + external CI evidence weighting + blueprint-like `.opensui/environment.yaml` |
| Memory/Dreaming อาจเรียนรู้สิ่งผิดจาก user correction เดียว | knowledge pollution | scope classification, provenance, confidence, approval policy, quality feedback loop |
| DeepWiki-style generation อาจ hallucinate architecture | orientation ผิดพลาด | source citations mandatory, stale tracking, regenerate on diff, critical claims ต้อง link path:line |
| Parallel workers แก้ target paths ใกล้กัน | merge conflict/semantic conflict | target-path lock + dependency DAG + integration verification batch |
| Human takeover อาจขัดกับ agent writes | corruption/conflict | input/write lease + checkpoints before/after + reconciliation packet |

---

# 15. Source Inventory ที่ใช้ในการรีเสิร์ช

## Official Cognition / Devin Documentation

- Knowledge — https://docs.devin.ai/product-guides/knowledge
- Creating Playbooks — https://docs.devin.ai/product-guides/creating-playbooks
- Using Playbooks — https://docs.devin.ai/product-guides/using-playbooks
- Devin Skills — https://docs.devin.ai/product-guides/skills
- Devin Memory and Dreaming — https://docs.devin.ai/product-guides/memory
- Plugins and Customize — https://docs.devin.ai/product-guides/plugins
- DeepWiki — https://docs.devin.ai/work-with-devin/deepwiki
- Ask Devin — https://docs.devin.ai/work-with-devin/ask-devin
- Index a Repository — https://docs.devin.ai/onboard-devin/index-repo
- Devin Session Tools — https://docs.devin.ai/work-with-devin/devin-session-tools
- Computer Use — https://docs.devin.ai/work-with-devin/computer-use
- Testing & Video Recordings — https://docs.devin.ai/work-with-devin/testing-and-recordings
- Browser Previews — https://docs.devin.ai/work-with-devin/browser-previews
- Android Emulator Support — https://docs.devin.ai/onboard-devin/environment/android-emulation
- macOS / iOS Simulator Support — https://docs.devin.ai/onboard-devin/environment/macos-support
- Environment Blueprints — https://docs.devin.ai/onboard-devin/environment/blueprints
- Automations — https://docs.devin.ai/product-guides/automations
- Devin Bots — https://docs.devin.ai/work-with-devin/bots
- Advanced Capabilities / Managed Devins — https://docs.devin.ai/work-with-devin/advanced-capabilities
- Dynamic Workflows — https://docs.devin.ai/work-with-devin/dynamic-workflows
- Devin Review — https://docs.devin.ai/work-with-devin/devin-review
- Session Insights — https://docs.devin.ai/product-guides/session-insights
- Prompting Advice — https://docs.devin.ai/learn-about-devin/prompting
- Instructing Devin Effectively — https://docs.devin.ai/essential-guidelines/instructing-devin-effectively

## Cognition Blog / Research Articles

- Introducing Devin — https://cognition.com/blog/introducing-devin
- SWE-bench Technical Report — https://cognition.com/blog/swe-bench-technical-report
- Devin 2.0 — https://cognition.com/blog/devin-2
- Devin 2.1 — https://cognition.com/blog/devin-2-1
- Rebuilding Devin for Claude Sonnet 4.5 — https://cognition.com/blog/devin-sonnet-4-5-lessons-and-challenges
- Devin 2025 Performance Review — https://cognition.com/blog/devin-annual-performance-review-2025
- Verifying Agentic Development at Scale — https://cognition.com/blog/testing-development
- How Cognition Uses Devin to Build Devin — https://cognition.com/blog/how-cognition-uses-devin-to-build-devin
- Memory and Dreaming — https://devin.ai/blog/memory-and-dreaming
- Introducing Devin 2.2 — https://cognition.com/blog/introducing-devin-2-2

## Open Standards / Open-source References

- Agent Skills Specification — https://agentskills.io/specification
- Agent Memory Repo spec — https://raw.githubusercontent.com/AgentMemoryRepo/agentmemoryrepo/main/SPEC.md
- Tree-sitter documentation — https://tree-sitter.github.io/tree-sitter/
- Aider Repository Map — https://aider.chat/docs/repomap.html
- Sourcegraph Precise Code Navigation / SCIP — https://sourcegraph.com/docs/code-navigation/precise-code-navigation
- Tantivy Rust search engine — https://github.com/quickwit-oss/tantivy
- AIDotNet/OpenDeepWiki — https://github.com/AIDotNet/OpenDeepWiki

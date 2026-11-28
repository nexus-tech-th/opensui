# Research Notes: T3 Code (`pingdotgg/t3code`) Orchestrator V2 Architecture

เอกสารนี้รวบรวมผลการรีเสิร์ชสถาปัตยกรรมสาธารณะของ **T3 Code (`pingdotgg/t3code`)** โดยเฉพาะ **Orchestrator V2** เพื่อนำพฤติกรรมจุดแข็งมาออกแบบเป็นแกนหลักของ **OpenSUI (水)** และหลีกเลี่ยงจุดบกพร่องที่เคยเกิดขึ้นจริงใน Production

---

## 1. ทำไม "Subagent" ของ T3 Code ถึงเก่งกว่า Subagent ภายในของ Coding Harness?

จากการวิเคราะห์สถาปัตยกรรม Orchestrator V2 ของ `pingdotgg/t3code`:

1. **แยก Harness ออกจาก Control Plane (`Decoupled Provider Architecture`):**
   - T3 Code แยก **Control Plane (Thread, Queue, State, MCP, Worktree)** ออกจาก **Provider Adapter (`ProviderAdapterRegistry` / `ProviderInstanceRegistry`)** ที่ต่อกับ CLI จริงบนเครื่อง (Claude Code, Codex, OpenCode, Gemini, ACP)
2. **Full-Session Child Thread (`relationshipToParent: "subagent"`):**
   - เมื่อ Primary Orchestrator เรียก MCP tool **`delegate_task`** ระบบไม่ได้เรียก subagent แบบเบา ๆ ภายใน CLI ตัวเดิม แต่สร้าง **Child Thread เต็มรูปแบบ** ในฐานข้อมูลและสปอว์น Provider Session แยกต่างหาก (สามารถข้ามค่ายได้ เช่น Claude Code แม่สั่งแตก Claude Code ×2 + Codex ×1)
   - Child เริ่มจาก Prompt ที่สะอาด (**รับเฉพาะ `task` ไม่แบกประวัติแชตแม่**) ทำให้ทำงานได้แม่นยำและใช้ Context Window เต็มที่
3. **Control-Plane MCP Server Injection (`t3-code` MCP):**
   - ทุก Provider Session ที่รันภายใต้ T3 Code จะถูกแนบ Built-in MCP Server เข้าไปอัตโนมัติ ทำให้โมเดลต่างค่าย (Claude, Codex, Gemini, OpenCode) เรียกใช้เครื่องมือชุดเดียวกันได้ (`orchestrator_capabilities`, `delegate_task`, `task_status`, `task_cancel`, `t3_thread_read`, `t3_thread_send`, `t3_thread_transfer`, `t3_submit_output`)
4. **Zero-Polling Reactive Parent Wakeup (`finalizeAppOwnedSubagentTask`):**
   - Parent Orchestrator ติดตามสถานะลูกผ่าน `workState` (`working` → `waiting_for_children` → `result_available`)
   - เมื่อลูกทำงานเสร็จ (รวมถึงไม่มีลูกหลานของลูกค้างอยู่แล้ว) ฟังก์ชัน `finalizeAppOwnedSubagentTask` จะดึงข้อความสรุปสั้นตรงประเด็น (และ `output` หากมี `outputSchema`) แล้วส่ง Event `subagent_result` ปลุก Parent Thread ขึ้นมาทำงานต่อโดยอัตโนมัติ โดย Parent ไม่ต้องเสีย Token วน Poll
   - รองรับ `recordSubagentFollowup` เพื่อให้ follow-up turn บน child thread ยังคงปลุก parent กลับได้ถูกต้อง
5. **Cross-Model Review & Isolation:**
   - รองรับ `isolation: "shared" | "worktree"` เพื่อรันลูกหลายตัวพร้อมกันโดยไม่เขียนไฟล์ชนกัน
   - แยกงาน Review/Re-check เป็น `delegate_task` ใหม่เสมอ (เช่น ให้ Codex รีวิวโค้ดที่ Claude เขียน)
   - ล็อก **Permission Ceiling** ไม่ให้ลูกมีสิทธิ์สูงกว่าแม่ และใช้ `task_cancel` เพื่อ Cascade Cancel ลูกและหลานทั้งหมด

---

## 2. ทำไม T3 Code คุยแชตยาว ๆ แล้วเซสชันไม่หายและไม่หลอน?

จากการวิเคราะห์กลไกจัดการ Session & Context ใน `pingdotgg/t3code` พบ 6 กลไกที่ทำงานประสานกัน:

1. **App-Owned Durable Thread vs. Disposable Provider Session:**
   - ประวัติแชตและ State ทั้งหมดเก็บแบบ Append-Only Event Sourcing + Read Projections ใน SQLite (`statev2.sqlite`) ด้วย App-Owned ID
   - `ProviderSession` (ตัว CLI ที่รันอยู่) สามารถหยุด, พัก, รีสตาร์ต หรือสลับค่ายได้โดยที่ตัว `Thread` ไม่เคยหาย
2. **Orchestrator Context Hygiene ผ่าน Delegation:**
   - งานหนัก (อ่านไฟล์เยอะ ๆ, รันเทส, แก้บั๊กวนลูป) ถูกผลักออกไปอยู่ใน Child Threads และส่งกลับมาหาแชตหลักเฉพาะ **Summary สั้น ๆ** ทำให้แชตหลักกิน Context น้อยมาก
3. **Deterministic Budgeted Portable Handoff (`ContextHandoffServiceV2`):**
   - เมื่อต้องสลับค่าย (Claude ↔ Codex), ฟอร์กแชต, หรือไม่สามารถ `resumeSession` แบบ Native ได้ ระบบ **ไม่ได้พึ่งแค่ให้ AI สรุปความ** แต่ทำ **Budgeted History Selection** (ตั้งค่า `T3CODE_CONTEXT_HANDOFF_TOKEN_CAP` ดีฟอลต์ `16,000` tokens, ช่วง `1,024–64,000` tokens)
   - รักษา: คำสั่งตั้งต้น + ข้อความล่าสุดแบบ Verbatim (คง role และลำดับ) + สรุปผลคำสั่งและไฟล์ที่เปลี่ยน + ป้ายระบุประวัติที่ละไว้
   - ตัดทิ้ง: Raw tool-call payload ขนาดใหญ่, reasoning trace เฉพาะค่ายเดิม, และ attachments เก่า
4. **Context Window Metering + Auto/Idle Compaction (`ContextWindowSnapshot`, `IdleCompactionService`):**
   - มี Context Meter ติดตามปริมาณ Token เทียบเพดานโมเดลแบบ Real-time
   - สั่งบีบอัด (Pre-send หรือ Idle Compaction ก่อน Prompt Cache หมดอายุ) และมีปุ่ม `Compact now` โดย UI ยังคงแสดงประวัติแชตทั้งหมดต่อเนื่อง
5. **`freshContext` & `t3_thread_transfer` (`fork` / `merge_back`):**
   - `freshContext: true` ล้าง Provider Session ใหม่ใน Thread Shell เดิม (ใช้กับ `/clear` และ Scheduled Tasks)
   - `fork` แตก Side-Chat ไปสำรวจประเด็นย่อย และ `merge_back` ดึงเฉพาะข้อสรุป delta กลับมาเข้า Main Thread
6. **Per-Turn Hidden Git Checkpoints (`refs/t3/checkpoints/...`) + Pure Core / Outbox Pattern:**
   - บันทึก Snapshot โค้ดเป็น Hidden Git Ref ทุก Turn เพื่อรองรับ "Edit from here" / Rollback ทั้งแชตและโค้ด
   - Core State Machine คำนวณ State/Event แบบ Pure (ไม่ทำ I/O ตรง) แล้วส่ง Side Effects ให้ Outbox Workers ทำแบบ Async

---

## 3. Production Issues จริงของ T3 Code ที่ OpenSUI นำมาออกแบบป้องกันไว้ล่วงหน้า

| Issue / Area ใน `pingdotgg/t3code` | อาการที่เกิดจริง | การออกแบบป้องกันใน OpenSUI |
| :--- | :--- | :--- |
| **SQLite Write Amplification** | Commit ทีละ Token Event จน WAL โตและเขียนดิสก์หนักมาก | รวม Token Delta ใน Memory (`stream_batcher.rs`) แล้ว Flush เป็น Batch พร้อมตั้ง WAL + `temp_store = MEMORY` |
| **Worker Prompt Bloat** | ยัด `T3OrchestrationInstructions` เต็มชุดให้ Child Worker โมเดลเล็กจนช้าและหลง | แยก `runtime_instructions_profile` ชัดเจน (`orchestrator` vs lean `worker`) |
| **MCP Tool Namespace & Mid-Turn Reload** | ชื่อ tool prefix (`t3-code` vs `t3_code`) ไม่ตรงกันข้ามค่าย และการ reload MCP กลาง turn ทำ tool ที่รันอยู่พัง | Generate instruction ตามค่าย + Pin MCP schema ตลอดทั้ง Turn |
| **Idle Compaction & Reaper Timers** | Late `run.updated` จาก background child ไปรีเซ็ต timer ของ `IdleCompactionService` และ Idle Reaper เผลอฆ่า Session ที่กำลังรัน Turn ยาว | แยก `last_user_activity_at` / `last_turn_activity_at` / `last_background_wakeup_at` ออกจากกัน |
| **ACP Resume Regression** | หลัง Session โดน Reap หรือแอป Restart เผลอเรียก `newSession` แทน `resumeSession` (Context หาย) | เก็บ `provider_session_id` ใน SQLite เสมอ ลอง `resume_session` ก่อน และ fallback ด้วย **Portable Handoff** อัตโนมัติ |
| **Usage-Limit Recovery Bugs** | Auto-resume ปล่อยคิวค้าง, ปลอมข้อความเป็น `createdBy: "user"`, หรือยอมแพ้ถาวรเมื่อเจอ clock skew | แท็ก `created_by = 'system'`, Unpause คิวอัตโนมัติ และ Re-arm ด้วย Backoff |
| **Worktree Cleanup Safety** | ลบ Worktree ที่มีไฟล์ยังไม่ Commit หรือไม่รู้จัก Branch ที่ Squash-Merge ไปแล้ว | บังคับ Dirty-Check + Checkpoint Ref ก่อนลบ Worktree และตรวจ PR/Patch-ID |
| **Queue Bloat จาก Cron ซ้ำ** | งานตั้งเวลาปลุกซ้ำ ๆ เข้าคิวตอน Orchestrator ยุ่งจนคิวยาวไม่จบ | ใช้ `coalesce_key` ใน `mailbox_messages` เพื่อรวม/ตัดซ้ำ Routine Wake |

---

## 4. ช่องว่างสำคัญของ T3 Code ที่ OpenSUI เติมเต็ม

- **T3 Code เป็น Reactive Control Plane (มนุษย์ต้องสั่ง):** ถึงจะมี `schedule_task` และ `watch_pull_request` แต่แกนหลักยังออกแบบให้มนุษย์นั่งขับเคลื่อนและแตกงานใหญ่เอง
- **OpenSUI เป็น 24/7 Active Autonomous Platform:** ใช้ **24/7 Active Mission Engine** (Parity Matrix ใน SQLite + Zero-LLM Git Pre-Check Watcher + Closed-Loop Verification + Ephemeral Quiet Routines) มาเป็น "ผู้ขับเคลื่อนอัตโนมัติ" ที่คอยปลุก **Primary Orchestrator** ให้สั่งแตก Full-Session Cross-Provider Workers ทำงานและซิงค์โค้ดต่อเนื่องตลอด 24 ชั่วโมงโดยไม่ต้องเฝ้าหน้าจอ

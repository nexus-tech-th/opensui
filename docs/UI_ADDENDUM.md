# OpenSUI (水) v3.0 — Engineering & UI/UX Addendum (ข้อเสนอแนะเพิ่มเติมและพิมพ์เขียวหน้าจอสไตล์ OpenBot × 3D Sui Droplet)

เอกสารฉบับนี้เป็น **Addendum (ส่วนขยายและข้อเสนอแนะสำคัญ)** สำหรับแนบคู่กับ `OPENSUI_MASTER_SPEC.md (v3.0)` เพื่อส่งต่อให้ทีมพัฒนาและ AI Coding Agents ใช้ยึดเป็นข้อกำหนดบังคับทั้งในส่วน **หน้าตา UI/UX (ที่ต้องถอดโครงสร้างความน่ารักและใช้งานง่ายของ OpenBot มา 100% แล้วเปลี่ยนมาสคอตเป็น "น้องหยดน้ำ 3D")** และ **จุดระวังทางวิศวกรรม 5 ข้อ** ที่ห้ามตกหล่นตอนเขียนโค้ดจริง

## ส่วนที่ 1: พิมพ์เขียว UI/UX — "โครงหน้าจอ OpenBot 100% × มาสคอต 3D น้องหยดน้ำ (Sui Droplet)"

> **กฎเหล็กด้านดีไซน์ (Golden UI Rule):**
>
> ห้ามทำหน้าตาแอปออกมาเป็น Dashboard สาย DevOps/Admin ที่ดูแข็งทื่อมืดทึมเด็ดขาด!
>
> ให้ยึด **Layout, สัดส่วนพื้นที่, จังหวะแอนิเมชัน, การจัดกลุ่ม Sidebar, และสี Chat Bubble ของ [OpenBot (`openbot.run`)](https://openbot.run/) เป็นต้นแบบหลัก** แล้วแทนที่ตัวละครขนฟู (Bloub) ของเขาด้วย **"น้องหยดน้ำ 3 มิติ (3D Sui Droplet)"** ของเราแทน

### 1.1 การถอดโครงสร้างหน้าจอจาก OpenBot สู่ OpenSUI แบบจุดต่อจุด (1:1 Layout Mapping)

```
┌───────┬──────────────────────────┬─────────────────────────────────────────────────────────┐
│ Rail  │  Left Sidebar            │  Main Stage (Chat / Side Threads / Live Split Pane)     │
│ (56px)│  (260px - 300px)         │                                                         │
│       │                          │  ┌───────────────────────────────────────────────────┐  │
│  [💧] │  🔔 Needs You       (2)  │  │ [3D Droplet] Kori (Android Lead)    [Claude 4.5]  │  │
│  Home │  ──────────────────────  │  │ Tabs: [Main Chat] [🧵 Port Auth #1] [🧵 Fix CI] [+] │  │
│       │  ⚡ Working Now          │  └───────────────────────────────────────────────────┘  │
│  [📋] │   💧 Kori (Coding...)    │                                                         │
│ Tasks │   💧 Mizu (Verifying...) │  ┌─ Chat Stream (ย้อมสี Bubble ตามสีประจำตัวหยดน้ำ) ───┐  │
│       │  ──────────────────────  │  │                                                   │  │
│  [🔀] │  📌 Pinned Teammates     │  │  [💧 Kori] กำลังพอร์ตโมดูล 03_FEATURE_AUTH...      │  │
│ Flows │   💧 Aqua (iOS Watcher)  │  │   ├─ 🫧 Subagent: Codex Reviewer (Running 18s)     │  │
│       │   💧 Sora (PR Reviewer)  │  │   └─ ✅ Gradle testDebugUnitTest (42/42 passed)   │  │
│  [📊] │  ──────────────────────  │  │                                                   │  │
│ Quota │  📁 Folders (3 Levels)   │  │  ┌─ Needs Review Card ─────────────────────────┐  │  │
│       │   ▾ Mobile Parity Team   │  │  │ ✨ พอร์ตหน้า LoginScreen.kt เสร็จแล้ว (+210/-12)│  │  │
│  [⚙️] │     # ios-android-sync   │  │  │ [ดู 60s Review Guide]  [Approve & Open PR]  │  │  │
│ Setup │     💧 Kori              │  │  └─────────────────────────────────────────────┘  │  │
│       │   ▸ Backend Team         │  └───────────────────────────────────────────────────┘  │
│       │                          │  ┌─ Composer Bar ────────────────────────────────────┐  │
│       │  [+ Summon New Droplet]  │  │ พิมพ์สั่งงาน หรือ @เรียกหยดน้ำ... [🎙️] [Queue ▾] [Send] │  │
└───────┴──────────────────────────┴──┴───────────────────────────────────────────────────┴──┘

```

| องค์ประกอบ UI ของ OpenBot | วิธีนำมาใช้ใน OpenSUI (พร้อมอัปเกรดเป็นธีมหยดน้ำ 水) | 
| ----- | ----- | 
| **1. Left Navigation Rail + Nested Sidebar** | • ซ้ายสุดเป็นแถบไอคอนแคบ ๆ (Home/Chats, Tasks Hub, Flows/Playbooks, Quota & Usage, Server Settings) | 

• ถัดมาเป็น Sidebar รายชื่อน้องหยดน้ำและห้องแชต (Channels) ที่มี **Avatar ใหญ่เห็นชัด แถวกระชับ (Larger avatars, shorter rows)** เรียงตาม: ถาดด่วน **`Needs You`** ➔ **`Working Now`** ➔ **`Pinned`** ➔ **`Folders` (ซ้อนโฟลเดอร์ได้ 3 ระดับแบบ Drag & Drop)** |
| **2. มาสคอตหายใจได้ในทุกจุด (Living Breathing Avatars)** | • ใน OpenBot ตัวมาสคอตใน Sidebar, บนหัวแชต และใน Voice Pill จะขยับหายใจ (`breathing loop`) ตลอดเวลา

• ใน OpenSUI น้องหยดน้ำ 3D ทุกตัวใน Sidebar จะ**ลอยพอง-ยุบหายใจเบา ๆ กะพริบตา และหันตามเมาส์** ไม่ใช่รูป PNG นิ่ง ๆ พอตัวไหนกำลัง `CODING` ตัวใน Sidebar ก็จะเด้งดึ๋งเป็นเยลลี่และมีฟองอากาศผุดขึ้นมาให้เห็นทันที |
| **3. สีประจำตัว Agent ย้อมสี Chat Bubble (`avatarColor`)** | • ถอดฟีเจอร์ Per-agent colour ของ OpenBot: น้องหยดน้ำแต่ละตัวมีสี `primary_color` (`#rrggbb`) ของตัวเอง (เช่น ฟ้าใส, เขียวมิ้นต์, ม่วงลาเวนเดอร์, ชมพูพีช)

• สีนี้จะไปย้อม **กรอบข้อความ (Chat Bubble), แถบสถานะ, ป้ายชื่อ `@mention`, และสีการ์ด** ของหยดน้ำตัวนั้นโดยอัตโนมัติ ทำให้เวลาหยดน้ำ 4 ตัวคุยกันในห้อง Channel เดียวกัน คนอ่านแยกออกทันทีในเสี้ยววินาทีว่าใครพูด |
| **4. แถบ Thread Tabs บนหัวแชต (`Main Chat` + `Side Threads [+]`)** | • บนหัวห้องแชตของหยดน้ำแต่ละตัว มีแถบ Tab เรียงกัน: แท็บแรกคือ `Main Chat` ถัดไปคือ `Side Threads` (งานย่อยที่แยก `git worktree` ออกไปทำขนานกัน) พร้อมปุ่ม `[+]` และเมนู `"Branch from here"` บนข้อความใดก็ได้ |
| **5. พื้นหลังแชตมีชีวิต (Animated Water Backdrops)** | • OpenBot มีฟีเจอร์ตั้งค่า `Backdrops` (ฉากเคลื่อนไหวหรือภาพพื้นหลังนุ่ม ๆ หลังห้องแชต)

• OpenSUI เพิ่มฉากพื้นหลังธีมน้ำสุดละมุนให้เลือก เช่น **ผิวน้ำสะท้อนแสงแดดอ่อน ๆ (Caustics Ripple), บ่อน้ำพุร้อนยามค่ำคืน, หรือตู้ปลาหยดน้ำมินิมอล** (และปิดเป็นสีพื้นเรียบ ๆ ได้สำหรับคนชอบความคลีน) |
| **6. หน้าแต่งตัวและสร้าง Agent (3D Droplet Customizer & Prompt Creator)** | • เวลาสร้างหรือตั้งค่า Agent จะมีแถบเลือกแยกกันชัดเจน 4 แถวเหมือน OpenBot Issue #3152: **1. ทรงหยดน้ำ (Shape)** ➔ **2. เนื้อวัสดุ 3D (Aqua Glass / Jelly Slime / Plush Felt ขนฟู / Cyber Mercury)** ➔ **3. สีตัว & สีแกนพลังงาน (Color)** ➔ **4. หน้าตายิ้มแย้มเวลาปกติ (Friendly Resting Face) & พร็อพ (แว่น/หูฟัง/ใบบัว)** โดยทุกปุ่มแสดงพรีวิวหยดน้ำจิ๋วขยับได้สด ๆ |
| **7. โหมดหดร่างเป็น "Desk Pet / Dynamic Island Pill" บน Mac และมือถือ** | • เวลาเปิดแอปทิ้งไว้บน Mac (Tauri) สามารถย่อเป็น **Floating Water Droplet Widget** เล็ก ๆ มุมจอที่แสดงท่าทางของหยดน้ำแต่ละตัวแบบสด ๆ (กำลังคิด, กำลังรันเทส, หรือชูป้ายเรียก `Needs You`) คลิกที่ตัวหยดน้ำเพื่อเด้งเข้าห้องแชตของตัวนั้นได้ทันที |

### 1.2 ข้อกำหนดทางเทคนิคฝั่ง Frontend (`apps/web-ui`) เพื่อให้เรนเดอร์หยดน้ำ 3D ได้ 10+ ตัวพร้อมกันโดยไม่กินแบตมือถือ

1. **Single Shared WebGL2 Canvas + View Scissoring (`@react-three/drei <View>`):**

   * ห้ามสร้าง `<Canvas>` แยก 15 อันสำหรับหยดน้ำ 15 ตัวใน Sidebar เพราะเบราว์เซอร์จำกัดจำนวน WebGL Context (มักไม่เกิน 8–16 contexts)

   * **วิธีที่ถูกต้อง:** ใช้ `<Canvas>` กลางเพียง 1 ตัวคลุมทั้งหน้าจอ แล้วใช้เทคนิค `View` / Scissor Test วาดน้องหยดน้ำลงในช่อง Avatar ของ Sidebar, หัวแชต, และการ์ด Subagent ทำให้เรนเดอร์หยดน้ำ 3D 20 ตัวพร้อมกันได้ที่ 60–120 FPS โดยกิน GPU น้อยมาก

2. **Adaptive Frame Rate (ประหยัดแบต iPhone / MacBook):**

   * เมื่อน้องหยดน้ำอยู่ในสถานะ `IDLE` ให้ลดความถี่การวาด Breathing Loop เหลือ 24–30 FPS และเร่งเป็น 60–120 FPS เฉพาะตอนที่เมาส์เลื่อนผ่าน หรือตอนที่น้องกำลัง `CODING` / `VERIFYING` / `NEEDS_REVIEW`

## ส่วนที่ 2: ข้อเสนอแนะทางวิศวกรรม 5 ข้อที่ต้องเพิ่มเข้าใน `OPENSUI_MASTER_SPEC.md (v3.0)`

เพื่อให้สเปก v3.0 สมบูรณ์ไร้รอยต่อเมื่อส่งให้ทีมวิศวกรหรือ AI Coding Agent ลงมือสร้าง ให้เพิ่มเติม 5 ข้อกำหนดนี้เข้าไปในระบบ:

### 2.1 ระบบแชร์ Build Cache ข้าม `git worktree` (`shared_cache_mounts`)

* **ปัญหาที่ต้องป้องกัน:** เมื่อ Orchestrator แตก Full-Session Child 3–4 ตัวรันขนานกันในคนละ `git worktree` (เช่น พอร์ตแอป Android หรือคอมไพล์ Rust) หากแต่ละ Worktree แยกกันโหลด Dependencies หรือสร้างโฟลเดอร์ `target/` และ `.gradle/` ของตัวเอง พื้นที่ดิสก์บน Ubuntu Server จะเต็มภายในไม่กี่ชั่วโมง และเกิดปัญหา Lock ชนกัน

* **สิ่งที่ต้องเพิ่มใน `crates/opensui-worktree` และ `crates/opensui-sandbox`:**

  * เพิ่มฟีเจอร์ **`Shared Toolchain Cache Pool`** (`~/.opensui/caches/<ecosystem>/`)

  * สำหรับ **Rust:** ชี้ `CARGO_HOME` และใช้ `RUSTC_WRAPPER=sccache` (หรือ shared target cache) ข้าม Worktree

  * สำหรับ **Android / Gradle:** ชี้ `GRADLE_USER_HOME` ไปที่ Cache กลาง, บังคับใช้ `--no-daemon` หรือจำกัดจำนวน Gradle Daemon สูงสุดต่อเครื่อง, และเปิด `--build-cache`

  * สำหรับ **Node / Bun / pnpm:** ใช้ shared global store (`~/.bun/install/cache` หรือ `pnpm store path`) เพื่อให้การสั่ง `install` ใน Worktree ใหม่เป็น Hardlink ที่ใช้เวลาไม่ถึง 1 วินาที

### 2.2 ระบบล็อกอิน CLI แบบไร้หน้าจอจากมือถือ/Mac (`Headless OAuth Callback Tunneling`)

* **ปัญหาที่ต้องป้องกัน:** บน Ubuntu Server ที่รันแบบ Headless 24/7 (ไม่มีหน้าจอ Desktop) เวลาผู้ใช้ต้องการล็อกอิน Claude Code, Codex, หรือ Gemini CLI ด้วยแพ็กเกจรายเดือน ตัว CLI จะเปิดพอร์ต `http://127.0.0.1:<random_port>/callback` บนตัว Server แล้วรอรับ OAuth Redirect ซึ่งถ้าไม่มีหน้าจอบน Server จะกดล็อกอินไม่ได้เลย (ใน OpenBot เองก็ยังติดข้อจำกัดนี้ในเอกสารของเขาที่ระบุว่า *"a server with no desktop cannot complete this sign-in"*)

* **สิ่งที่ต้องเพิ่มใน `crates/opensui-acp` + `crates/opensui-connect`:**

  * สร้างระบบ **Zero-SSH OAuth Relay** ในหน้า `Settings > AI Providers` บนมือถือหรือ Mac:

  * เมื่อผู้ใช้กดปุ่ม **`[Sign in with Claude / ChatGPT / Google]`** ตัว `opensui-acp` บน Ubuntu Server จะสปอว์นกระบวนการล็อกอินของ CLI, ดักจับ Authorization URL และพอร์ต `127.0.0.1:<port>` ที่ CLI รอฟังอยู่

  * ส่ง Authorization URL ผ่านท่อเข้ารหัส `opensui-connect` มาเปิดหน้าเว็บล็อกอินบนมือถือหรือ Mac ของผู้ใช้

  * เมื่อล็อกอินเสร็จและเบราว์เซอร์กำลังจะ Redirect ไปที่ `http://127.0.0.1:<port>/callback?code=...` (หรือแสดงหน้าให้ก๊อปปี้ URL/Code) ตัวแอป OpenSUI บนมือถือ/Mac จะส่ง Callback Payload นั้นย้อนผ่านท่อ E2EE กลับไปยิงเข้า `127.0.0.1:<port>` บน Ubuntu Server ให้อัตโนมัติ **ทำให้ล็อกอินทุกค่ายจาก iPhone ได้เลยโดยไม่ต้องเปิด SSH Port Forwarding เอง!**

### 2.3 รายละเอียดอัลกอริทึม 4 ขั้นของ `CROSS_PLATFORM_PARITY_SYNC` (iOS ➔ Android Flagship Mission)

* **สิ่งที่ต้องขยายความใน `crates/opensui-engine/src/parity_engine.rs`:**
  เพื่อให้คนที่มาเขียนโค้ด `CROSS_PLATFORM_PARITY_SYNC` ทำออกมาได้ระดับเดียวกับที่เราคุยกัน ต้องล็อกลำดับการทำงาน 4 เฟสนี้ไว้ในสเปกของ `parity_engine.rs`:

  1. **Bottom-Up Layer Ordering:** เวลาสแกน Source Repo (เช่น iOS Swift) เพื่อสร้าง `mission_items` ห้ามแปลงหน้าจอ UI ก่อน แต่ต้องบังคับเรียงลำดับ DAG เป็น:

     * `Layer 0`: Project Scaffold, Gradle/Dependencies, Theme & Design Tokens

     * `Layer 1`: Core Utilities, Networking (`APIClient`), Storage & Auth Session

     * `Layer 2`: Domain Models, DTOs & Repository Interfaces

     * `Layer 3`: Feature Screens & ViewModels (ขั้นนี้แตกให้หยดน้ำหลายตัวรันขนานกันในคนละ Worktree ได้เต็มสูบ เพราะ `Layer 0–2` นิ่งแล้ว)

     * `Layer 4`: Navigation Graph Assembly & End-to-End Integration Tests

  2. **Explicit File-Pair Ledger (`source_paths` ↔ `target_paths`):** ทุก Item ต้องบันทึกคู่ไฟล์ให้ชัดเจน เช่น `["Features/Auth/LoginView.swift"]` ↔ `["feature/auth/LoginScreen.kt"]`

  3. **Zero-LLM Git Watcher Pre-Check:** ในโหมดเฝ้ายาม 24/7 ให้รัน `git fetch` + เทียบ SHA ด้วยโค้ด Rust ล้วนก่อนเสมอ ถ้า SHA ไม่เปลี่ยน ห้ามเรียก LLM เด็ดขาด (0 Token Burn)

  4. **Targeted Delta Sync Prompting:** เมื่อมี Commit ใหม่ใน iOS ให้ทำ `git diff <last_synced_sha>..HEAD` แล้วดึงเฉพาะแถวใน `mission_items` ที่มี `source_paths` ตรงกับไฟล์ที่เปลี่ยน มาเปิด Sync Ticket อัตโนมัติพร้อมแนบ Unified Diff ของฝั่ง iOS เข้าไปใน Context Pack

### 2.4 การส่งมอบชุดเอกสารวิจัยและ SQL Migrations (`docs/research/01..05.md`)

* ในส่วนหัวและหมวดที่ 09 ของ `OPENSUI_MASTER_SPEC.md (v3.0)` มีการอ้างอิงลิงก์ไปยังไฟล์:

  * `docs/RESEARCH_T3CODE.md`

  * `docs/research/01-connectivity-relay-mobile.md`

  * `docs/research/02-devin-active-engine.md`

  * `docs/research/03-github-pr-issue-lifecycle.md`

  * `docs/research/04-quota-cost-routing.md`

  * `docs/research/05-openbot-ux-security-roadmap.md`

* **ข้อควรระวังตอนส่งมอบงาน:** อย่าลืมแนบไฟล์ทั้ง 6 ไฟล์นี้ไปด้วยในโฟลเดอร์ `docs/` (หรือหากต้องการรวมเป็นไฟล์เดียว ให้เอา SQL DDL ของ `0001..0009` มาแปะไว้ในภาคผนวกท้าย `SPEC.md`) เพื่อไม่ให้ทีมพัฒนาคลิกลิงก์แล้วเจอ 404 ตอนกำลังจะเขียนไฟล์ SQLite Migrations

### 2.5 เติม `gemini --acp` และ `local (Ollama/vLLM)` ใน Phase 1 Launchpad

* ในหมวดที่ 10 หัวข้อ `5. จุดเริ่มต้นลงมือสร้างจริงทันที (Immediate Phase 1 Execution Launchpad)` บรรทัด `opensui-acp` ระบุไว้เพียง `claude`, `codex`, `opencode`, `mock`

* **สิ่งที่ควรปรับ:** เพิ่ม **`gemini` (`gemini --acp`)** และ **`local` (OpenAI-compatible / Ollama / vLLM)** เข้าไปในรายการ Adapter ตั้งแต่ Phase 1 เพื่อให้สอดคล้องกับตารางเปรียบเทียบในหมวด 01 และระบบ Local GPU Quota Probe ในหมวด 06

## ส่วนที่ 3: เช็กลิสต์สรุปสำหรับส่งให้ทีมพัฒนา (Developer Handoff Checklist)

เวลาส่งไฟล์ `OPENSUI_MASTER_SPEC.md (v3.0)` คู่กับไฟล์ `OPENSUI_V3_ADDENDUM_AND_UI_GUIDE.md` ฉบับนี้ให้ทีมพัฒนา สามารถก๊อปปี้ข้อความสั้น ๆ ด้านล่างนี้แนบไปได้เลยครับ:

> **บรีฟสรุปสำหรับทีมพัฒนา OpenSUI (水):**
>
> 1. **Architecture & Backend:** ยึดตาม `OPENSUI_MASTER_SPEC.md (v3.0)` (Rust 20-Crate Workspace + Pure Event/Outbox + Full-Session Cross-Provider Delegation + 6-Layer Continuity + Unified Missions + 20% Human Quota Reserve) พร้อมเก็บรายละเอียด **Shared Build Cache ข้าม Worktree** และ **Headless OAuth Callback Tunneling** ตามเอกสาร Addendum นี้
>
> 2. **UI/UX & 3D Mascot:** หน้าตาและ Layout ของแอปให้ถอดโครงสร้างที่คลีน อบอุ่น และใช้งานง่ายของ **OpenBot (`openbot.run`)** มาทั้งหมด (Left Rail + Nested Sidebar + Per-Agent Colored Chat Bubbles + Thread Tabs บนหัวแชต + ถาด `Needs You`) แต่เปลี่ยนตัวมาสคอตเป็น **"น้องหยดน้ำ 3 มิติ (3D Sui Droplet)"** ที่เรนเดอร์ด้วย WebGL2 / Three.js Shared Canvas มี 4 วัสดุ (`Aqua Glass`, `Jelly Slime`, `Plush Felt ขนฟู`, `Cyber Mercury`), หายใจและขยับตามสถานะจริง 15 ท่าทาง, และมีหยดน้ำลูกจิ๋ว (Orbital Mini-Droplets) โคจรรอบตัวแม่เวลาแตก Subagents ข้ามค่าย
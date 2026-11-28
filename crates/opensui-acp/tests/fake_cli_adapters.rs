use opensui_acp::{
    ClaudeCliAdapter, CodexCliAdapter, OpenCodeAcpAdapter, ProviderAdapter, ProviderTurnRequest,
};
use opensui_protocol::{AccessPolicy, RuntimeInstructionsProfile, SandboxTier};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

static PATH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
type DeltaLog = Arc<Mutex<Vec<String>>>;
type DeltaCallback = Arc<dyn Fn(String) + Send + Sync>;
fn sq(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}
fn write_fake(dir: &Path, name: &str, body: &str) {
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}
struct FakePath(Option<String>);
impl FakePath {
    fn install(dir: &Path) -> Self {
        let old = std::env::var("PATH").ok();
        std::env::set_var(
            "PATH",
            format!("{}:{}", dir.display(), old.clone().unwrap_or_default()),
        );
        Self(old)
    }
}
impl Drop for FakePath {
    fn drop(&mut self) {
        if let Some(v) = &self.0 {
            std::env::set_var("PATH", v)
        }
    }
}
fn request(workspace: PathBuf, tier: SandboxTier) -> ProviderTurnRequest {
    ProviderTurnRequest {
        thread_id: "thr".into(),
        agent_id: "agt".into(),
        provider: "test".into(),
        model: "test-model".into(),
        reasoning_effort: "medium".into(),
        working_dir: workspace,
        system_instructions: "system".into(),
        profile: RuntimeInstructionsProfile::Worker,
        resume_session_id: None,
        portable_handoff: None,
        turn_context_deltas: Vec::new(),
        prompt: "test prompt".into(),
        mcp_endpoint_url: Some("http://127.0.0.1:9999/mcp".into()),
        mcp_session_token: Some("secret-token-must-not-leak".into()),
        permission_ceiling: AccessPolicy::WorkspaceOnly,
        sandbox_tier: tier,
        on_delta: None,
    }
}
fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}
fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    let bin = ws.join(".fake-bin");
    std::fs::create_dir_all(&bin).unwrap();
    (tmp, ws, bin)
}
fn deltas() -> (DeltaLog, DeltaCallback) {
    let d = Arc::new(Mutex::new(Vec::new()));
    let c = Arc::clone(&d);
    (d, Arc::new(move |s| c.lock().unwrap().push(s)))
}

#[tokio::test]
async fn claude_fake_cli_streams_uses_valid_flags_and_secures_mcp_config() {
    let _g = PATH_LOCK.lock().await;
    let (_t, ws, bin) = fixture();
    let copy = sq(&ws.join("copied-mcp.json").to_string_lossy());
    write_fake(
        &bin,
        "claude",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$@" > argv.txt
cat > stdin.txt
MCP=""; prev=""; for a in "$@"; do [ "$prev" = "--mcp-config" ] && MCP="$a"; prev="$a"; done
if [ -n "$MCP" ]; then stat -c %a "$MCP" > mcp-mode.txt; printf '%s' "$MCP" > mcp-path.txt; cp "$MCP" {copy}; fi
printf '%s\n' '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Hello"}}]}}}}'
printf '%s\n' '{{"type":"assistant","message":{{"content":[{{"type":"text","text":"Hello world"}}]}}}}'
printf '%s\n' '{{"type":"result","session_id":"claude-session-1","result":"Hello world","usage":{{"input_tokens":11,"cache_read_input_tokens":7,"output_tokens":5}}}}'
"#
        ),
    );
    let _p = FakePath::install(&bin);
    let (d, cb) = deltas();
    let mut req = request(ws.clone(), SandboxTier::Tier0LocalTrusted);
    req.on_delta = Some(cb);
    let r = ClaudeCliAdapter.execute_turn(req).await.unwrap();
    assert_eq!(r.provider_session_id, "claude-session-1");
    assert_eq!(r.assistant_text, "Hello world");
    assert_eq!(
        (
            r.usage.uncached_input_tokens,
            r.usage.cached_input_tokens,
            r.usage.output_tokens
        ),
        (11, 7, 5)
    );
    assert_eq!(d.lock().unwrap().join(""), "Hello world");
    assert!(read(&ws.join("stdin.txt")).contains("test prompt"));
    let argv = read(&ws.join("argv.txt"));
    assert!(argv.contains("stream-json"));
    assert!(argv.contains("--verbose"));
    assert!(argv.contains("--strict-mcp-config"));
    assert!(argv.contains("plan"));
    assert!(!argv.contains("workspace-only"));
    assert_eq!(read(&ws.join("mcp-mode.txt")).trim(), "600");
    assert!(!read(&ws.join("copied-mcp.json")).contains("secret-token-must-not-leak"));
    assert!(!PathBuf::from(read(&ws.join("mcp-path.txt"))).exists());
}

#[tokio::test]
async fn codex_fake_cli_receives_stdin_streams_and_parses_usage() {
    let _g = PATH_LOCK.lock().await;
    let (_t, ws, bin) = fixture();
    write_fake(
        &bin,
        "codex",
        r#"#!/bin/sh
printf '%s\n' "$@" > argv.txt
cat > stdin.txt
printf '%s\n' '{"type":"thread.started","thread_id":"codex-session-1"}'
printf '%s\n' '{"type":"response.output_text.delta","delta":"codex "}'
printf '%s\n' '{"type":"response.output_text.delta","delta":"answer"}'
printf '%s\n' '{"type":"turn.completed","usage":{"input_tokens":13,"cached_input_tokens":3,"output_tokens":8}}'
"#,
    );
    let _p = FakePath::install(&bin);
    let (d, cb) = deltas();
    let mut req = request(ws.clone(), SandboxTier::Tier0LocalTrusted);
    req.permission_ceiling = AccessPolicy::AutonomousPr;
    req.on_delta = Some(cb);
    let r = CodexCliAdapter.execute_turn(req).await.unwrap();
    assert_eq!(r.provider_session_id, "codex-session-1");
    assert_eq!(r.assistant_text, "codex answer");
    assert_eq!(
        (
            r.usage.uncached_input_tokens,
            r.usage.cached_input_tokens,
            r.usage.output_tokens
        ),
        (13, 3, 8)
    );
    assert_eq!(d.lock().unwrap().join(""), "codex answer");
    assert!(read(&ws.join("stdin.txt")).contains("test prompt"));
    let argv = read(&ws.join("argv.txt"));
    assert!(argv.contains("--json"));
    assert!(argv.contains("--ignore-user-config"));
    assert!(argv.contains("--ignore-rules"));
    assert!(argv.contains("workspace-write"));
}

#[tokio::test]
async fn opencode_fake_cli_receives_positional_prompt_and_streams_json() {
    let _g = PATH_LOCK.lock().await;
    let (_t, ws, bin) = fixture();
    let copy = sq(&ws.join("copied-opencode.json").to_string_lossy());
    write_fake(
        &bin,
        "opencode",
        &format!(
            r#"#!/bin/sh
printf '%s\n' "$@" > argv.txt
if [ -n "$OPENCODE_CONFIG" ]; then stat -c %a "$OPENCODE_CONFIG" > config-mode.txt; printf '%s' "$OPENCODE_CONFIG" > config-path.txt; cp "$OPENCODE_CONFIG" {copy}; fi
printf '%s\n' '{{"type":"text","part":{{"text":"opencode answer"}},"sessionID":"oc-session-1"}}'
printf '%s\n' '{{"type":"usage","usage":{{"input_tokens":17,"output_tokens":9}}}}'
"#
        ),
    );
    let _p = FakePath::install(&bin);
    let (d, cb) = deltas();
    let mut req = request(ws.clone(), SandboxTier::Tier0LocalTrusted);
    req.on_delta = Some(cb);
    let r = OpenCodeAcpAdapter.execute_turn(req).await.unwrap();
    assert_eq!(r.provider_session_id, "oc-session-1");
    assert_eq!(r.assistant_text, "opencode answer");
    assert_eq!(d.lock().unwrap().join(""), "opencode answer");
    let argv = read(&ws.join("argv.txt"));
    assert!(argv.contains("--format"));
    assert!(argv.contains("json"));
    assert!(argv.contains("test prompt"));
    assert_eq!(read(&ws.join("config-mode.txt")).trim(), "600");
    assert!(!read(&ws.join("copied-opencode.json")).contains("secret-token-must-not-leak"));
    assert!(!PathBuf::from(read(&ws.join("config-path.txt"))).exists());
}

#[tokio::test]
async fn claude_fake_cli_executes_inside_tier1_bwrap_when_available() {
    let _g = PATH_LOCK.lock().await;
    if std::process::Command::new("which")
        .arg("bwrap")
        .output()
        .map(|o| !o.status.success())
        .unwrap_or(true)
    {
        return;
    }
    let (_t, ws, bin) = fixture();
    let marker = std::env::temp_dir().join(format!("opensui-bwrap-marker-{}", std::process::id()));
    std::fs::write(&marker, "x").unwrap();
    let mq = sq(&marker.to_string_lossy());
    write_fake(
        &bin,
        "claude",
        &format!(
            r#"#!/bin/sh
if [ -e {mq} ]; then visibility=host-visible; else visibility=bwrap-private-tmp; fi
printf '%s\n' "{{\"type\":\"result\",\"session_id\":\"tier1-session\",\"result\":\"$visibility\",\"usage\":{{\"input_tokens\":1,\"output_tokens\":1}}}}"
"#
        ),
    );
    let _p = FakePath::install(&bin);
    let r = ClaudeCliAdapter
        .execute_turn(request(ws, SandboxTier::Tier1OsSandbox))
        .await
        .unwrap();
    let _ = std::fs::remove_file(&marker);
    assert_eq!(r.assistant_text, "bwrap-private-tmp");
}

#[tokio::test]
async fn codex_resume_uses_valid_resume_subcommand_shape_without_sandbox_flag() {
    let _g = PATH_LOCK.lock().await;
    let (_t, ws, bin) = fixture();
    write_fake(
        &bin,
        "codex",
        r#"#!/bin/sh
printf '%s
' "$@" > argv.txt
cat >/dev/null
printf '%s
' '{"type":"thread.started","thread_id":"codex-resume-1"}'
printf '%s
' '{"type":"response.output_text.delta","delta":"resumed"}'
"#,
    );
    let _p = FakePath::install(&bin);
    let mut req = request(ws.clone(), SandboxTier::Tier0LocalTrusted);
    req.resume_session_id = Some("codex-resume-1".into());
    let r = CodexCliAdapter.execute_turn(req).await.unwrap();
    assert_eq!(r.provider_session_id, "codex-resume-1");
    let lines = read(&ws.join("argv.txt"));
    let argv: Vec<&str> = lines.lines().collect();
    assert_eq!(argv.first(), Some(&"exec"));
    assert_eq!(argv.get(1), Some(&"resume"));
    assert!(argv.contains(&"codex-resume-1"));
    assert!(!argv.contains(&"--sandbox"));
    assert_eq!(argv.last(), Some(&"-"));
}

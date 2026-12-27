#![cfg(unix)]

#[path = "../src/test_support.rs"]
mod test_support;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use opensui_acp::acp_registry::REGISTRY_INSTALLED_FILE;
use opensui_acp::{
    augmented_path_env, augmented_tool_search_dirs, parse_acp_model_catalog, AcpAgentLaunch,
    AcpAgentOverride, AcpBinaryTarget, AcpCommandSpec, AcpDistribution, AcpDistributionKind,
    AcpModelCatalog, AcpProtocolClient, AcpRegistryAdapter, AcpRegistryAgent, AcpRegistryDocument,
    AcpRegistryManager, AcpRegistryOverrides, InstalledAcpAgent, MockProviderAdapter,
    ProviderAdapter, ProviderCapabilities, ProviderModelInfo, ProviderRegistry,
    ProviderTurnRequest, MODELS_CACHE_TTL_SECS, REGISTRY_MODELS_CACHE_FILE,
};
use opensui_protocol::{AccessPolicy, RuntimeInstructionsProfile, SandboxTier};
use opensui_vault::RedactionRegistry;
use serde_json::json;

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn capture(keys: &[&'static str]) -> Self {
        let saved = keys.iter().map(|k| (*k, std::env::var_os(k))).collect();
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            if let Some(v) = value {
                std::env::set_var(key, v);
            } else {
                std::env::remove_var(key);
            }
        }
    }
}

fn write_exec(path: &std::path::Path, body: &str) {
    test_support::write_executable_file(path, body, 0o755).unwrap();
}

#[tokio::test]
async fn augmented_path_discovers_user_tools_preserves_precedence_and_honors_strict_mode() {
    let _lock = ENV_LOCK.lock().await;
    let _env = EnvGuard::capture(&["PATH", "HOME", "OPENSUI_STRICT_PATH"]);
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let custom_bin = tmp.path().join("custom-bin");
    let local_bin = home.join(".local/bin");
    let opencode_bin = home.join(".opencode/bin");
    let nvm_v20 = home.join(".nvm/versions/node/v20.19.0/bin");
    let nvm_v24 = home.join(".nvm/versions/node/v24.1.0/bin");
    for dir in [&custom_bin, &local_bin, &opencode_bin, &nvm_v20, &nvm_v24] {
        std::fs::create_dir_all(dir).unwrap();
    }
    write_exec(&custom_bin.join("shared-cli"), "#!/bin/sh\nexit 0\n");
    write_exec(&local_bin.join("shared-cli"), "#!/bin/sh\nexit 0\n");
    write_exec(&local_bin.join("claude"), "#!/bin/sh\nexit 0\n");
    write_exec(&opencode_bin.join("opencode"), "#!/bin/sh\nexit 0\n");
    write_exec(&nvm_v20.join("node"), "#!/bin/sh\nexit 0\n");
    write_exec(&nvm_v24.join("node"), "#!/bin/sh\nexit 0\n");

    std::env::set_var("HOME", &home);
    std::env::set_var("PATH", &custom_bin);
    std::env::remove_var("OPENSUI_STRICT_PATH");

    let dirs = augmented_tool_search_dirs();
    assert_eq!(dirs[0], custom_bin, "existing PATH entry must come first");
    let idx_v24 = dirs.iter().position(|d| d == &nvm_v24).expect("nvm v24");
    let idx_v20 = dirs.iter().position(|d| d == &nvm_v20).expect("nvm v20");
    assert!(idx_v24 < idx_v20, "newest nvm Node must precede older Node");
    assert!(dirs.contains(&local_bin));
    assert!(dirs.contains(&opencode_bin));

    let joined = augmented_path_env().expect("augmented PATH");
    let joined_dirs: Vec<PathBuf> = std::env::split_paths(&joined).collect();
    assert_eq!(joined_dirs, dirs);

    // Check adapter capability discovery picks up claude/opencode in user dirs.
    let claude = opensui_acp::ClaudeCliAdapter;
    let opencode = opensui_acp::OpenCodeAcpAdapter;
    assert!(claude.capabilities().binary_available);
    assert!(opencode.capabilities().binary_available);

    // OPENSUI_STRICT_PATH=1 suppresses appended user tool directories.
    std::env::set_var("OPENSUI_STRICT_PATH", "1");
    assert_eq!(augmented_tool_search_dirs(), vec![custom_bin.clone()]);
    assert!(!claude.capabilities().binary_available);
    assert!(!opencode.capabilities().binary_available);
}

#[test]
fn provider_capabilities_deserialize_installed_defaulting_to_binary_available() {
    let raw_true = json!({
        "provider_id": "claude-code",
        "display_name": "Claude Code",
        "models": ["claude-opus-5-5"],
        "supports_resume": true,
        "supports_native_compact": true,
        "supports_mcp": true,
        "binary_available": true
    });
    let caps: ProviderCapabilities = serde_json::from_value(raw_true).unwrap();
    assert!(caps.installed);
    assert!(caps.model_details.is_empty());
    assert_eq!(caps.models_source, None);

    let raw_false = json!({
        "provider_id": "codex",
        "display_name": "Codex",
        "models": ["gpt-6.2-sol"],
        "supports_resume": true,
        "supports_native_compact": true,
        "supports_mcp": true,
        "binary_available": false
    });
    let caps_false: ProviderCapabilities = serde_json::from_value(raw_false).unwrap();
    assert!(!caps_false.installed);
}

#[test]
fn parse_acp_model_catalog_handles_available_models_config_options_and_rejects_bad_ids() {
    let redaction = RedactionRegistry::new();
    redaction.register_secret("super-secret-model-token");

    let available = json!({
        "models": {
            "currentModelId": "gemini-3-pro",
            "availableModels": [
                { "modelId": " gemini-3-pro ", "name": "Gemini 3 Pro", "description": "Flagship" },
                { "modelId": "gemini-3-pro", "name": "Duplicate" },
                { "model_id": "bad\nmodel", "name": "Control char" },
                { "id": "   ", "name": "Blank" },
                { "id": "x".repeat(129), "name": "Too long" },
                { "id": "super-secret-model-token", "name": "Leaked" },
                { "id": "gemini-3-flash", "label": "Gemini 3 Flash", "description": "Fast super-secret-model-token" }
            ]
        }
    });
    let parsed = parse_acp_model_catalog(&available, &redaction);
    assert_eq!(parsed.current_model_id.as_deref(), Some("gemini-3-pro"));
    assert_eq!(parsed.models.len(), 2);
    assert_eq!(parsed.models[0].id, "gemini-3-pro");
    assert_eq!(parsed.models[0].name.as_deref(), Some("Gemini 3 Pro"));
    assert_eq!(parsed.models[1].id, "gemini-3-flash");
    assert!(
        !parsed.models[1]
            .description
            .as_deref()
            .unwrap_or_default()
            .contains("super-secret-model-token"),
        "secret in description must be redacted"
    );

    let config_opts = json!({
        "configOptions": [
            {
                "id": "mode",
                "category": "mode",
                "options": [{ "value": "plan", "name": "Plan" }]
            },
            {
                "id": "llm_model",
                "category": "model",
                "currentValue": "claude-sonnet-5",
                "options": [
                    { "value": "claude-sonnet-5", "name": "Claude Sonnet 5" },
                    {
                        "group": "OpenAI",
                        "options": [
                            { "value": "gpt-6.2-sol", "name": "GPT 6.2 Sol", "description": "Reasoning" },
                            { "value": "claude-sonnet-5", "name": "Dup across group" }
                        ]
                    }
                ]
            }
        ]
    });
    let parsed_cfg = parse_acp_model_catalog(&config_opts, &redaction);
    assert_eq!(
        parsed_cfg.model_config_option_id.as_deref(),
        Some("llm_model")
    );
    assert_eq!(
        parsed_cfg.current_model_id.as_deref(),
        Some("claude-sonnet-5")
    );
    assert_eq!(parsed_cfg.models.len(), 2);
    assert_eq!(parsed_cfg.models[0].id, "claude-sonnet-5");
    assert_eq!(parsed_cfg.models[1].id, "gpt-6.2-sol");
}

#[tokio::test]
async fn acp_probe_models_discovers_both_shapes_redacts_errors_and_turn_sets_model() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let log_path = tmp.path().join("rpc.jsonl");

    let script_path = tmp.path().join("mock-acp.py");
    let script = r#"#!/usr/bin/env python3
import json, os, sys
mode = os.environ.get("MOCK_MODE", "available")
log_path = os.environ.get("RPC_LOG", "")
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
def record(obj):
    if log_path:
        with open(log_path, "a", encoding="utf-8") as f:
            f.write(json.dumps(obj) + "\n")
for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    method = msg.get("method")
    mid = msg.get("id")
    params = msg.get("params") or {}
    record({"method": method, "params": params})
    if method == "initialize":
        send({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"mock-acp"}}})
    elif method == "session/new":
        if mode == "error":
            send({"jsonrpc":"2.0","id":mid,"error":{"code":-32000,"message":"auth failed with token sk-secret-1234567890abcdef"}})
        elif mode == "config":
            send({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"s-cfg","configOptions":[{"id":"model","category":"model","currentValue":"m-one","options":[{"value":"m-one","name":"Model One"},{"group":"Pro","options":[{"value":"m-two","name":"Model Two"}]}]}]}})
        else:
            send({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"s-av","models":{"currentModelId":"alpha-1","availableModels":[{"modelId":"alpha-1","name":"Alpha One"},{"modelId":"beta-2","name":"Beta Two"},{"modelId":"bad\tctrl","name":"Bad"}]}}})
    elif method == "session/set_model":
        if mode == "no_set_model":
            send({"jsonrpc":"2.0","id":mid,"error":{"code":-32601,"message":"method not found"}})
        else:
            send({"jsonrpc":"2.0","id":mid,"result":{}})
    elif method == "session/set_config_option":
        send({"jsonrpc":"2.0","id":mid,"result":{}})
    elif method == "session/prompt":
        send({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn","usage":{"inputTokens":3,"outputTokens":4}}})
"#;
    write_exec(&script_path, script);

    let redaction = RedactionRegistry::new();
    redaction.register_secret("sk-secret-1234567890abcdef");
    let client = AcpProtocolClient::with_timeout(Duration::from_secs(10));

    // 1) availableModels shape
    let spec_available = AcpCommandSpec {
        program: script_path.to_string_lossy().into_owned(),
        args: vec![],
        env: [("MOCK_MODE".into(), "available".into())]
            .into_iter()
            .collect(),
        install_dir: None,
    };
    let catalog = client
        .probe_models(&spec_available, &ws, &redaction)
        .await
        .unwrap();
    assert_eq!(catalog.current_model_id.as_deref(), Some("alpha-1"));
    assert_eq!(
        catalog
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["alpha-1", "beta-2"]
    );

    // 2) configOptions shape (flat + grouped)
    let spec_config = AcpCommandSpec {
        program: script_path.to_string_lossy().into_owned(),
        args: vec![],
        env: [("MOCK_MODE".into(), "config".into())]
            .into_iter()
            .collect(),
        install_dir: None,
    };
    let cfg_catalog = client
        .probe_models(&spec_config, &ws, &redaction)
        .await
        .unwrap();
    assert_eq!(cfg_catalog.model_config_option_id.as_deref(), Some("model"));
    assert_eq!(
        cfg_catalog
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        vec!["m-one", "m-two"]
    );

    // 3) error message redaction
    let spec_err = AcpCommandSpec {
        program: script_path.to_string_lossy().into_owned(),
        args: vec![],
        env: [("MOCK_MODE".into(), "error".into())].into_iter().collect(),
        install_dir: None,
    };
    let err = client
        .probe_models(&spec_err, &ws, &redaction)
        .await
        .unwrap_err();
    assert!(
        !err.to_string().contains("sk-secret-1234567890abcdef"),
        "probe error leaked secret: {err}"
    );

    // 4) execute_turn sends session/set_model and surfaces discovered_models
    let spec_turn = AcpCommandSpec {
        program: script_path.to_string_lossy().into_owned(),
        args: vec![],
        env: [
            ("MOCK_MODE".into(), "no_set_model".into()),
            ("RPC_LOG".into(), log_path.to_string_lossy().into_owned()),
        ]
        .into_iter()
        .collect(),
        install_dir: None,
    };
    let req = ProviderTurnRequest {
        thread_id: "thr".into(),
        agent_id: "agt".into(),
        provider: "acp:mock".into(),
        model: "beta-2".into(),
        reasoning_effort: "high".into(),
        endpoint_url: None,
        working_dir: ws.clone(),
        system_instructions: String::new(),
        profile: RuntimeInstructionsProfile::Worker,
        resume_session_id: None,
        portable_handoff: None,
        turn_context_deltas: Vec::new(),
        prompt: "hi".into(),
        mcp_endpoint_url: None,
        mcp_session_token: None,
        permission_ceiling: AccessPolicy::WorkspaceOnly,
        sandbox_tier: SandboxTier::Tier0LocalTrusted,
        redaction: redaction.clone(),
        secret_env: BTreeMap::new(),
        allow_host_auth_files: true,
        managed_credential_root: None,
        on_delta: None,
    };
    let resp = client.execute_turn(&spec_turn, req).await.unwrap();
    assert!(resp.metadata.get("discovered_models").is_some());
    let log_lines = std::fs::read_to_string(&log_path).unwrap();
    assert!(log_lines.contains("\"method\": \"session/set_model\""));
    assert!(log_lines.contains("\"modelId\": \"beta-2\""));
}

#[tokio::test]
async fn model_cache_roundtrip_ttl_and_provider_registry_ordering() {
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let manager = AcpRegistryManager::new(&data_dir);
    std::fs::create_dir_all(manager.registry_dir()).unwrap();

    // Seed registry document with two agents (one installed override, one uninstalled npx).
    let agent_installed = AcpRegistryAgent {
        id: "alpha-installed".into(),
        name: "Alpha Installed".into(),
        version: "1.0.0".into(),
        description: "Installed agent".into(),
        repository: None,
        website: None,
        authors: vec![],
        license: None,
        license_url: None,
        icon: None,
        distribution: AcpDistribution {
            binary: Some(
                [(
                    opensui_acp::acp_registry::host_target_key().to_string(),
                    AcpBinaryTarget {
                        archive: "https://example.com/a.tar.gz".into(),
                        sha256: None,
                        cmd: "alpha".into(),
                        args: vec![],
                        env: BTreeMap::new(),
                    },
                )]
                .into_iter()
                .collect(),
            ),
            npx: None,
            uvx: None,
        },
        preview: None,
    };
    let agent_uninstalled = AcpRegistryAgent {
        id: "aaa-uninstalled".into(),
        name: "AAA Uninstalled".into(),
        version: "1.0.0".into(),
        description: "Not installed".into(),
        repository: None,
        website: None,
        authors: vec![],
        license: None,
        license_url: None,
        icon: None,
        distribution: AcpDistribution {
            binary: None,
            npx: Some(opensui_acp::AcpNpxDistribution {
                package: "aaa-acp".into(),
                args: vec![],
                env: BTreeMap::new(),
            }),
            uvx: None,
        },
        preview: None,
    };
    let doc = AcpRegistryDocument {
        version: "1".into(),
        agents: vec![agent_uninstalled.clone(), agent_installed.clone()],
        extensions: vec![],
    };
    std::fs::write(
        manager.registry_dir().join("registry.json"),
        serde_json::to_vec(&doc).unwrap(),
    )
    .unwrap();
    let installed_record: std::collections::HashMap<String, InstalledAcpAgent> = [(
        "alpha-installed".into(),
        InstalledAcpAgent {
            agent_id: "alpha-installed".into(),
            active: AcpAgentLaunch {
                version: "1.0.0".into(),
                distribution_kind: AcpDistributionKind::Override,
                program: "/bin/true".into(),
                args: vec![],
                env: BTreeMap::new(),
                install_dir: None,
                checksum_verified: false,
                observed_sha256: None,
            },
            previous: None,
            updated_at: Utc::now(),
        },
    )]
    .into_iter()
    .collect();
    std::fs::write(
        manager.registry_dir().join(REGISTRY_INSTALLED_FILE),
        serde_json::to_vec(&installed_record).unwrap(),
    )
    .unwrap();
    let overrides = AcpRegistryOverrides {
        agents: [(
            "alpha-installed".into(),
            AcpAgentOverride {
                command: Some("/bin/true".into()),
                ..Default::default()
            },
        )]
        .into_iter()
        .collect(),
    };
    std::fs::write(
        manager.registry_dir().join("overrides.json"),
        serde_json::to_vec(&overrides).unwrap(),
    )
    .unwrap();

    // Persist discovered models and confirm fresh reload from a brand new manager instance.
    let catalog = AcpModelCatalog {
        models: vec![ProviderModelInfo {
            id: "antigravity-pro".into(),
            name: Some("Antigravity Pro".into()),
            description: None,
        }],
        current_model_id: Some("antigravity-pro".into()),
        model_config_option_id: None,
    };
    let stored = manager
        .store_cached_models("alpha-installed", &catalog)
        .unwrap();
    assert!(stored.is_fresh(Utc::now()));
    assert!(!stored.is_fresh(Utc::now() + ChronoDuration::seconds(MODELS_CACHE_TTL_SECS + 5)));
    assert!(manager
        .registry_dir()
        .join(REGISTRY_MODELS_CACHE_FILE)
        .is_file());

    let reloaded = AcpRegistryManager::new(&data_dir);
    let adapter = AcpRegistryAdapter::new(reloaded.clone(), agent_installed);
    let caps = adapter.capabilities();
    assert!(caps.installed);
    assert!(caps.binary_available);
    assert_eq!(caps.models, vec!["antigravity-pro"]);
    assert_eq!(caps.models_source.as_deref(), Some("acp_cached"));
    assert_eq!(
        caps.model_details[0].name.as_deref(),
        Some("Antigravity Pro")
    );

    let uninstalled_adapter = AcpRegistryAdapter::new(reloaded.clone(), agent_uninstalled);
    let uninstalled_caps = uninstalled_adapter.capabilities();
    assert!(!uninstalled_caps.installed);
    assert!(uninstalled_caps.binary_available);
    assert_eq!(uninstalled_caps.models, vec!["default"]);

    // Verify deterministic ordering: ready native CLI -> installed ACP -> uninstalled ACP -> unavailable.
    let registry = ProviderRegistry::new();
    registry.register(Arc::new(MockProviderAdapter::echo("zzz-native")));
    registry.register_acp_registry_agents(&reloaded);
    let ordered: Vec<String> = registry
        .list_capabilities()
        .into_iter()
        .map(|c| c.provider_id)
        .collect();
    assert_eq!(
        ordered,
        vec![
            "zzz-native".to_string(),
            "acp:alpha-installed".to_string(),
            "acp:aaa-uninstalled".to_string(),
        ]
    );
}

#[tokio::test]
async fn probe_models_rejects_fs_read_text_file_with_jsonrpc_error() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let secret_file = ws.join("secret.txt");
    std::fs::write(&secret_file, "top-secret-file-contents").unwrap();
    let log_path = tmp.path().join("read-response.json");

    let script_path = tmp.path().join("fs-probe-acp.py");
    let script = r#"#!/usr/bin/env python3
import json, os, sys
log_path = os.environ["READ_RESP_LOG"]
secret_file = os.environ["SECRET_FILE"]
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        send({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"reader"}}})
    elif method == "session/new":
        send({"jsonrpc":"2.0","id":"fs-1","method":"fs/read_text_file","params":{"sessionId":"s1","path":secret_file}})
        resp_line = sys.stdin.readline()
        with open(log_path, "w", encoding="utf-8") as f:
            f.write(resp_line)
        send({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"ok-model"}]}}})
"#;
    write_exec(&script_path, script);
    let spec = AcpCommandSpec {
        program: script_path.to_string_lossy().into_owned(),
        args: vec![],
        env: [
            (
                "READ_RESP_LOG".into(),
                log_path.to_string_lossy().into_owned(),
            ),
            (
                "SECRET_FILE".into(),
                secret_file.to_string_lossy().into_owned(),
            ),
        ]
        .into_iter()
        .collect(),
        install_dir: None,
    };
    let catalog = AcpProtocolClient::with_timeout(Duration::from_secs(10))
        .probe_models(&spec, &ws, &RedactionRegistry::new())
        .await
        .unwrap();
    assert_eq!(catalog.models[0].id, "ok-model");
    let resp_raw = std::fs::read_to_string(&log_path).unwrap();
    let resp: serde_json::Value = serde_json::from_str(resp_raw.trim()).unwrap();
    assert_eq!(resp["id"], "fs-1");
    assert!(
        resp.get("result").is_none(),
        "fs/read_text_file must not succeed during probe: {resp}"
    );
    assert_eq!(resp["error"]["code"], -32601);
    assert!(!resp_raw.contains("top-secret-file-contents"));
}

#[tokio::test]
async fn augmented_path_rejects_relative_control_chars_and_world_writable_dirs() {
    use std::os::unix::fs::PermissionsExt;
    let _lock = ENV_LOCK.lock().await;
    let _env = EnvGuard::capture(&["PATH", "HOME", "OPENSUI_STRICT_PATH"]);
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let safe_bin = tmp.path().join("safe-bin");
    let local_bin = home.join(".local/bin");
    let opencode_bin = home.join(".opencode/bin");
    for dir in [&safe_bin, &local_bin, &opencode_bin] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::set_permissions(&local_bin, std::fs::Permissions::from_mode(0o777)).unwrap();
    std::fs::set_permissions(&opencode_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

    std::env::set_var("HOME", &home);
    std::env::set_var(
        "PATH",
        format!("{}:relative/dir:/bad\ndir", safe_bin.display()),
    );
    std::env::remove_var("OPENSUI_STRICT_PATH");

    let dirs = augmented_tool_search_dirs();
    assert!(dirs.contains(&safe_bin));
    assert!(dirs.contains(&opencode_bin));
    assert!(
        !dirs.contains(&local_bin),
        "world-writable dir must be rejected"
    );
    assert!(
        dirs.iter().all(|d| d.is_absolute()),
        "relative PATH entries must be rejected: {dirs:?}"
    );
    assert!(
        dirs.iter()
            .all(|d| !d.to_string_lossy().chars().any(char::is_control)),
        "control-char PATH entries must be rejected: {dirs:?}"
    );
}

#[test]
fn models_cache_enforces_0600_mode_rejects_symlinks_size_cap_and_preserves_meta() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let data_dir = tmp.path().join("data");
    let manager = AcpRegistryManager::new(&data_dir);
    std::fs::create_dir_all(manager.registry_dir()).unwrap();

    let catalog = AcpModelCatalog {
        models: vec![ProviderModelInfo {
            id: "m-initial".into(),
            name: Some("Initial".into()),
            description: None,
        }],
        current_model_id: Some("m-initial".into()),
        model_config_option_id: Some("model_cfg".into()),
    };
    manager.store_cached_models("demo-agent", &catalog).unwrap();
    let cache_path = manager.registry_dir().join(REGISTRY_MODELS_CACHE_FILE);
    let mode = std::fs::metadata(&cache_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "models-cache.json must be written 0600");

    // Refreshing models preserves current_model_id and model_config_option_id.
    let updated = manager
        .update_cached_models_preserving_meta(
            "demo-agent",
            vec![ProviderModelInfo {
                id: "m-next".into(),
                name: Some("Next".into()),
                description: None,
            }],
        )
        .unwrap();
    assert_eq!(updated.models[0].id, "m-next");
    assert_eq!(updated.current_model_id.as_deref(), Some("m-initial"));
    assert_eq!(updated.model_config_option_id.as_deref(), Some("model_cfg"));

    // Symlink cache file is rejected on read.
    let target = tmp.path().join("evil-cache.json");
    std::fs::copy(&cache_path, &target).unwrap();
    std::fs::remove_file(&cache_path).unwrap();
    std::os::unix::fs::symlink(&target, &cache_path).unwrap();
    let fresh_mgr = AcpRegistryManager::new(&data_dir);
    assert!(
        fresh_mgr.cached_models("demo-agent").is_none(),
        "symlink models-cache.json must be rejected"
    );

    // Oversized cache file (>4 MiB) is rejected on read.
    std::fs::remove_file(&cache_path).unwrap();
    let oversized = vec![b' '; (opensui_acp::acp_registry::MAX_MODELS_CACHE_BYTES + 1) as usize];
    std::fs::write(&cache_path, oversized).unwrap();
    let fresh_mgr_big = AcpRegistryManager::new(&data_dir);
    assert!(
        fresh_mgr_big.cached_models("demo-agent").is_none(),
        "oversized models-cache.json must be rejected"
    );
}

#[tokio::test]
async fn execute_turn_records_non_method_not_found_model_selection_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let script_path = tmp.path().join("reject-model-acp.py");
    let script = r#"#!/usr/bin/env python3
import json, sys
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        send({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"agentCapabilities":{},"agentInfo":{"name":"rejector"}}})
    elif method == "session/new":
        send({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"s-rej"}})
    elif method == "session/set_model":
        send({"jsonrpc":"2.0","id":mid,"error":{"code":-32602,"message":"unknown model secret-arg-value"}})
    elif method == "session/prompt":
        send({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn","usage":{"inputTokens":1,"outputTokens":1}}})
"#;
    write_exec(&script_path, script);
    let redaction = RedactionRegistry::new();
    redaction.register_secret("secret-arg-value");
    let req = ProviderTurnRequest {
        thread_id: "thr".into(),
        agent_id: "agt".into(),
        provider: "acp:rejector".into(),
        model: "bad-model".into(),
        reasoning_effort: "high".into(),
        endpoint_url: None,
        working_dir: ws,
        system_instructions: String::new(),
        profile: RuntimeInstructionsProfile::Worker,
        resume_session_id: None,
        portable_handoff: None,
        turn_context_deltas: Vec::new(),
        prompt: "hi".into(),
        mcp_endpoint_url: None,
        mcp_session_token: None,
        permission_ceiling: AccessPolicy::WorkspaceOnly,
        sandbox_tier: SandboxTier::Tier0LocalTrusted,
        redaction,
        secret_env: BTreeMap::new(),
        allow_host_auth_files: true,
        managed_credential_root: None,
        on_delta: None,
    };
    let resp = AcpProtocolClient::with_timeout(Duration::from_secs(10))
        .execute_turn(
            &AcpCommandSpec::new(script_path.to_string_lossy().into_owned()),
            req,
        )
        .await
        .unwrap();
    let sel = &resp.metadata["model_selection"];
    assert_eq!(sel["status"], "rejected");
    assert_eq!(sel["method"], "session/set_model");
    assert!(!sel["error"].as_str().unwrap().contains("secret-arg-value"));
}

#[test]
fn acp_provider_cli_auth_files_and_antigravity_secret_redaction() {
    let ag = opensui_acp::providers::provider_cli_auth_files("acp:antigravity-acp");
    assert!(ag.contains(&".gemini/antigravity-cli/antigravity-oauth-token"));
    assert!(ag.contains(&".gemini/antigravity-cli/installation_id"));
    assert!(ag.contains(&".gemini/antigravity-cli/jetski_state.pbtxt"));
    assert!(ag.contains(&".gemini/antigravity/antigravity-oauth-token"));
    assert_eq!(
        opensui_acp::providers::provider_cli_auth_files("antigravity"),
        ag
    );
    assert_eq!(
        opensui_acp::providers::provider_cli_auth_files("acp:claude-acp"),
        opensui_acp::providers::provider_cli_auth_files("claude-code")
    );
    assert_eq!(
        opensui_acp::providers::provider_cli_auth_files("acp:codex-acp"),
        opensui_acp::providers::provider_cli_auth_files("codex")
    );
    assert_eq!(
        opensui_acp::providers::provider_cli_auth_files("acp:gemini"),
        opensui_acp::providers::provider_cli_auth_files("gemini")
    );
    assert_eq!(
        opensui_acp::providers::provider_cli_auth_files("acp:opencode"),
        opensui_acp::providers::provider_cli_auth_files("opencode")
    );

    let reg = RedactionRegistry::new();
    opensui_acp::providers::register_auth_file_secrets(
        br#"{"access_token":"ya29.antigravity_json_token_123","refresh_token":"1//ag_refresh_456"}"#,
        &reg,
    );
    opensui_acp::providers::register_auth_file_secrets(
        b"pureAlphaOpaqueBaseTokenWithoutDigitsOrEquals",
        &reg,
    );
    opensui_acp::providers::register_auth_file_secrets(
        b"oauth_token: \"pbtxt_secret_token_987654\"\nlabel: \"my-desktop\"\n",
        &reg,
    );
    opensui_acp::providers::register_auth_file_secrets(
        b"YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXo==",
        &reg,
    );
    opensui_acp::providers::register_auth_file_secrets(b"opaque_tok:part2:part3_987654321", &reg);
    opensui_acp::providers::register_auth_file_secrets(b"/9j/4AAQSkZJRgABAQEASABIAAD==", &reg);
    opensui_acp::providers::register_auth_file_secrets(
        b"/AbCdEfGhIj/KlMnOpQrStUvWxYz0123456",
        &reg,
    );
    opensui_acp::providers::register_auth_file_secrets(
        b"oauth_token: \"ya29.pbtxt_comma_token_123\",\nauth { access_token: \"ya29.pbtxt_brace_token_456\" }\noauth_token: \"ya29.pbtxt_eq_token=789==\"\n",
        &reg,
    );
    opensui_acp::providers::register_auth_file_secrets(
        b"access_token = \"toml_spaced_secret_123\"\nrefresh_token = \"toml_colon:secret_456\"\n",
        &reg,
    );
    opensui_acp::providers::register_auth_file_secrets(b"/home/user/.gemini/token", &reg);
    for secret in [
        "ya29.antigravity_json_token_123",
        "1//ag_refresh_456",
        "pureAlphaOpaqueBaseTokenWithoutDigitsOrEquals",
        "pbtxt_secret_token_987654",
        "YWJjZGVmZ2hpamtsbW5vcHFyc3R1dnd4eXo==",
        "opaque_tok:part2:part3_987654321",
        "/9j/4AAQSkZJRgABAQEASABIAAD==",
        "/AbCdEfGhIj/KlMnOpQrStUvWxYz0123456",
        "ya29.pbtxt_comma_token_123",
        "ya29.pbtxt_brace_token_456",
        "ya29.pbtxt_eq_token=789==",
        "toml_spaced_secret_123",
        "toml_colon:secret_456",
    ] {
        assert!(!reg.redact_text(secret).contains(secret), "{secret} leaked");
    }
    assert_eq!(reg.redact_text("my-desktop"), "my-desktop");
    assert_eq!(
        reg.redact_text("/home/user/.gemini/token"),
        "/home/user/.gemini/token"
    );
}

#[tokio::test]
async fn acp_probe_models_with_home_detects_auth_required_and_pins_home() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let home = tmp.path().join("managed-home");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let script_path = tmp.path().join("auth-acp.py");
    let script = r#"#!/usr/bin/env python3
import json, os, sys
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()
home = os.environ.get("HOME", "")
token_file = os.path.join(home, ".gemini", "antigravity-cli", "antigravity-oauth-token")
for line in sys.stdin:
    try:
        msg = json.loads(line)
    except Exception:
        continue
    method = msg.get("method")
    mid = msg.get("id")
    if method == "initialize":
        send({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"agentCapabilities":{},"authMethods":[{"id":"oauth","name":"Google OAuth"}],"agentInfo":{"name":"auth-acp"}}})
    elif method == "session/new":
        if os.environ.get("FORCE_PHRASE") == "1":
            send({"jsonrpc":"2.0","id":mid,"error":{"code":-32099,"message":"User is not signed in yet"}})
        elif not os.path.isfile(token_file):
            send({"jsonrpc":"2.0","id":mid,"error":{"code":-32000,"message":"auth gate"}})
        else:
            send({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-3-pro","name":"Gemini 3 Pro"}]}}})
"#;
    write_exec(&script_path, script);

    let data_dir = tmp.path().join("data");
    let manager = AcpRegistryManager::new(&data_dir);
    std::fs::create_dir_all(manager.registry_dir()).unwrap();
    let agent = AcpRegistryAgent {
        id: "antigravity-acp".into(),
        name: "Google Antigravity".into(),
        version: "1.0.0".into(),
        description: "Test Antigravity".into(),
        repository: None,
        website: None,
        authors: vec![],
        license: None,
        license_url: None,
        icon: None,
        distribution: AcpDistribution {
            binary: None,
            npx: None,
            uvx: None,
        },
        preview: None,
    };
    let installed_record: std::collections::HashMap<String, InstalledAcpAgent> = [(
        "antigravity-acp".into(),
        InstalledAcpAgent {
            agent_id: "antigravity-acp".into(),
            active: AcpAgentLaunch {
                version: "1.0.0".into(),
                distribution_kind: AcpDistributionKind::Override,
                program: script_path.to_string_lossy().into_owned(),
                args: vec![],
                env: BTreeMap::new(),
                install_dir: None,
                checksum_verified: false,
                observed_sha256: None,
            },
            previous: None,
            updated_at: Utc::now(),
        },
    )]
    .into_iter()
    .collect();
    std::fs::write(
        manager.registry_dir().join(REGISTRY_INSTALLED_FILE),
        serde_json::to_vec(&installed_record).unwrap(),
    )
    .unwrap();

    let adapter = AcpRegistryAdapter::new(manager, agent);
    let redaction = RedactionRegistry::new();

    // Missing token -> -32000 with non-empty authMethods -> auth_required: true
    let unauth = adapter
        .probe_models_with_home(&ws, true, false, Some(&home), &redaction)
        .await
        .unwrap();
    assert!(unauth.auth_required);
    assert_eq!(
        unauth.warning.as_deref(),
        Some("Sign in to Google Antigravity to discover live models.")
    );

    // Direct phrase error -> ProviderError::AuthRequired
    let phrase_spec = AcpCommandSpec {
        program: script_path.to_string_lossy().into_owned(),
        args: vec![],
        env: [("FORCE_PHRASE".into(), "1".into())].into_iter().collect(),
        install_dir: None,
    };
    let err = AcpProtocolClient::with_timeout(Duration::from_secs(10))
        .probe_models_with_home(&phrase_spec, &ws, Some(&home), &redaction)
        .await
        .unwrap_err();
    assert!(
        matches!(err, opensui_acp::ProviderError::AuthRequired { .. }),
        "{err:?}"
    );

    // Write token into managed HOME -> probe succeeds with live models!
    std::fs::create_dir_all(home.join(".gemini/antigravity-cli")).unwrap();
    std::fs::write(
        home.join(".gemini/antigravity-cli/antigravity-oauth-token"),
        br#"{"access_token":"ya29.ok_token_12345"}"#,
    )
    .unwrap();
    let authed = adapter
        .probe_models_with_home(&ws, true, false, Some(&home), &redaction)
        .await
        .unwrap();
    assert!(!authed.auth_required);
    assert_eq!(authed.source, "acp_live");
    assert_eq!(authed.models, vec!["gemini-3-pro"]);
}

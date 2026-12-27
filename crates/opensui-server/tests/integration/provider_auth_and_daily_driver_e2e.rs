use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::body::to_bytes;
use axum::http::{Method, StatusCode};
use opensui_acp::{
    AcpRegistryManager, MockProviderAdapter, ProviderAdapter, ProviderCapabilities, ProviderError,
    ProviderRegistry, ProviderTurnRequest, ProviderTurnResponse, TokenUsage,
};
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::*;
use opensui_server::build_router;
use opensui_vault::{RedactionRegistry, SecretBroker};
use serde_json::{json, Value};
use sqlx::Row;
use tempfile::TempDir;
#[cfg(unix)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tower::ServiceExt;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[derive(Clone)]
struct CapturedTurn {
    provider: String,
    env: BTreeMap<String, String>,
    endpoint: Option<String>,
    allow_host_auth_files: bool,
    managed_credential_root: Option<std::path::PathBuf>,
}

type CapturedTurns = Arc<Mutex<Vec<CapturedTurn>>>;

struct Fixture {
    tmp: TempDir,
    engine: Arc<OrchestratorEngine>,
    router: axum::Router,
    captured: CapturedTurns,
}

fn init_git_repo(path: &Path) {
    std::fs::create_dir_all(path.join("src")).unwrap();
    std::fs::write(path.join("src/lib.rs"), "pub fn e2e() -> bool { true }\n").unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "OpenSUI Test"],
        vec!["config", "user.email", "test@opensui.local"],
        vec!["add", "."],
        vec!["commit", "-m", "init"],
    ] {
        let output = std::process::Command::new("git")
            .current_dir(path)
            .args(&args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn write_acp_cache(root: &Path, version: &str) {
    let registry_dir = root.join("acp-registry");
    std::fs::create_dir_all(&registry_dir).unwrap();
    std::fs::write(
        registry_dir.join("registry.json"),
        serde_json::to_vec_pretty(&json!({
            "version": "1.0.0",
            "agents": [{
                "id": "demo-agent",
                "name": "Demo ACP Agent",
                "version": version,
                "description": "Hermetic package-only test agent",
                "authors": ["OpenSUI Test"],
                "license": "MIT",
                "license_url": "https://example.invalid/license",
                "distribution": {
                    "npx": {"package": format!("demo-agent@{version}"), "args": ["--acp"]}
                }
            }],
            "extensions": []
        }))
        .unwrap(),
    )
    .unwrap();
}

fn mock_adapter(provider_id: &'static str, captured: CapturedTurns) -> MockProviderAdapter {
    MockProviderAdapter::new(
        provider_id,
        format!("Mock {provider_id}"),
        vec![format!("{provider_id}-mock-model")],
        Arc::new(move |req| {
            captured.lock().unwrap().push(CapturedTurn {
                provider: req.provider.clone(),
                env: req.secret_env.clone(),
                endpoint: req.endpoint_url.clone(),
                allow_host_auth_files: req.allow_host_auth_files,
                managed_credential_root: req.managed_credential_root.clone(),
            });
            let echoed_secrets = req
                .secret_env
                .values()
                .cloned()
                .collect::<Vec<_>>()
                .join(" ");
            Ok(ProviderTurnResponse {
                provider_session_id: format!("sess_{}", uuid::Uuid::new_v4().simple()),
                assistant_text: format!(
                    "mock completed endpoint={:?} echoed_secrets={echoed_secrets}",
                    req.endpoint_url
                ),
                usage: TokenUsage {
                    uncached_input_tokens: 32,
                    cached_input_tokens: 0,
                    output_tokens: 24,
                    reasoning_tokens: 0,
                },
                resumed_existing_session: req.resume_session_id.is_some(),
                structured_output: None,
                metadata: json!({"mock": true}),
            })
        }),
    )
}

async fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    init_git_repo(&tmp.path().join("repo"));
    let db = Database::connect_file(tmp.path().join("state.sqlite"))
        .await
        .unwrap();
    let captured: CapturedTurns = Arc::new(Mutex::new(Vec::new()));
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(mock_adapter("claude-code", Arc::clone(&captured))));
    providers.register(Arc::new(mock_adapter("codex", Arc::clone(&captured))));
    providers.register(Arc::new(mock_adapter("local", Arc::clone(&captured))));
    providers.register(Arc::new(MockProviderAdapter::echo("devin")));
    let redaction = RedactionRegistry::new();
    let vault = SecretBroker::new_file_backed(
        tmp.path().join("vault/master.key"),
        tmp.path().join("vault/secrets.json"),
        redaction.clone(),
    )
    .unwrap();
    let engine = OrchestratorEngine::new_with_security(
        db,
        providers,
        tmp.path().join("worktrees"),
        redaction,
        Some("http://127.0.0.1:4310/mcp".into()),
        None,
        None,
        Some(vault),
        Some(TOKEN.to_string()),
    );
    write_acp_cache(tmp.path(), "1.0.0");
    let acp_manager = Arc::new(
        AcpRegistryManager::with_registry_url(tmp.path(), "http://127.0.0.1:9/registry.json")
            .allow_insecure_loopback_for_tests(),
    );
    engine.attach_acp_registry(acp_manager);
    let router = build_router(Arc::clone(&engine));
    Fixture {
        tmp,
        engine,
        router,
        captured,
    }
}

async fn request(
    router: &axum::Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, String, Value) {
    let mut builder = axum::http::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "127.0.0.1:4310")
        .header("authorization", format!("Bearer {TOKEN}"));
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let req = builder
        .body(axum::body::Body::from(
            body.map(|value| serde_json::to_vec(&value).unwrap())
                .unwrap_or_default(),
        ))
        .unwrap();
    let response = router.clone().oneshot(req).await.unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    let json = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, text, json)
}

macro_rules! api {
    ($router:expr, $method:expr, $path:expr, $body:expr, $expect:expr) => {{
        let (status, text, value) = request($router, $method, $path, $body).await;
        assert_eq!(
            status, $expect,
            "{} {} -> {}: {}",
            $method, $path, status, text
        );
        value
    }};
}

impl Fixture {
    fn repo_path_string(&self) -> String {
        let repo_dir = self.tmp.path().join("repo");
        let canon = repo_dir.canonicalize().unwrap_or(repo_dir);
        #[cfg(windows)]
        {
            let raw = canon.to_string_lossy();
            if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
                return format!(r"\\{rest}");
            }
            if let Some(rest) = raw.strip_prefix(r"\\?\") {
                return rest.to_string();
            }
        }
        canon.to_string_lossy().to_string()
    }
}

fn agent_request(repo_path: &str) -> CreateAgentRequest {
    CreateAgentRequest {
        name: "Mizu".into(),
        role_title: "Principal Orchestrator".into(),
        execution_role: ExecutionRole::Orchestrator,
        workspace_path: repo_path.into(),
        standing_instructions: "Verify everything.".into(),
        droplet_config: SuiDropletConfig::default(),
        primary_provider: "claude-code".into(),
        primary_provider_instance_id: None,
        primary_model: "claude-code-mock-model".into(),
        reasoning_effort: "high".into(),
        backup_models: vec![],
        delegation_policy: DelegationPolicy::default(),
        access_policy: AccessPolicy::AutonomousPr,
        busy_message_mode: BusyMessageMode::Queue,
        handoff_token_cap: 8_000,
        auto_compact_threshold_pct: 75,
        target_environment_id: None,
    }
}

async fn create_agent(fixture: &Fixture) -> Value {
    let repo = fixture.repo_path_string();
    api!(
        &fixture.router,
        Method::POST,
        "/api/agents",
        Some(serde_json::to_value(agent_request(&repo)).unwrap()),
        StatusCode::CREATED
    )
}

async fn create_instance(
    fixture: &Fixture,
    display_name: &str,
    api_key: Option<&str>,
    base_url: Option<&str>,
) -> (String, Value) {
    let (status, text, value) = request(
        &fixture.router,
        Method::POST,
        "/api/provider-instances",
        Some(json!({
            "provider_id": "claude-code",
            "display_name": display_name,
            "auth_method": "api_key",
            "base_url": base_url,
            "enabled": true,
            "is_default": true,
            "api_key": api_key,
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "create instance: {text}");
    (text, value["instance"].clone())
}

async fn assert_sqlite_lacks(db: &Database, secret: &str) {
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    for table in tables {
        let rows = sqlx::query(&format!("SELECT * FROM \"{table}\""))
            .fetch_all(db.pool())
            .await
            .unwrap();
        for row in rows {
            for ix in 0..row.len() {
                if let Ok(Some(value)) = row.try_get::<Option<String>, _>(ix) {
                    assert!(
                        !value.contains(secret),
                        "provider secret leaked in SQLite table {table}"
                    );
                }
            }
        }
    }
}

fn vault_file_text(fixture: &Fixture) -> String {
    std::fs::read_to_string(fixture.tmp.path().join("vault/secrets.json")).unwrap_or_default()
}

fn vault_secret_ids(fixture: &Fixture) -> Vec<String> {
    let text = vault_file_text(fixture);
    serde_json::from_str::<Value>(&text)
        .unwrap_or(Value::Null)
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default()
}

fn provider_index_secret_id(fixture: &Fixture, instance_id: &str) -> Option<String> {
    let text = std::fs::read_to_string(fixture.tmp.path().join("provider-secret-ids.json"))
        .unwrap_or_default();
    serde_json::from_str::<Value>(&text)
        .ok()?
        .get(instance_id)?
        .as_str()
        .map(str::to_string)
}

#[tokio::test]
async fn provider_instance_crud_vault_rotation_and_delete_are_write_only() {
    let fixture = fixture().await;
    let private_value = "private-fixture-in-wrong-field";
    for (method, route, input) in [
        (
            Method::POST,
            "/api/provider-instances",
            json!({"provider_id": "codex", "display_name": "test", "auth_method": private_value}),
        ),
        (
            Method::PATCH,
            "/api/provider-instances/test",
            json!({"auth_method": private_value}),
        ),
        (
            Method::POST,
            "/api/provider-instances/test/login/start",
            json!({"method": private_value}),
        ),
        (
            Method::POST,
            "/api/provider-instances/test/login/session/submit",
            json!({"cancel": private_value}),
        ),
    ] {
        let (status, diagnostic, _) = request(&fixture.router, method, route, Some(input)).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{route}");
        assert!(!diagnostic.contains(private_value));
    }
    let key_one = "sk-provider-one-7f3a9c-secret";
    let key_two = "sk-provider-two-91bc42-rotated";
    let (create_text, instance) =
        create_instance(&fixture, "Primary Claude", Some(key_one), None).await;
    assert!(!create_text.contains(key_one));
    assert_eq!(instance["has_api_key"], true);
    assert!(instance.get("api_key").is_none());
    let instance_id = instance["id"].as_str().unwrap().to_string();

    let (status, list_text, list) = request(
        &fixture.router,
        Method::GET,
        "/api/provider-instances",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!list_text.contains(key_one));
    assert!(list["instances"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == instance_id));
    assert!(list["catalog"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["provider_id"] == "claude-code"));
    assert_sqlite_lacks(fixture.engine.db(), key_one).await;
    assert!(!vault_file_text(&fixture).contains(key_one));
    let old_secret_id = provider_index_secret_id(&fixture, &instance_id)
        .expect("created instance must have an opaque vault secret id");
    assert!(vault_secret_ids(&fixture).contains(&old_secret_id));

    let agent = create_agent(&fixture).await;
    let agent_id = agent["id"].as_str().unwrap().to_string();
    let thread = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(json!({
            "agent_id": agent_id,
            "title": "provider reference cleanup",
            "provider_instance_id": instance_id,
        })),
        StatusCode::CREATED
    );
    assert_eq!(thread["provider_instance_id"], instance_id);
    let patched_agent = api!(
        &fixture.router,
        Method::PATCH,
        &format!("/api/agents/{agent_id}"),
        Some(json!({"primary_provider_instance_id": instance_id})),
        StatusCode::OK
    );
    assert_eq!(patched_agent["primary_provider_instance_id"], instance_id);

    let (status, rotate_text, rotated) = request(
        &fixture.router,
        Method::PATCH,
        &format!("/api/provider-instances/{instance_id}"),
        Some(json!({"api_key": key_two, "display_name": "Rotated Claude"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "rotate: {rotate_text}");
    assert!(!rotate_text.contains(key_one));
    assert!(!rotate_text.contains(key_two));
    assert_eq!(rotated["instance"]["has_api_key"], true);
    assert_eq!(rotated["instance"]["display_name"], "Rotated Claude");
    assert_sqlite_lacks(fixture.engine.db(), key_one).await;
    assert_sqlite_lacks(fixture.engine.db(), key_two).await;
    let vault_text = vault_file_text(&fixture);
    assert!(!vault_text.contains(key_one));
    assert!(!vault_text.contains(key_two));
    assert!(
        !std::fs::read_to_string(fixture.tmp.path().join("provider-secret-ids.json"))
            .unwrap_or_default()
            .contains(key_two)
    );
    let rotated_secret_id = provider_index_secret_id(&fixture, &instance_id)
        .expect("rotated instance must have an opaque vault secret id");
    assert_ne!(rotated_secret_id, old_secret_id);
    let vault_ids_after_rotation = vault_secret_ids(&fixture);
    assert!(
        !vault_ids_after_rotation.contains(&old_secret_id),
        "rotation left the superseded ciphertext in the vault"
    );
    assert!(vault_ids_after_rotation.contains(&rotated_secret_id));

    let deleted = api!(
        &fixture.router,
        Method::DELETE,
        &format!("/api/provider-instances/{instance_id}"),
        None,
        StatusCode::OK
    );
    assert_eq!(deleted["deleted"], true);
    let thread_after = fixture
        .engine
        .db()
        .get_thread(thread["id"].as_str().unwrap())
        .await
        .unwrap();
    let agent_after = fixture.engine.db().get_agent(&agent_id).await.unwrap();
    assert_eq!(thread_after.provider_instance_id, None);
    assert_eq!(agent_after.primary_provider_instance_id, None);
    let (status, _, _) = request(
        &fixture.router,
        Method::GET,
        "/api/provider-instances",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(fixture
        .engine
        .db()
        .get_provider_instance(&instance_id)
        .await
        .is_err());
    assert!(!vault_secret_ids(&fixture).contains(&rotated_secret_id));
    assert_eq!(provider_index_secret_id(&fixture, &instance_id), None);
}

#[tokio::test]
async fn execution_injects_vault_key_and_base_url_redacts_echo_and_fails_closed_when_disabled() {
    let fixture = fixture().await;
    let api_key = "sk-execution-injection-48dd92-secret";
    let base_url = "https://provider-proxy.example.com/v1";
    let instance = api!(
        &fixture.router,
        Method::POST,
        "/api/provider-instances",
        Some(json!({
            "provider_id": "local",
            "display_name": "Execution Local",
            "auth_method": "local_endpoint",
            "base_url": base_url,
            "enabled": true,
            "is_default": true,
            "api_key": api_key,
            "api_key_env_var": "CUSTOM_LOCAL_KEY",
        })),
        StatusCode::CREATED
    )["instance"]
        .clone();
    let instance_id = instance["id"].as_str().unwrap().to_string();
    let agent = create_agent(&fixture).await;
    let agent_id = agent["id"].as_str().unwrap().to_string();
    let thread = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(json!({
            "agent_id": agent_id,
            "title": "credential execution",
            "provider_instance_id": instance_id,
        })),
        StatusCode::CREATED
    );
    let thread_id = thread["id"].as_str().unwrap().to_string();

    let (status, reply_text, reply) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/threads/{thread_id}/messages"),
        Some(json!({"content":"run the credential injection test"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "turn failed: {reply_text}");
    assert!(!reply_text.contains(api_key));
    assert!(reply_text.contains("[REDACTED_SECRET]"));
    assert!(reply["content"]
        .as_str()
        .unwrap()
        .contains("[REDACTED_SECRET]"));
    let captured = fixture.captured.lock().unwrap().clone();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].provider, "local");
    assert_eq!(
        captured[0].env.get("OPENAI_API_KEY").map(String::as_str),
        Some(api_key)
    );
    assert_eq!(
        captured[0].env.get("CUSTOM_LOCAL_KEY").map(String::as_str),
        Some(api_key)
    );
    assert_eq!(captured[0].endpoint.as_deref(), Some(base_url));
    assert_sqlite_lacks(fixture.engine.db(), api_key).await;

    let disabled = api!(
        &fixture.router,
        Method::PATCH,
        &format!("/api/provider-instances/{instance_id}"),
        Some(json!({"enabled": false})),
        StatusCode::OK
    );
    assert_eq!(disabled["instance"]["enabled"], false);
    let (status, error_text, _) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/threads/{thread_id}/messages"),
        Some(json!({"content":"this must fail closed"})),
    )
    .await;
    assert!(
        !status.is_success(),
        "disabled instance unexpectedly executed: {error_text}"
    );
    assert!(error_text.contains("disabled"));
    assert!(!error_text.contains(api_key));
    assert_eq!(fixture.captured.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn failover_strips_primary_instance_secret_and_injects_backup_instance_secret() {
    let fixture = fixture().await;
    let primary_key = "sk-primary-failover-never-crosses-71aa";
    let backup_key = "sk-backup-failover-only-82bb-secret";
    let primary_custom_env = "PRIMARY_FAILOVER_INSTANCE_KEY";
    let renamed_custom_env = "RENAMED_PRIMARY_FAILOVER_INSTANCE_KEY";
    let primary = api!(
        &fixture.router,
        Method::POST,
        "/api/provider-instances",
        Some(json!({
            "provider_id": "claude-code",
            "display_name": "Primary failover Claude",
            "auth_method": "api_key",
            "enabled": true,
            "is_default": true,
            "api_key": primary_key,
            "api_key_env_var": primary_custom_env,
        })),
        StatusCode::CREATED
    )["instance"]
        .clone();
    let primary_id = primary["id"].as_str().unwrap().to_string();
    let backup = api!(
        &fixture.router,
        Method::POST,
        "/api/provider-instances",
        Some(json!({
            "provider_id": "codex",
            "display_name": "Backup failover Codex",
            "auth_method": "api_key",
            "enabled": true,
            "is_default": true,
            "api_key": backup_key,
        })),
        StatusCode::CREATED
    );
    assert_eq!(backup["instance"]["has_api_key"], true);

    let captured = Arc::clone(&fixture.captured);
    let update_engine = Arc::clone(&fixture.engine);
    let update_instance_id = primary_id.clone();
    let renamed_custom_env_owned = renamed_custom_env.to_string();
    fixture
        .engine
        .providers()
        .register(Arc::new(MockProviderAdapter::new(
            "claude-code",
            "Failing Claude",
            vec!["claude-code-mock-model".into()],
            Arc::new(move |req| {
                captured.lock().unwrap().push(CapturedTurn {
                    provider: req.provider.clone(),
                    env: req.secret_env.clone(),
                    endpoint: req.endpoint_url.clone(),
                    allow_host_auth_files: req.allow_host_auth_files,
                    managed_credential_root: req.managed_credential_root.clone(),
                });
                // Race the failover boundary: after the primary request has already been
                // injected with the original custom environment variable, concurrently
                // rename that metadata in SQLite before returning the rate-limit error.
                // Credential stripping must use the turn's exact injection snapshot rather
                // than trusting mutable provider-instance rows.
                let engine = Arc::clone(&update_engine);
                let instance_id = update_instance_id.clone();
                let renamed = renamed_custom_env_owned.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    runtime.block_on(async move {
                        let mut instance = engine
                            .db()
                            .get_provider_instance(&instance_id)
                            .await
                            .unwrap();
                        instance.api_key_env_var = Some(renamed);
                        engine
                            .db()
                            .update_provider_instance(&instance)
                            .await
                            .unwrap();
                    });
                    let _ = tx.send(());
                });
                rx.recv().unwrap();
                Err(ProviderError::UsageLimitExceeded {
                    provider: "claude-code".into(),
                    resets_at: None,
                    message: "rate limited".into(),
                })
            }),
        )));

    let repo = fixture.repo_path_string();
    let mut agent_body = serde_json::to_value(agent_request(&repo)).unwrap();
    agent_body["backup_models"] =
        json!([{ "provider": "codex", "model": "codex-mock-model", "reasoning_effort": "medium" }]);
    let agent = api!(
        &fixture.router,
        Method::POST,
        "/api/agents",
        Some(agent_body),
        StatusCode::CREATED
    );
    let thread = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(json!({
            "agent_id": agent["id"],
            "title": "failover credential isolation",
        })),
        StatusCode::CREATED
    );
    let thread_id = thread["id"].as_str().unwrap().to_string();
    let (status, text, _) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/threads/{thread_id}/messages"),
        Some(json!({"content":"force failover isolation"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "failover turn failed: {text}");
    assert!(!text.contains(primary_key));
    assert!(!text.contains(backup_key));

    let captured = fixture.captured.lock().unwrap().clone();
    assert_eq!(captured.len(), 2, "expected primary and backup turns");
    assert_eq!(captured[0].provider, "claude-code");
    assert_eq!(
        captured[0].env.get(primary_custom_env).map(String::as_str),
        Some(primary_key)
    );
    assert!(!captured[0].env.contains_key("ANTHROPIC_API_KEY"));
    assert_eq!(captured[0].endpoint.as_deref(), None);
    assert_eq!(captured[1].provider, "codex");
    assert_eq!(
        captured[1].env.get("OPENAI_API_KEY").map(String::as_str),
        Some(backup_key)
    );
    assert_eq!(captured[1].endpoint.as_deref(), None);
    assert!(!captured[1].env.contains_key("ANTHROPIC_API_KEY"));
    assert!(!captured[1].env.contains_key(primary_custom_env));
    assert!(!captured[1].env.contains_key(renamed_custom_env));
    assert!(!captured[1].env.values().any(|value| value == primary_key));
    assert!(!captured[0].allow_host_auth_files);
    assert!(!captured[1].allow_host_auth_files);

    // Without a configured backup instance, the backup uses its legacy hosted login.
    fixture
        .engine
        .delete_provider_instance(backup["instance"]["id"].as_str().unwrap())
        .await
        .unwrap();
    let thread = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(json!({"agent_id": agent["id"], "title": "hosted backup"})),
        StatusCode::CREATED
    );
    api!(
        &fixture.router,
        Method::POST,
        &format!("/api/threads/{}/messages", thread["id"].as_str().unwrap()),
        Some(json!({"content": "run with hosted backup"})),
        StatusCode::OK
    );
    let turns = fixture.captured.lock().unwrap();
    assert_eq!(turns.len(), 4);
    assert_eq!(turns[3].provider, "codex");
    assert!(turns[3].allow_host_auth_files);
    assert!(turns[3].env.is_empty());
}

#[tokio::test]
async fn resolving_last_approval_over_http_restores_live_failover() {
    use futures_util::FutureExt;
    use std::panic::AssertUnwindSafe;
    use std::time::Duration;
    use tokio::{sync::Notify, time::timeout};
    use AgentStatus::{FailoverSwitching, NeedsYou};

    #[derive(Default)]
    struct HeldBackup {
        started: Notify,
        release: Notify,
    }

    #[async_trait::async_trait]
    impl ProviderAdapter for HeldBackup {
        fn provider_id(&self) -> &'static str {
            "mock-backup"
        }
        fn capabilities(&self) -> ProviderCapabilities {
            MockProviderAdapter::echo(self.provider_id()).capabilities()
        }
        async fn execute_turn(
            &self,
            req: ProviderTurnRequest,
        ) -> Result<ProviderTurnResponse, ProviderError> {
            self.started.notify_one();
            self.release.notified().await;
            MockProviderAdapter::echo(self.provider_id())
                .execute_turn(req)
                .await
        }
    }

    let fixture = fixture().await;
    let engine = &fixture.engine;
    let router = &fixture.router;
    let db = engine.db();
    let backup = Arc::new(HeldBackup::default());
    engine.providers().register(backup.clone());
    let repo = fixture.repo_path_string();
    let mut spec = agent_request(&repo);
    spec.backup_models.push(ModelTarget {
        provider: backup.provider_id().into(),
        model: "mock-backup-mock-model".into(),
        reasoning_effort: "medium".into(),
    });
    let agent = engine.create_agent(spec).await.unwrap();
    let thread = async |title: &str| {
        engine
            .create_root_thread(&agent.id, title, Some(&repo))
            .await
            .unwrap()
            .id
    };
    let failed = thread("failed sibling").await;
    let live = thread("failover").await;
    let failed_id = failed.clone();
    let primary = MockProviderAdapter::new(
        "claude-code",
        "Mock primary",
        vec![agent.primary_model.clone()],
        Arc::new(move |req| {
            if req.thread_id == failed_id {
                return Err(ProviderError::ExecutionFailed {
                    provider: req.provider,
                    message: "sibling failed".into(),
                });
            }
            Err(ProviderError::UsageLimitExceeded {
                provider: req.provider,
                resets_at: None,
                message: "primary exhausted".into(),
            })
        }),
    );
    engine.providers().register(Arc::new(primary));

    // Let the engine establish NeedsYou, then keep it protected by two open approvals.
    let state = async |id: &str| db.get_thread(id).await.unwrap().work_state;
    let agent_status = async || db.get_agent(&agent.id).await.unwrap().status;
    engine
        .execute_turn(&failed, "fail", CreatedBy::User, false)
        .await
        .unwrap_err();
    assert_eq!(state(&failed).await, WorkState::Failed);
    let approval = async |id: &str| {
        db.create_attention_item(
            &agent.id,
            Some(id),
            None,
            AttentionKind::CommandApproval,
            "Verify",
            "Review command",
            &["Approve".into(), "Cancel".into()],
        )
        .await
        .unwrap()
        .id
    };
    let first = approval(&failed).await;
    let last = approval(&live).await;
    let mut ws = engine.subscribe_ws();
    let runner = engine.clone();
    let live_id = live.clone();
    let turn = tokio::spawn(async move {
        runner
            .execute_turn(&live_id, "try backup", CreatedBy::User, false)
            .await
    });

    let check = async {
        backup.started.notified().await;
        assert_eq!(agent_status().await, NeedsYou);
        for (id, expected, remaining) in [(first, NeedsYou, 1), (last, FailoverSwitching, 0)] {
            let path = format!("/api/attention/{id}/resolve");
            let decision = Some(json!({"choice": "Approve"}));
            let result = api!(router, Method::POST, &path, decision, StatusCode::OK);
            assert_eq!(result["attention_id"], id);
            assert_eq!(result["resolved"], true);
            let open = db.list_open_attention_items().await.unwrap();
            assert_eq!(open.len(), remaining);
            assert_eq!(state(&failed).await, WorkState::Idle);
            assert_eq!(state(&live).await, WorkState::Working);
            let agents = api!(router, Method::GET, "/api/agents", None, StatusCode::OK);
            assert_eq!(agents[0]["id"], agent.id);
            let mut resolved = false;
            let mut statuses = Vec::new();
            while !ws.is_empty() {
                match ws.try_recv().unwrap() {
                    WsServerEvent::AttentionResolved { attention_id, .. } => {
                        resolved |= attention_id == id;
                    }
                    WsServerEvent::AgentStatusChanged {
                        agent_id, status, ..
                    } if agent_id == agent.id => statuses.push(status),
                    WsServerEvent::ThreadStateChanged {
                        thread_id,
                        work_state,
                        ..
                    } if thread_id == live => assert_eq!(work_state, WorkState::Working),
                    _ => {}
                }
            }
            assert!(resolved, "missing AttentionResolved for {id}");
            assert_eq!(
                agent_status().await,
                expected,
                "GET /api/agents status {}, WS {statuses:?}",
                agents[0]["status"]
            );
            assert_eq!(agents[0]["status"], expected.as_str());
            assert!(
                statuses.iter().all(|s| *s == expected),
                "unexpected transition: {statuses:?}"
            );
            if expected == FailoverSwitching {
                assert!(statuses.contains(&expected), "missing live failover event");
            }
        }
    };

    // Always release and settle the backup, including on a failed HTTP or event assertion.
    let limit = Duration::from_secs(10);
    let checked = timeout(limit, AssertUnwindSafe(check).catch_unwind()).await;
    backup.release.notify_one();
    timeout(limit, turn).await.unwrap().unwrap().unwrap();
    assert_eq!(state(&live).await, WorkState::Idle);
    assert_eq!(agent_status().await, AgentStatus::Idle);
    if let Err(panic) = checked.expect("backup dispatch and approval resolution timed out") {
        std::panic::resume_unwind(panic);
    }
}

#[cfg(unix)]
async fn spawn_loopback_listener() -> (u16, tokio::sync::oneshot::Receiver<String>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 8192];
        let n = socket.read(&mut buf).await.unwrap();
        let request = String::from_utf8_lossy(&buf[..n]).to_string();
        socket
            .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
            .await
            .unwrap();
        let _ = tx.send(request);
    });
    (port, rx)
}

/// Install test executables atomically so a parallel fork cannot exec a still-open writer (ETXTBSY).
#[cfg(unix)]
fn write_executable_file(path: &Path, contents: &str, mode: u32) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_TEMP_EXECUTABLE: AtomicUsize = AtomicUsize::new(0);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_else(|| "executable".into());
    let temp = path.with_file_name(format!(
        ".{file_name}.tmp-{}-{}",
        std::process::id(),
        NEXT_TEMP_EXECUTABLE.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            file.write_all(contents.as_bytes())?;
            file.sync_all()?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        std::fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

#[cfg(unix)]
fn write_fake_claude_cli(path: &Path, callback_port: u16, home_log: &Path) {
    let home_log = home_log.to_string_lossy();
    let script = format!(
        r#"#!/bin/sh
printf '%s\n' "$HOME" > '{home_log}'
case "$*" in
  "auth status --json")
    if [ -f '{home_log}.hold' ]; then
      : >'{home_log}.started'
      while [ -f '{home_log}.hold' ]; do sleep 0.01; done
      mkdir -p "$HOME/.claude"
      : >"$HOME/.claude/status-cache"
    fi
    printf '%s\n' '{{"loggedIn":true,"email":"e2e@example.com","orgName":"OpenSUI"}}'
    exit 0
    ;;
  "auth login")
    mkdir -p "$HOME/.claude"
    printf '%s\n' '{{"token":"instance-login"}}' > "$HOME/.claude/.credentials.json"
    printf '%s\n' 'Open https://auth.example.com/oauth/authorize?client_id=abc&response_type=code&redirect_uri=http%3A%2F%2F127.0.0.1%3A{callback_port}%2Fcallback&state=state-0123456789abcdef'
    printf '%s\n' 'Device code ABCD-EFGH'
    IFS= read -r line
    printf 'received manual token %s\n' "$line"
    printf '%s\n' 'signed in as e2e@example.com'
    exit 0
    ;;
  "auth logout")
    printf '%s\n' 'logged out'
    exit 0
    ;;
esac
printf 'unexpected args: %s\n' "$*" >&2
exit 64
"#
    );
    write_executable_file(path, &script, 0o755).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn interactive_fake_cli_login_uses_tunnel_manual_secret_probe_and_logout() {
    let fixture = fixture().await;
    let (callback_port, callback_rx) = spawn_loopback_listener().await;
    let fake_cli = fixture.tmp.path().join("fake-claude");
    let home_log = fixture.tmp.path().join("fake-claude-home.txt");
    write_fake_claude_cli(&fake_cli, callback_port, &home_log);
    fixture
        .engine
        .provider_auth_manager()
        .set_command_override("claude-code", fake_cli.to_string_lossy().to_string());

    let initial_key = "sk-login-clear-on-logout-53ac91";
    let (_text, instance) =
        create_instance(&fixture, "Interactive Claude", Some(initial_key), None).await;
    let instance_id = instance["id"].as_str().unwrap().to_string();
    let (status, start_text, start) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/provider-instances/{instance_id}/login/start"),
        Some(json!({"method":"cli_hosted"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "login start: {start_text}");
    let session = &start["session"];
    assert!(session["authorization_url"]
        .as_str()
        .unwrap()
        .starts_with("https://auth.example.com/"));
    assert_eq!(session["device_code"], "ABCD-EFGH");
    assert_eq!(session["callback_port"], callback_port);
    assert!(session["oauth_tunnel_session_id"]
        .as_str()
        .unwrap()
        .starts_with("oauth_"));
    let session_id = session["session_id"].as_str().unwrap().to_string();
    assert!(!start_text.contains(initial_key));
    let credential_root = fixture
        .tmp
        .path()
        .join("provider-credentials")
        .join(&instance_id);
    assert!(credential_root.is_dir());
    assert_eq!(
        std::fs::read_to_string(&home_log).unwrap().trim(),
        credential_root.canonicalize().unwrap().to_string_lossy()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&credential_root)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    assert!(!credential_root.starts_with(fixture.tmp.path().join("worktrees")));

    let oauth_code = "oauth-callback-code-secret-77x";
    let callback_url = format!(
        "http://127.0.0.1:{callback_port}/callback?code={oauth_code}&state=state-0123456789abcdef"
    );
    let (status, callback_text, callback_submit) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/provider-instances/{instance_id}/login/{session_id}/submit"),
        Some(json!({"callback_url": callback_url})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "callback submit: {callback_text}");
    assert!(!callback_text.contains(oauth_code));
    let replayed = tokio::time::timeout(std::time::Duration::from_secs(2), callback_rx)
        .await
        .unwrap()
        .unwrap();
    assert!(replayed.starts_with("GET /callback?"));
    assert!(replayed.contains(oauth_code));
    assert!(callback_submit["session"]["oauth_tunnel_session_id"]
        .as_str()
        .is_some());

    let manual_code = "manual-stdin-code-secret-991";
    let (status, manual_text, manual_submit) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/provider-instances/{instance_id}/login/{session_id}/submit"),
        Some(json!({"code": manual_code})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "manual submit: {manual_text}");
    assert_eq!(manual_submit["session"]["status"], "completed");
    assert_eq!(manual_submit["instance"]["auth_state"], "signed_in");
    assert_eq!(
        manual_submit["instance"]["account_label"],
        "e2e@example.com / OpenSUI"
    );
    let output_tail = manual_submit["session"]["output_tail"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!output_tail.contains(manual_code));
    assert!(output_tail.contains("[REDACTED_SECRET]"));
    assert!(!manual_text.contains(manual_code));

    let (status, logout_text, logout) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/provider-instances/{instance_id}/logout"),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "logout: {logout_text}");
    assert_eq!(logout["instance"]["auth_state"], "signed_out");
    assert_eq!(logout["instance"]["has_api_key"], false);
    assert!(logout["instance"]["account_label"].is_null());
    assert!(!logout_text.contains(initial_key));
    assert!(!vault_file_text(&fixture).contains(initial_key));
    let expected_home = fixture
        .tmp
        .path()
        .join("provider-credentials")
        .canonicalize()
        .unwrap()
        .join(&instance_id);
    assert_eq!(
        std::fs::read_to_string(&home_log).unwrap().trim(),
        expected_home.to_string_lossy()
    );
    assert_eq!(
        logout["credential_cleanup"]["vendor_logout_succeeded"],
        true
    );
    assert_eq!(
        logout["credential_cleanup"]["local_credentials_removed"],
        true
    );
    assert!(
        !credential_root.exists(),
        "managed logout must remove the exact instance credential root even when vendor logout succeeds"
    );
    api!(
        &fixture.router,
        Method::GET,
        &format!("/api/provider-instances/{instance_id}/login/{session_id}"),
        None,
        StatusCode::NOT_FOUND
    );
    assert!(!credential_root.exists());
    let deleted = api!(
        &fixture.router,
        Method::DELETE,
        &format!("/api/provider-instances/{instance_id}"),
        None,
        StatusCode::OK
    );
    assert_eq!(deleted["deleted"], true);
    assert!(!credential_root.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn hosted_probe_finishes_before_logout_or_delete_removes_its_home() {
    use std::time::Duration;

    for delete in [false, true] {
        let fixture = fixture().await;
        let cli = fixture.tmp.path().join("probe-cli");
        let home_log = fixture.tmp.path().join("home");
        let gate = home_log.with_extension("hold");
        let started = home_log.with_extension("started");
        write_fake_claude_cli(&cli, 1, &home_log);
        fixture
            .engine
            .provider_auth_manager()
            .set_command_override("claude-code", cli.to_str().unwrap());
        let created = api!(
            &fixture.router,
            Method::POST,
            "/api/provider-instances",
            Some(
                json!({"provider_id": "claude-code", "display_name": "Probe fixture", "auth_method": "cli_hosted"})
            ),
            StatusCode::CREATED
        );
        let id = created["instance"]["id"].as_str().unwrap();
        let item = format!("/api/provider-instances/{id}");
        let probe_path = format!("{item}/probe");
        std::fs::write(&gate, "").unwrap();
        let probe_router = fixture.router.clone();
        let probe = tokio::spawn(async move {
            request(&probe_router, Method::POST, &probe_path, Some(json!({}))).await
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            while !started.is_file() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("probe must enter the fixture");
        let cleanup = if delete {
            item.clone()
        } else {
            format!("{item}/logout")
        };
        let mut removal = Box::pin(request(
            &fixture.router,
            if delete { Method::DELETE } else { Method::POST },
            &cleanup,
            if delete { None } else { Some(json!({})) },
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut removal)
                .await
                .is_err()
        );
        std::fs::remove_file(gate).unwrap();
        assert_eq!(probe.await.unwrap().0, StatusCode::OK);
        let (status, _, receipt) = removal.await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            receipt["credential_cleanup"]["local_credentials_removed"],
            true
        );
        if delete {
            assert!(fixture.engine.probe_provider_instance(id).await.is_err());
        } else {
            assert_eq!(
                fixture
                    .engine
                    .db()
                    .get_provider_instance(id)
                    .await
                    .unwrap()
                    .auth_state,
                ProviderAuthState::SignedOut
            );
        }
        assert!(!fixture
            .tmp
            .path()
            .join("provider-credentials")
            .join(id)
            .exists());
    }
}

#[tokio::test]
async fn project_threads_and_execution_patch_derive_repo_reset_session_and_conflict() {
    let fixture = fixture().await;
    let repo = fixture.repo_path_string();
    let project = api!(
        &fixture.router,
        Method::POST,
        "/api/projects",
        Some(json!({
            "slug":"daily-driver",
            "name":"Daily Driver",
            "repo_path": repo,
            "default_branch":"main"
        })),
        StatusCode::CREATED
    );
    let project_id = project["project"]["id"].as_str().unwrap().to_string();
    let agent = create_agent(&fixture).await;
    let agent_id = agent["id"].as_str().unwrap().to_string();
    let thread = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(json!({"agent_id":agent_id,"title":"project aware","project_id":project_id})),
        StatusCode::CREATED
    );
    let thread_id = thread["id"].as_str().unwrap().to_string();
    assert_eq!(thread["project_id"], project_id);
    assert_eq!(thread["repo_path"], repo);
    assert_eq!(thread["worktree_path"], repo);

    fixture
        .engine
        .db()
        .update_thread_session(
            &thread_id,
            "claude-code",
            "claude-code-mock-model",
            Some("sess-before-switch"),
            false,
            None,
        )
        .await
        .unwrap();
    let epoch_before = fixture
        .engine
        .db()
        .get_thread(&thread_id)
        .await
        .unwrap()
        .session_epoch;
    let patched = api!(
        &fixture.router,
        Method::PATCH,
        &format!("/api/threads/{thread_id}/execution"),
        Some(json!({
            "provider":"codex",
            "model":"codex-mock-model",
            "reasoning_effort":"medium"
        })),
        StatusCode::OK
    );
    assert_eq!(patched["provider"], "codex");
    assert_eq!(patched["model"], "codex-mock-model");
    assert_eq!(patched["reasoning_effort"], "medium");
    assert!(patched["provider_session_id"].is_null());
    assert_eq!(patched["session_epoch"], epoch_before + 1);

    fixture
        .engine
        .db()
        .update_thread_session(
            &thread_id,
            "codex",
            "codex-mock-model",
            Some("sess-before-manual-reset"),
            false,
            None,
        )
        .await
        .unwrap();
    let epoch_after_provider_switch = fixture
        .engine
        .db()
        .get_thread(&thread_id)
        .await
        .unwrap()
        .session_epoch;
    let manual_reset = api!(
        &fixture.router,
        Method::PATCH,
        &format!("/api/threads/{thread_id}/execution"),
        Some(json!({
            "provider":"codex",
            "model":"codex-mock-model",
            "reasoning_effort":"medium",
            "reset_session":true
        })),
        StatusCode::OK
    );
    assert!(manual_reset["provider_session_id"].is_null());
    assert_eq!(
        manual_reset["session_epoch"],
        epoch_after_provider_switch + 1
    );

    fixture
        .engine
        .db()
        .update_thread_state(&thread_id, WorkState::Working)
        .await
        .unwrap();
    let (status, conflict_text, _) = request(
        &fixture.router,
        Method::PATCH,
        &format!("/api/threads/{thread_id}/execution"),
        Some(json!({"model":"other-model"})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "expected conflict: {conflict_text}"
    );
    fixture
        .engine
        .db()
        .update_thread_state(&thread_id, WorkState::Idle)
        .await
        .unwrap();
}

#[tokio::test]
async fn agent_patch_archive_force_include_archived_and_restore_round_trip() {
    let fixture = fixture().await;
    let repo = fixture.repo_path_string();
    let agent = create_agent(&fixture).await;
    let agent_id = agent["id"].as_str().unwrap().to_string();
    let patched = api!(
        &fixture.router,
        Method::PATCH,
        &format!("/api/agents/{agent_id}"),
        Some(json!({
            "role_title":"Release Captain",
            "workspace_path":repo,
            "reasoning_effort":"xhigh",
            "backup_models":[{"provider":"codex","model":"codex-mock-model","reasoning_effort":"high"}]
        })),
        StatusCode::OK
    );
    assert_eq!(patched["role_title"], "Release Captain");
    assert_eq!(patched["reasoning_effort"], "xhigh");
    assert_eq!(patched["backup_models"][0]["provider"], "codex");

    let thread = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(json!({"agent_id":agent_id,"title":"archive conflict"})),
        StatusCode::CREATED
    );
    fixture
        .engine
        .db()
        .update_thread_state(thread["id"].as_str().unwrap(), WorkState::Working)
        .await
        .unwrap();
    let (status, conflict_text, _) = request(
        &fixture.router,
        Method::DELETE,
        &format!("/api/agents/{agent_id}"),
        None,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "archive conflict: {conflict_text}"
    );

    let archived = api!(
        &fixture.router,
        Method::DELETE,
        &format!("/api/agents/{agent_id}?force=true"),
        None,
        StatusCode::OK
    );
    assert_eq!(archived["archived"], true);
    assert!(archived["agent"]["hidden_at"].is_string());
    let visible = api!(
        &fixture.router,
        Method::GET,
        "/api/agents",
        None,
        StatusCode::OK
    );
    assert!(!visible
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == agent_id));
    let all = api!(
        &fixture.router,
        Method::GET,
        "/api/agents?include_archived=true",
        None,
        StatusCode::OK
    );
    assert!(all
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == agent_id));

    let restored = api!(
        &fixture.router,
        Method::POST,
        &format!("/api/agents/{agent_id}/restore"),
        Some(json!({})),
        StatusCode::OK
    );
    assert_eq!(restored["id"], agent_id);
    assert!(restored["hidden_at"].is_null());

    let idle_agent = create_agent(&fixture).await;
    let idle_id = idle_agent["id"].as_str().unwrap().to_string();
    let archived_idle = api!(
        &fixture.router,
        Method::DELETE,
        &format!("/api/agents/{idle_id}"),
        None,
        StatusCode::OK
    );
    assert_eq!(archived_idle["archived"], true);
}

#[tokio::test]
async fn acp_uninstall_config_and_validate_dir_cover_real_git_and_missing_paths() {
    let fixture = fixture().await;
    let install = api!(
        &fixture.router,
        Method::POST,
        "/api/acp/registry/demo-agent/install",
        Some(json!({})),
        StatusCode::OK
    );
    assert_eq!(install["installed"], true);

    let configured = api!(
        &fixture.router,
        Method::PATCH,
        "/api/acp/registry/demo-agent/config",
        Some(json!({"disabled":true,"pinned_version":"1.0.0"})),
        StatusCode::OK
    );
    assert_eq!(configured["agent_id"], "demo-agent");
    assert_eq!(configured["override"]["disabled"], true);
    assert_eq!(configured["override"]["pinned_version"], "1.0.0");
    assert!(configured["catalog"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .any(|agent| agent["id"] == "demo-agent"));

    let reset = api!(
        &fixture.router,
        Method::PATCH,
        "/api/acp/registry/demo-agent/config",
        Some(json!({"reset_override":true})),
        StatusCode::OK
    );
    assert!(reset["override"].is_null());

    let uninstalled = api!(
        &fixture.router,
        Method::POST,
        "/api/acp/registry/demo-agent/uninstall",
        Some(json!({})),
        StatusCode::OK
    );
    assert_eq!(uninstalled["uninstalled"], true);
    assert_eq!(uninstalled["agent_id"], "demo-agent");
    let demo = uninstalled["catalog"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == "demo-agent")
        .unwrap();
    assert_eq!(demo["installed"], false);

    let repo = fixture.repo_path_string();
    let valid = api!(
        &fixture.router,
        Method::POST,
        "/api/fs/validate-dir",
        Some(json!({"path":repo})),
        StatusCode::OK
    );
    assert_eq!(valid["valid"], true);
    assert_eq!(valid["exists"], true);
    assert_eq!(valid["is_dir"], true);
    assert_eq!(valid["is_git_repo"], true);
    assert_eq!(valid["git_branch"], "main");
    assert!(valid["canonical_path"].as_str().unwrap().contains("repo"));

    let subdir = fixture
        .tmp
        .path()
        .join("repo/src")
        .to_string_lossy()
        .to_string();
    let nested = api!(
        &fixture.router,
        Method::POST,
        "/api/fs/validate-dir",
        Some(json!({"path":subdir})),
        StatusCode::OK
    );
    assert_eq!(nested["valid"], true);
    assert_eq!(nested["is_git_repo"], true);
    assert_eq!(nested["git_branch"], "main");

    let missing = fixture
        .tmp
        .path()
        .join("missing")
        .to_string_lossy()
        .to_string();
    let invalid = api!(
        &fixture.router,
        Method::POST,
        "/api/fs/validate-dir",
        Some(json!({"path":missing})),
        StatusCode::OK
    );
    assert_eq!(invalid["valid"], false);
    assert_eq!(invalid["exists"], false);
    assert_eq!(invalid["is_dir"], false);
}

#[cfg(unix)]
fn run_git_in_test(args: &[&str]) -> bool {
    std::process::Command::new("git")
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .is_ok_and(|output| output.status.success())
}

#[cfg(unix)]
#[tokio::test]
async fn validate_dir_follows_git_for_layouts_a_structural_check_cannot_judge() {
    if !run_git_in_test(&["--version"]) {
        return;
    }
    let fixture = fixture().await;
    // To git, `core.bare = 0x1` means true: the folder is a bare repository, not a work tree.
    let repo = fixture.tmp.path().join("hex-bare");
    let repo_arg = repo.to_string_lossy().to_string();
    assert!(run_git_in_test(&["init", "-q", "-b", "main", &repo_arg]));
    assert!(run_git_in_test(&[
        "-C",
        &repo_arg,
        "config",
        "core.bare",
        "0x1"
    ]));
    let response = api!(
        &fixture.router,
        Method::POST,
        "/api/fs/validate-dir",
        Some(json!({"path":repo_arg})),
        StatusCode::OK
    );
    assert_eq!(response["valid"], true);
    assert_eq!(response["is_git_repo"], false, "{response}");
    assert!(response["git_branch"].is_null());
}

#[cfg(unix)]
#[tokio::test]
async fn validate_dir_kills_a_hung_git_and_keeps_the_structural_answer() {
    if !run_git_in_test(&["--version"]) {
        return;
    }
    let fixture = fixture().await;
    // A FIFO config makes git block forever while it sets up the repository.
    let repo = fixture.tmp.path().join("hung-config");
    let repo_arg = repo.to_string_lossy().to_string();
    assert!(run_git_in_test(&["init", "-q", "-b", "main", &repo_arg]));
    std::fs::remove_file(repo.join(".git/config")).unwrap();
    let output = std::process::Command::new("mkfifo")
        .arg(repo.join(".git/config"))
        .output()
        .unwrap();
    assert!(output.status.success());

    let started = std::time::Instant::now();
    let response = api!(
        &fixture.router,
        Method::POST,
        "/api/fs/validate-dir",
        Some(json!({"path":repo_arg})),
        StatusCode::OK
    );
    let elapsed = started.elapsed();
    assert_eq!(response["valid"], true);
    assert_eq!(response["is_git_repo"], true, "{response}");
    assert!(
        elapsed < std::time::Duration::from_secs(4),
        "hung git was not cut off: {elapsed:?}"
    );
    // The killed git must not linger as a child of the Linux process.
    #[cfg(target_os = "linux")]
    {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            let children = direct_child_processes(fixture.tmp.path());
            if children.is_empty() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "validate-dir left child processes behind: {children:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}

#[cfg(target_os = "linux")]
/// Direct children of this test process whose cmdline references `fixture_dir`.
/// Tests in one integration binary run as threads of a single process, so an
/// unfiltered /proc scan would count children spawned by concurrent sibling
/// tests (such as the intentionally hung git or the probe CLI) and race with
/// their reaping. validate-dir children always carry the repository path in
/// their argv, so filtering by the test's own fixture directory (both raw and
/// canonicalized) preserves the leak-detection invariant while excluding
/// unrelated sibling noise.
fn direct_child_processes(fixture_dir: &std::path::Path) -> Vec<String> {
    let raw_needle = fixture_dir.to_string_lossy().to_string();
    let canonical_needle = fixture_dir
        .canonicalize()
        .ok()
        .map(|p| p.to_string_lossy().to_string());
    let pid = std::process::id().to_string();
    let mut children = Vec::new();
    for entry in std::fs::read_dir("/proc").unwrap() {
        let entry = entry.unwrap();
        let Some(proc_pid) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if proc_pid.parse::<u32>().is_err() {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some((_, rest)) = stat.rsplit_once(") ") else {
            continue;
        };
        let fields = rest.split_whitespace().collect::<Vec<_>>();
        if fields.get(1) == Some(&pid.as_str()) {
            let cmdline = std::fs::read_to_string(entry.path().join("cmdline"))
                .unwrap_or_default()
                .replace('\0', " ");
            let matches_raw = raw_needle.is_empty() || cmdline.contains(&raw_needle);
            let matches_canonical = canonical_needle
                .as_ref()
                .is_some_and(|canon| cmdline.contains(canon));
            if !matches_raw && !matches_canonical {
                continue;
            }
            children.push(format!("{proc_pid}:{}", cmdline.trim()));
        }
    }
    children
}

#[cfg(unix)]
#[tokio::test]
async fn validate_dir_fifo_head_is_prompt_and_leaves_no_child_processes() {
    let fixture = fixture().await;
    let repo = fixture.tmp.path().join("fifo-repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let fifo = repo.join(".git/HEAD");
    let output = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .output()
        .unwrap();
    assert!(output.status.success());

    let started = std::time::Instant::now();
    let response = api!(
        &fixture.router,
        Method::POST,
        "/api/fs/validate-dir",
        Some(json!({"path":repo.to_string_lossy().to_string()})),
        StatusCode::OK
    );
    let elapsed = started.elapsed();
    assert_eq!(response["valid"], true);
    assert_eq!(response["is_git_repo"], true);
    assert!(response["git_branch"].is_null());
    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "FIFO validation took {elapsed:?}: {response}"
    );
    #[cfg(target_os = "linux")]
    assert_eq!(
        direct_child_processes(fixture.tmp.path()),
        Vec::<String>::new(),
        "validate-dir left child processes behind"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn validate_dir_non_utf8_canonical_path_is_invalid_without_lossy_output() {
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::symlink;

    let fixture = fixture().await;
    let target = std::path::PathBuf::from(std::ffi::OsString::from_vec(
        b"validate-nonutf-\xff".to_vec(),
    ));
    let target = fixture.tmp.path().join(target);
    std::fs::create_dir_all(&target).unwrap();
    let link = fixture.tmp.path().join("valid-link-to-nonutf");
    symlink(&target, &link).unwrap();

    let response = api!(
        &fixture.router,
        Method::POST,
        "/api/fs/validate-dir",
        Some(json!({"path":link.to_string_lossy().to_string()})),
        StatusCode::OK
    );
    assert_eq!(response["valid"], false);
    assert_eq!(response["exists"], true);
    assert_eq!(response["is_dir"], true);
    assert!(response["canonical_path"].is_null());
    assert_eq!(
        response["message"],
        "OpenSUI can't use this folder because its path isn't valid text."
    );
}

#[tokio::test]
async fn auth_methods_are_validated_inferred_and_never_store_unused_keys() {
    let fixture = fixture().await;
    let unused_key = "sk-unused-hosted-key-731afc";
    let (status, text, _) = request(
        &fixture.router,
        Method::POST,
        "/api/provider-instances",
        Some(json!({
            "provider_id":"claude-code",
            "display_name":"invalid unused key",
            "auth_method":"cli_hosted",
            "api_key":unused_key
        })),
    )
    .await;
    assert!(
        !status.is_success(),
        "unused hosted key was accepted: {text}"
    );
    assert!(text.contains("cannot use it"));
    assert!(!text.contains(unused_key));

    let (status, text, _) = request(
        &fixture.router,
        Method::POST,
        "/api/provider-instances",
        Some(json!({
            "provider_id":"claude-code",
            "display_name":"unsupported method",
            "auth_method":"local_endpoint"
        })),
    )
    .await;
    assert!(
        !status.is_success(),
        "unsupported method was accepted: {text}"
    );
    assert!(text.contains("not supported"));

    let inferred_key = "sk-inferred-auth-method-64bc29";
    let created = api!(
        &fixture.router,
        Method::POST,
        "/api/provider-instances",
        Some(json!({
            "provider_id":"claude-code",
            "display_name":"inferred key method",
            "api_key":inferred_key
        })),
        StatusCode::CREATED
    )["instance"]
        .clone();
    assert_eq!(created["auth_method"], "api_key");
    assert_eq!(created["has_api_key"], true);
    assert_sqlite_lacks(fixture.engine.db(), inferred_key).await;
}

#[tokio::test]
async fn thread_creation_distinguishes_omitted_null_and_alternative_provider_pins() {
    let fixture = fixture().await;
    let (_text, instance) = create_instance(
        &fixture,
        "Pinned Claude",
        Some("sk-pin-semantics-90210"),
        None,
    )
    .await;
    let instance_id = instance["id"].as_str().unwrap().to_string();
    let agent = create_agent(&fixture).await;
    let agent_id = agent["id"].as_str().unwrap().to_string();
    api!(
        &fixture.router,
        Method::PATCH,
        &format!("/api/agents/{agent_id}"),
        Some(json!({"primary_provider_instance_id": instance_id})),
        StatusCode::OK
    );

    let inherited = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(json!({"agent_id":agent_id,"title":"omitted pin inherits"})),
        StatusCode::CREATED
    );
    assert_eq!(inherited["provider_instance_id"], instance_id);

    let explicit_null = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(json!({"agent_id":agent_id,"title":"explicit null pin","provider_instance_id":null})),
        StatusCode::CREATED
    );
    assert!(explicit_null["provider_instance_id"].is_null());

    let alternative = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(
            json!({"agent_id":agent_id,"title":"alternative provider omits pin","provider":"codex"})
        ),
        StatusCode::CREATED
    );
    assert_eq!(alternative["provider"], "codex");
    assert!(alternative["provider_instance_id"].is_null());
}

#[tokio::test]
async fn hosted_instance_execution_uses_private_managed_credential_root() {
    let fixture = fixture().await;
    let instance = api!(
        &fixture.router,
        Method::POST,
        "/api/provider-instances",
        Some(json!({
            "provider_id":"claude-code",
            "display_name":"Hosted isolated execution",
            "auth_method":"cli_hosted",
            "enabled":true,
            "is_default":true
        })),
        StatusCode::CREATED
    )["instance"]
        .clone();
    let instance_id = instance["id"].as_str().unwrap().to_string();
    let agent = create_agent(&fixture).await;
    let thread = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(json!({
            "agent_id":agent["id"],
            "title":"hosted isolated root execution",
            "provider_instance_id":instance_id
        })),
        StatusCode::CREATED
    );
    let reply = api!(
        &fixture.router,
        Method::POST,
        &format!("/api/threads/{}/messages", thread["id"].as_str().unwrap()),
        Some(json!({"content":"run hosted root test"})),
        StatusCode::OK
    );
    assert!(reply["content"]
        .as_str()
        .unwrap()
        .contains("mock completed"));
    let expected_root = fixture
        .tmp
        .path()
        .join("provider-credentials")
        .join(&instance_id)
        .canonicalize()
        .unwrap();
    let captured = fixture.captured.lock().unwrap().clone();
    assert_eq!(captured.len(), 1);
    let captured_root = captured[0]
        .managed_credential_root
        .as_deref()
        .expect("managed execution root");
    assert_ne!(captured_root, expected_root.as_path());
    assert_eq!(captured_root.parent(), expected_root.parent());
    assert!(captured_root
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(".opensui-dispatch-")));
    assert!(
        !captured_root.exists(),
        "dispatch credential snapshot is ephemeral"
    );
    assert!(captured[0].allow_host_auth_files);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&expected_root)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completed_response_discarded_by_takeover_still_records_exact_usage_only() {
    let fixture = fixture().await;
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    fixture
        .engine
        .providers()
        .register(Arc::new(MockProviderAdapter::new(
            "claude-code",
            "Blocking Claude",
            vec!["claude-code-mock-model".into()],
            Arc::new(move |req| {
                let _ = started_tx.send(());
                let _ = release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(5));
                Ok(ProviderTurnResponse {
                    provider_session_id: "sess-discarded-exact".into(),
                    assistant_text: "assistant text that must not be committed".into(),
                    usage: TokenUsage {
                        uncached_input_tokens: 32,
                        cached_input_tokens: 4,
                        output_tokens: 24,
                        reasoning_tokens: 2,
                    },
                    resumed_existing_session: req.resume_session_id.is_some(),
                    structured_output: None,
                    metadata: json!({"mock": true}),
                })
            }),
        )));
    let agent = create_agent(&fixture).await;
    let thread = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(json!({"agent_id":agent["id"],"title":"takeover usage accounting"})),
        StatusCode::CREATED
    );
    let thread_id = thread["id"].as_str().unwrap().to_string();
    let router = fixture.router.clone();
    let path = format!("/api/threads/{thread_id}/messages");
    let turn_task = tokio::spawn(async move {
        request(
            &router,
            Method::POST,
            &path,
            Some(json!({"content":"complete then discard"})),
        )
        .await
    });
    started_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    sqlx::query(
        "INSERT INTO human_takeovers (id, thread_id, mission_item_id, status, before_checkpoint_ref, after_checkpoint_ref, takeover_delta_json, user_note, started_at, completed_at) VALUES (?, ?, NULL, 'HUMAN_CONTROL', NULL, NULL, NULL, ?, ?, NULL)",
    )
    .bind("takeover_exact_usage")
    .bind(&thread_id)
    .bind("test takeover")
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(fixture.engine.db().pool())
    .await
    .unwrap();
    release_tx.send(()).unwrap();
    let (_status, _text, _) = turn_task.await.unwrap();

    let rows = sqlx::query(
        "SELECT uncached_input_tokens, cached_input_tokens, output_tokens, reasoning_tokens, usage_status, turn_seq, metadata_json FROM usage_ledger WHERE thread_id = ?",
    )
    .bind(&thread_id)
    .fetch_all(fixture.engine.db().pool())
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.try_get::<i64, _>("uncached_input_tokens").unwrap(), 32);
    assert_eq!(row.try_get::<i64, _>("cached_input_tokens").unwrap(), 4);
    assert_eq!(row.try_get::<i64, _>("output_tokens").unwrap(), 24);
    assert_eq!(row.try_get::<i64, _>("reasoning_tokens").unwrap(), 2);
    assert_eq!(
        row.try_get::<String, _>("usage_status").unwrap(),
        "COMPLETE"
    );
    assert!(row.try_get::<Option<i64>, _>("turn_seq").unwrap().is_none());
    let metadata: Value =
        serde_json::from_str(&row.try_get::<String, _>("metadata_json").unwrap()).unwrap();
    assert_eq!(metadata["discarded_by_takeover"], true);

    let assistant_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ? AND role = 'assistant'",
    )
    .bind(&thread_id)
    .fetch_one(fixture.engine.db().pool())
    .await
    .unwrap();
    assert_eq!(assistant_count, 0);
    let checkpoint_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM turn_checkpoints WHERE thread_id = ?")
            .bind(&thread_id)
            .fetch_one(fixture.engine.db().pool())
            .await
            .unwrap();
    assert_eq!(checkpoint_count, 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_turn_records_usage_as_explicitly_unknown() {
    let fixture = fixture().await;
    struct PendingProvider(tokio::sync::Notify);

    #[async_trait::async_trait]
    impl ProviderAdapter for PendingProvider {
        fn provider_id(&self) -> &'static str {
            "claude-code"
        }
        fn capabilities(&self) -> ProviderCapabilities {
            MockProviderAdapter::echo(self.provider_id()).capabilities()
        }
        async fn execute_turn(
            &self,
            _: ProviderTurnRequest,
        ) -> Result<ProviderTurnResponse, ProviderError> {
            self.0.notify_one();
            std::future::pending().await
        }
    }
    let provider = Arc::new(PendingProvider(tokio::sync::Notify::new()));
    fixture.engine.providers().register(provider.clone());
    let agent = create_agent(&fixture).await;
    let repo_dir = fixture.tmp.path().join("cancelled-turn-repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let thread = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(
            json!({"agent_id":agent["id"],"title":"cancelled usage accounting","repo_path":repo_dir})
        ),
        StatusCode::CREATED
    );
    let thread_id = thread["id"].as_str().unwrap().to_string();
    let router = fixture.router.clone();
    let path = format!("/api/threads/{thread_id}/messages");
    let turn_task = tokio::spawn(async move {
        request(
            &router,
            Method::POST,
            &path,
            Some(json!({"content":"cancel before completion"})),
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(3), provider.0.notified())
        .await
        .expect("provider dispatch did not start");
    api!(
        &fixture.router,
        Method::POST,
        &format!("/api/threads/{thread_id}/takeovers"),
        Some(json!({"user_note":"operator takes over before completion"})),
        StatusCode::CREATED
    );
    let (_status, _text, _) = turn_task.await.unwrap();

    let rows = sqlx::query(
        "SELECT uncached_input_tokens, cached_input_tokens, output_tokens, reasoning_tokens, usage_status, turn_seq, cost_usd FROM usage_ledger WHERE thread_id = ?",
    )
    .bind(&thread_id)
    .fetch_all(fixture.engine.db().pool())
    .await
    .unwrap();
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(
        row.try_get::<String, _>("usage_status").unwrap(),
        "UNAVAILABLE"
    );
    for column in [
        "uncached_input_tokens",
        "cached_input_tokens",
        "output_tokens",
        "reasoning_tokens",
    ] {
        assert_eq!(row.try_get::<i64, _>(column).unwrap(), 0, "{column}");
    }
    assert!(row.try_get::<Option<i64>, _>("turn_seq").unwrap().is_none());
    assert_eq!(row.try_get::<f64, _>("cost_usd").unwrap(), 0.0);
    let assistant_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM thread_messages WHERE thread_id = ? AND role = 'assistant'",
    )
    .bind(&thread_id)
    .fetch_one(fixture.engine.db().pool())
    .await
    .unwrap();
    assert_eq!(assistant_count, 0);
}

#[tokio::test]
async fn instance_usage_links_only_provider_verified_quota_account_identity() {
    let fixture = fixture().await;
    let now = chrono::Utc::now();
    let account = opensui_quota::ProviderAccount {
        id: "acct-verified-claude".into(),
        provider: "claude-code".into(),
        environment_id: "local".into(),
        label: Some("Verified Claude".into()),
        email: Some("verified@example.com".into()),
        workspace_id: None,
        plan: None,
        auth_kind: opensui_quota::AuthKind::SubscriptionOAuth,
        credential_ref: None,
        credential_fingerprint: Some("acct-verified-fingerprint".into()),
        pool_strategy: opensui_quota::PoolStrategy::LeastLoaded,
        interactive_reserve_percent: 20.0,
        enabled: true,
        health_state: opensui_quota::ProviderHealthState::Ok,
        health_message: None,
        last_probe_at: None,
        created_at: now,
        updated_at: now,
    };
    let quota_repo = opensui_quota::QuotaRepository::new(fixture.engine.db().clone());
    quota_repo.upsert_provider_account(&account).await.unwrap();
    quota_repo
        .record_snapshot(&opensui_quota::QuotaSnapshot {
            provider_account_id: account.id.clone(),
            checked_at: now,
            windows: vec![opensui_quota::QuotaWindow {
                id: "session".into(),
                kind: opensui_quota::QuotaWindowKind::Session,
                label: "Session".into(),
                used_percent: 10.0,
                resets_at: None,
                window_duration_mins: Some(300),
                model_ids: None,
                provider_ids: None,
                unit: opensui_quota::QuotaUnit::PercentOnly,
                used_amount: None,
                limit_amount: None,
            }],
            reset_credits: None,
            zero_spend_cap: false,
            evidence: opensui_quota::ProbeEvidence::OAuthEndpoint,
            staleness_seconds: 0,
            unavailable: None,
            raw_hash: None,
        })
        .await
        .unwrap();

    let instance = api!(
        &fixture.router,
        Method::POST,
        "/api/provider-instances",
        Some(json!({
            "provider_id":"claude-code",
            "display_name":"Hosted quota identity",
            "auth_method":"cli_hosted",
            "enabled":true,
            "is_default":true
        })),
        StatusCode::CREATED
    )["instance"]
        .clone();
    let instance_id = instance["id"].as_str().unwrap().to_string();
    let agent = create_agent(&fixture).await;

    let unverified_thread = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(
            json!({"agent_id":agent["id"],"title":"unverified instance quota","provider_instance_id":instance_id})
        ),
        StatusCode::CREATED
    );
    let unverified_thread_id = unverified_thread["id"].as_str().unwrap().to_string();
    api!(
        &fixture.router,
        Method::POST,
        &format!("/api/threads/{unverified_thread_id}/messages"),
        Some(json!({"content":"unverified account remains null"})),
        StatusCode::OK
    );
    let unverified_account: Option<String> = sqlx::query_scalar(
        "SELECT provider_account_id FROM usage_ledger WHERE thread_id = ? ORDER BY occurred_at DESC LIMIT 1",
    )
    .bind(&unverified_thread_id)
    .fetch_one(fixture.engine.db().pool())
    .await
    .unwrap();
    assert_eq!(unverified_account, None);

    fixture
        .engine
        .db()
        .update_provider_instance_auth_probe(
            &instance_id,
            ProviderAuthState::SignedIn,
            Some("verified@example.com / OpenSUI"),
            chrono::Utc::now(),
            None,
        )
        .await
        .unwrap();
    let verified_thread = api!(
        &fixture.router,
        Method::POST,
        "/api/threads",
        Some(
            json!({"agent_id":agent["id"],"title":"verified instance quota","provider_instance_id":instance_id})
        ),
        StatusCode::CREATED
    );
    let verified_thread_id = verified_thread["id"].as_str().unwrap().to_string();
    api!(
        &fixture.router,
        Method::POST,
        &format!("/api/threads/{verified_thread_id}/messages"),
        Some(json!({"content":"verified account links exactly"})),
        StatusCode::OK
    );
    let verified_account: Option<String> = sqlx::query_scalar(
        "SELECT provider_account_id FROM usage_ledger WHERE thread_id = ? ORDER BY occurred_at DESC LIMIT 1",
    )
    .bind(&verified_thread_id)
    .fetch_one(fixture.engine.db().pool())
    .await
    .unwrap();
    assert_eq!(verified_account.as_deref(), Some(account.id.as_str()));
}

#[tokio::test]
async fn probe_provider_models_validates_cwd_redacts_warnings_and_orders_providers() {
    struct ProbingTestAdapter {
        id: &'static str,
        installed: bool,
        binary_available: bool,
        warning: Option<String>,
        seen_cwd: Option<Arc<Mutex<Option<std::path::PathBuf>>>>,
    }

    #[async_trait::async_trait]
    impl ProviderAdapter for ProbingTestAdapter {
        fn provider_id(&self) -> &'static str {
            self.id
        }
        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities {
                provider_id: self.id.into(),
                display_name: self.id.into(),
                models: vec!["default".into()],
                supports_resume: true,
                supports_native_compact: false,
                supports_mcp: true,
                binary_available: self.binary_available,
                installed: self.installed,
                model_details: Vec::new(),
                models_source: Some("static".into()),
            }
        }
        async fn execute_turn(
            &self,
            req: ProviderTurnRequest,
        ) -> Result<ProviderTurnResponse, ProviderError> {
            MockProviderAdapter::echo(self.id).execute_turn(req).await
        }
        async fn probe_models(
            &self,
            cwd: &std::path::Path,
            _refresh: bool,
            _install_if_missing: bool,
            redaction: &opensui_vault::RedactionRegistry,
        ) -> Result<opensui_acp::ProviderModelProbeResult, ProviderError> {
            if let Some(slot) = &self.seen_cwd {
                *slot.lock().unwrap() = Some(cwd.to_path_buf());
            }
            Ok(opensui_acp::ProviderModelProbeResult {
                provider_id: self.id.into(),
                models: vec!["live-model-1".into(), "vault-secret-value-9999".into()],
                model_details: vec![
                    opensui_acp::ProviderModelInfo {
                        id: "live-model-1".into(),
                        name: Some("Live Model 1".into()),
                        description: Some("Discovered live".into()),
                    },
                    opensui_acp::ProviderModelInfo {
                        id: "vault-secret-value-9999".into(),
                        name: Some("Should drop".into()),
                        description: None,
                    },
                ],
                source: "acp_live".into(),
                cached_at: Some(chrono::Utc::now()),
                binary_available: self.binary_available,
                installed: self.installed,
                auth_required: false,
                warning: self.warning.as_deref().map(|w| redaction.redact_text(w)),
            })
        }
    }

    let fixture = fixture().await;
    let seen_cwd = Arc::new(Mutex::new(None));
    fixture
        .engine
        .redaction()
        .register_secret("vault-secret-value-9999");
    fixture
        .engine
        .providers()
        .register(Arc::new(ProbingTestAdapter {
            id: "acp:aaa-uninstalled",
            installed: false,
            binary_available: true,
            warning: None,
            seen_cwd: None,
        }));
    fixture
        .engine
        .providers()
        .register(Arc::new(ProbingTestAdapter {
            id: "acp:bbb-installed",
            installed: true,
            binary_available: true,
            warning: Some("note with vault-secret-value-9999 inside".into()),
            seen_cwd: Some(Arc::clone(&seen_cwd)),
        }));

    // Unknown provider -> 404
    let (missing_status, _, _) = request(
        &fixture.router,
        Method::POST,
        "/api/providers/no-such-provider/probe-models",
        Some(json!({})),
    )
    .await;
    assert_eq!(missing_status, StatusCode::NOT_FOUND);

    // Invalid cwd traversal -> 400
    let (bad_cwd_status, _, _) = request(
        &fixture.router,
        Method::POST,
        "/api/providers/acp:bbb-installed/probe-models",
        Some(json!({"cwd": "/tmp/../etc"})),
    )
    .await;
    assert_eq!(bad_cwd_status, StatusCode::BAD_REQUEST);

    // Symlink cwd -> 400
    #[cfg(unix)]
    {
        let symlink_path = fixture.tmp.path().join("cwd-link");
        std::os::unix::fs::symlink(fixture.tmp.path(), &symlink_path).unwrap();
        let (sym_status, _, _) = request(
            &fixture.router,
            Method::POST,
            "/api/providers/acp:bbb-installed/probe-models",
            Some(json!({"cwd": symlink_path})),
        )
        .await;
        assert_eq!(sym_status, StatusCode::BAD_REQUEST);
    }

    // Omitted cwd -> fresh ephemeral temp dir (never $HOME), cleaned up after return
    let ok_ephemeral = api!(
        &fixture.router,
        Method::POST,
        "/api/providers/acp:bbb-installed/probe-models",
        Some(json!({"refresh": true})),
        StatusCode::OK
    );
    let ephemeral_used = seen_cwd
        .lock()
        .unwrap()
        .clone()
        .expect("probe received cwd");
    if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
        let canon_home = home.canonicalize().unwrap_or(home);
        assert_ne!(
            ephemeral_used, canon_home,
            "omitted cwd must never default to $HOME"
        );
    }
    assert!(
        !ephemeral_used.exists(),
        "ephemeral probe dir must be removed after probe completes: {}",
        ephemeral_used.display()
    );
    assert_eq!(ok_ephemeral["models"], json!(["live-model-1"]));
    assert_eq!(ok_ephemeral["model_details"].as_array().unwrap().len(), 1);

    // Valid explicit cwd -> 200 with redacted warning, secret model dropped from both lists
    let ok = api!(
        &fixture.router,
        Method::POST,
        "/api/providers/acp:bbb-installed/probe-models",
        Some(json!({"refresh": true, "cwd": fixture.tmp.path()})),
        StatusCode::OK
    );
    assert_eq!(ok["provider_id"], "acp:bbb-installed");
    assert_eq!(ok["models"], json!(["live-model-1"]));
    assert_eq!(ok["model_details"].as_array().unwrap().len(), 1);
    assert_eq!(ok["model_details"][0]["name"], "Live Model 1");
    assert_eq!(ok["source"], "acp_live");
    assert_eq!(ok["installed"], true);
    let warning = ok["warning"].as_str().unwrap();
    assert!(
        !warning.contains("vault-secret-value-9999"),
        "warning leaked secret: {warning}"
    );

    // Provider ordering places installed ACP ahead of uninstalled ACP.
    let providers = api!(
        &fixture.router,
        Method::GET,
        "/api/providers",
        Option::<Value>::None,
        StatusCode::OK
    );
    let ids: Vec<&str> = providers
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|p| p["provider_id"].as_str())
        .collect();
    let installed_idx = ids
        .iter()
        .position(|id| *id == "acp:bbb-installed")
        .unwrap();
    let uninstalled_idx = ids
        .iter()
        .position(|id| *id == "acp:aaa-uninstalled")
        .unwrap();
    assert!(installed_idx < uninstalled_idx, "bad order: {ids:?}");
}

#[cfg(unix)]
#[tokio::test]
async fn remote_callback_url_login_and_probe_models_with_instance_credentials() {
    use sha2::{Digest, Sha256};

    let fixture = fixture().await;
    let registry_dir = fixture.tmp.path().join("acp-registry");
    let install_dir = registry_dir.join("installed").join("antigravity-acp");
    std::fs::create_dir_all(&install_dir).unwrap();

    // Fake `antigravity` executable that supports both:
    // - `login --no-browser` / `login --status`
    // - ACP stdio (`--acp` or default when called by AcpProtocolClient)
    let bin_path = install_dir.join("antigravity");
    let script = r#"#!/usr/bin/env python3
import json, os, sys

args = sys.argv[1:]
home = os.environ.get("HOME", "")
token_path = os.path.join(home, ".gemini", "antigravity-cli", "antigravity-oauth-token")

if args == ["login", "--no-browser"]:
    sys.stdout.write("Open this URL in a browser to sign in with Google:\n\n")
    sys.stdout.write("  https://accounts.google.com/o/oauth2/auth?client_id=abc&redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback&response_type=code\n\n")
    sys.stdout.write("Paste the authorization code (or full callback URL) and press Enter: ")
    sys.stdout.flush()
    raw = sys.stdin.readline().strip()
    if "code=" in raw:
        code = raw.split("code=", 1)[1].split("&", 1)[0]
    else:
        code = raw
    sys.stdout.write(f"\nReceived code={code}\n")
    sys.stdout.flush()
    if not code:
        sys.exit(1)
    os.makedirs(os.path.dirname(token_path), exist_ok=True)
    with open(token_path, "w", encoding="utf-8") as f:
        json.dump({"access_token": f"ya29.fake_access_{code}"}, f)
    sys.exit(0)

if args == ["login", "--status"]:
    if os.path.isfile(token_path):
        sys.stdout.write("Signed in as remote@antigravity.example\n")
        sys.exit(0)
    sys.stdout.write("Not signed in\n")
    sys.exit(1)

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
        send({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1,"agentCapabilities":{},"authMethods":[{"id":"oauth","name":"Google OAuth"}],"agentInfo":{"name":"antigravity"}}})
    elif method == "session/new":
        if not os.path.isfile(token_path):
            send({"jsonrpc":"2.0","id":mid,"error":{"code":-32000,"message":"Authentication required"}})
        else:
            send({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"s-ag","models":{"availableModels":[{"modelId":"gemini-3-pro","name":"Gemini 3 Pro"}]}}})
"#;
    std::fs::write(&bin_path, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let sha_hex = format!("{:x}", Sha256::digest(std::fs::read(&bin_path).unwrap()));

    let registry_doc = json!({
        "version": "1.0.0",
        "agents": [{
            "id": "antigravity-acp",
            "name": "Google Antigravity",
            "version": "1.0.0",
            "description": "Remote callback test agent",
            "authors": ["OpenSUI Test"],
            "license": "MIT",
            "license_url": "https://example.invalid/license",
            "distribution": {
                "binary": {
                    opensui_acp::acp_registry::host_target_key(): {
                        "archive": "https://example.invalid/ag.tar.gz",
                        "sha256": sha_hex,
                        "cmd": "antigravity",
                        "args": []
                    }
                }
            }
        }],
        "extensions": []
    });
    std::fs::write(
        registry_dir.join("registry.json"),
        serde_json::to_vec_pretty(&registry_doc).unwrap(),
    )
    .unwrap();
    let installed = json!({
        "antigravity-acp": {
            "agent_id": "antigravity-acp",
            "active": {
                "version": "1.0.0",
                "distribution_kind": "binary",
                "program": bin_path,
                "args": [],
                "env": {},
                "install_dir": install_dir,
                "checksum_verified": true,
                "observed_sha256": sha_hex
            },
            "previous": null,
            "updated_at": chrono::Utc::now()
        }
    });
    std::fs::write(
        registry_dir.join("installed.json"),
        serde_json::to_vec_pretty(&installed).unwrap(),
    )
    .unwrap();
    fixture.engine.acp_refresh_providers();

    // 1) Catalog lists acp:antigravity-acp with CliHosted + OAuthBrowser.
    let listed = api!(
        &fixture.router,
        Method::GET,
        "/api/provider-instances",
        Option::<Value>::None,
        StatusCode::OK
    );
    let ag_entry = listed["catalog"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["provider_id"] == "acp:antigravity-acp")
        .expect("acp:antigravity-acp in catalog");
    assert_eq!(
        ag_entry["supported_auth_methods"],
        json!(["cli_hosted", "o_auth_browser"])
    );

    // 2) Create instance for acp:antigravity-acp and claude-code (for mismatch test).
    let created = api!(
        &fixture.router,
        Method::POST,
        "/api/provider-instances",
        Some(json!({
            "provider_id": "acp:antigravity-acp",
            "display_name": "Google Antigravity",
            "auth_method": "cli_hosted",
            "is_default": true
        })),
        StatusCode::CREATED
    );
    let ag_id = created["instance"]["id"].as_str().unwrap().to_string();
    let claude = api!(
        &fixture.router,
        Method::POST,
        "/api/provider-instances",
        Some(json!({
            "provider_id": "claude-code",
            "display_name": "Claude Code",
            "auth_method": "cli_hosted"
        })),
        StatusCode::CREATED
    );
    let claude_id = claude["instance"]["id"].as_str().unwrap().to_string();

    // 3) Before login, probe-models returns auth_required: true.
    let pre_probe = api!(
        &fixture.router,
        Method::POST,
        "/api/providers/acp:antigravity-acp/probe-models",
        Some(json!({ "refresh": true, "provider_instance_id": ag_id })),
        StatusCode::OK
    );
    assert_eq!(pre_probe["auth_required"], true);
    assert!(pre_probe["warning"]
        .as_str()
        .unwrap()
        .contains("Sign in to Google Antigravity"));

    // 4) Mismatched provider_instance_id -> 400 Bad Request.
    let (mismatch_status, _, _) = request(
        &fixture.router,
        Method::POST,
        "/api/providers/acp:antigravity-acp/probe-models",
        Some(json!({ "refresh": true, "provider_instance_id": claude_id })),
    )
    .await;
    assert_eq!(mismatch_status, StatusCode::BAD_REQUEST);

    // 4b) Disabled explicit provider_instance_id -> 400 Bad Request.
    let disabled = api!(
        &fixture.router,
        Method::POST,
        "/api/provider-instances",
        Some(json!({
            "provider_id": "acp:antigravity-acp",
            "display_name": "Disabled Antigravity",
            "auth_method": "cli_hosted",
            "enabled": false
        })),
        StatusCode::CREATED
    );
    let disabled_id = disabled["instance"]["id"].as_str().unwrap();
    let (disabled_status, _, _) = request(
        &fixture.router,
        Method::POST,
        "/api/providers/acp:antigravity-acp/probe-models",
        Some(json!({ "refresh": true, "provider_instance_id": disabled_id })),
    )
    .await;
    assert_eq!(disabled_status, StatusCode::BAD_REQUEST);

    // 5) Start login: extracts Google OAuth URL with NO loopback tunnel.
    let started = api!(
        &fixture.router,
        Method::POST,
        &format!("/api/provider-instances/{ag_id}/login/start"),
        Some(json!({})),
        StatusCode::OK
    );
    let session_id = started["session"]["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(started["session"]["oauth_tunnel_session_id"].is_null());
    assert!(started["session"]["authorization_url"]
        .as_str()
        .unwrap()
        .starts_with("https://accounts.google.com/o/oauth2/auth"));

    // 6) Invalid callback_url is rejected with 400 without echoing its secret query.
    let (bad_cb_status, _, bad_cb_body) = request(
        &fixture.router,
        Method::POST,
        &format!("/api/provider-instances/{ag_id}/login/{session_id}/submit"),
        Some(json!({ "callback_url": "ftp://evil.example/cb?code=LEAK_BAD_777" })),
    )
    .await;
    assert_eq!(bad_cb_status, StatusCode::BAD_REQUEST);
    assert!(!bad_cb_body.to_string().contains("LEAK_BAD_777"));

    // 7) Valid remote callback_url pipes directly to stdin, completes login, and scrubs secret.
    let submitted = api!(
        &fixture.router,
        Method::POST,
        &format!("/api/provider-instances/{ag_id}/login/{session_id}/submit"),
        Some(json!({
            "callback_url": "https://antigravity.google/oauth-callback?code=REMOTE_SECRET_999&state=csrf_state_123"
        })),
        StatusCode::OK
    );
    assert_eq!(submitted["session"]["status"], "completed");
    assert_eq!(submitted["instance"]["auth_state"], "signed_in");
    let raw_submitted = submitted.to_string();
    assert!(!raw_submitted.contains("REMOTE_SECRET_999"));
    assert!(!raw_submitted.contains("csrf_state_123"));

    // 8) probe-models with provider_instance_id stages credentials and returns live models!
    let post_probe = api!(
        &fixture.router,
        Method::POST,
        "/api/providers/acp:antigravity-acp/probe-models",
        Some(json!({ "refresh": true, "provider_instance_id": ag_id })),
        StatusCode::OK
    );
    assert_eq!(post_probe["auth_required"], false);
    assert_eq!(post_probe["source"], "acp_live");
    assert_eq!(post_probe["models"], json!(["gemini-3-pro"]));

    // 9) probe-models without provider_instance_id auto-picks the signed-in default instance.
    let auto_probe = api!(
        &fixture.router,
        Method::POST,
        "/api/providers/acp:antigravity-acp/probe-models",
        Some(json!({ "refresh": true })),
        StatusCode::OK
    );
    assert_eq!(auto_probe["auth_required"], false);
    assert_eq!(auto_probe["models"], json!(["gemini-3-pro"]));
}

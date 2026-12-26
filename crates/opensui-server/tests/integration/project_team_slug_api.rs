use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{Method, StatusCode};
use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_protocol::{
    AccessPolicy, BusyMessageMode, CreateAgentRequest, CreateProjectRequest, ExecutionRole,
    ProjectStartConfirmationMode, SuiDropletConfig,
};
use opensui_server::build_router_with_web_dist;
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use tower::ServiceExt;

const TOKEN: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

struct Fixture {
    engine: Arc<OrchestratorEngine>,
    router: axum::Router,
    _tmp: tempfile::TempDir,
}

async fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo("mock")));
    let engine = OrchestratorEngine::new_with_security(
        db,
        providers,
        tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
        None,
        None,
        None,
        Some(TOKEN.to_string()),
    );
    engine.set_opensui_data_dir(tmp.path().to_path_buf());
    let dist = tmp.path().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><div id=root></div>",
    )
    .unwrap();
    let router = build_router_with_web_dist(engine.clone(), Some(dist));
    Fixture {
        engine,
        router,
        _tmp: tmp,
    }
}

async fn create_agent(engine: &OrchestratorEngine, name: &str) -> String {
    engine
        .db()
        .create_agent(CreateAgentRequest {
            name: name.into(),
            role_title: "Test Agent".into(),
            execution_role: ExecutionRole::Orchestrator,
            workspace_path: format!("/tmp/{name}"),
            standing_instructions: String::new(),
            droplet_config: SuiDropletConfig::default(),
            primary_provider: "mock".into(),
            primary_provider_instance_id: None,
            primary_model: "mock-model".into(),
            reasoning_effort: "medium".into(),
            backup_models: vec![],
            delegation_policy: Default::default(),
            access_policy: AccessPolicy::AskFirst,
            busy_message_mode: BusyMessageMode::Queue,
            handoff_token_cap: 8_000,
            auto_compact_threshold_pct: 80,
            target_environment_id: None,
        })
        .await
        .unwrap()
        .id
}

async fn create_project(engine: &OrchestratorEngine, slug: &str) -> String {
    engine
        .create_project(CreateProjectRequest {
            slug: slug.into(),
            name: format!("Project {slug}"),
            description: String::new(),
            repo_path: None,
            default_branch: "main".into(),
            aliases: vec![],
            tags: vec![],
            default_access_policy: AccessPolicy::AskFirst,
            start_confirmation_mode: ProjectStartConfirmationMode::AlwaysConfirm,
        })
        .await
        .unwrap()
        .id
}

fn bearer() -> Vec<(&'static str, String)> {
    vec![
        ("host", "127.0.0.1:4310".into()),
        ("authorization", format!("Bearer {TOKEN}")),
    ]
}

async fn request(
    router: &axum::Router,
    method: Method,
    path: &str,
    headers: Vec<(&str, String)>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = axum::http::Request::builder().method(method).uri(path);
    for (key, value) in headers {
        builder = builder.header(key, value);
    }
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let response = router
        .clone()
        .oneshot(
            builder
                .body(axum::body::Body::from(
                    body.map(|body| serde_json::to_vec(&body).unwrap())
                        .unwrap_or_default(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes).to_string()));
    (status, json)
}

fn assignment<'a>(body: &'a Value, agent_id: &str) -> &'a Value {
    body["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["agent_id"] == agent_id)
        .unwrap()
}

#[tokio::test]
async fn single_agent_upsert_is_atomic_and_preserves_roster_membership() {
    let fixture = fixture().await;
    let project_id = create_project(&fixture.engine, "team-api").await;
    let first = create_agent(&fixture.engine, "team-api-first").await;
    let second = create_agent(&fixture.engine, "team-api-second").await;
    let third = create_agent(&fixture.engine, "team-api-third").await;
    let fourth = create_agent(&fixture.engine, "team-api-fourth").await;
    let upsert_path = |agent_id: &str| format!("/api/projects/{project_id}/agents/{agent_id}");

    let (status, _) = request(
        &fixture.router,
        Method::PUT,
        &upsert_path(&first),
        vec![("host", "127.0.0.1:4310".into())],
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = request(
        &fixture.router,
        Method::PUT,
        &format!("/api/projects/missing-project/agents/{first}"),
        bearer(),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = request(
        &fixture.router,
        Method::PUT,
        &format!("/api/projects/{project_id}/agents/missing-agent"),
        bearer(),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, body) = request(
        &fixture.router,
        Method::PUT,
        &upsert_path(&first),
        bearer(),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["agents"].as_array().unwrap().len(), 1);
    assert_eq!(assignment(&body, &first)["role_in_project"], "member");
    assert_eq!(assignment(&body, &first)["is_primary"], false);

    let (status, body) = request(
        &fixture.router,
        Method::PUT,
        &upsert_path(&second),
        bearer(),
        Some(json!({"make_primary_if_none": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(assignment(&body, &second)["is_primary"], true);
    assert_eq!(assignment(&body, &first)["is_primary"], false);

    let before_first = assignment(&body, &first).clone();
    let before_second_created_at = assignment(&body, &second)["created_at"].clone();
    let (status, body) = request(
        &fixture.router,
        Method::PUT,
        &upsert_path(&second),
        bearer(),
        Some(json!({"role_in_project":"reviewer"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(assignment(&body, &second)["role_in_project"], "reviewer");
    assert_eq!(assignment(&body, &second)["is_primary"], true);
    assert_eq!(
        assignment(&body, &second)["created_at"],
        before_second_created_at
    );
    assert_eq!(&before_first, assignment(&body, &first));

    let (status, body) = request(
        &fixture.router,
        Method::PUT,
        &upsert_path(&first),
        bearer(),
        Some(json!({"is_primary":true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(assignment(&body, &first)["is_primary"], true);
    assert_eq!(assignment(&body, &second)["is_primary"], false);
    assert_eq!(
        body["agents"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["is_primary"] == true)
            .count(),
        1
    );

    let third_path = upsert_path(&third);
    let fourth_path = upsert_path(&fourth);
    let third_request = request(
        &fixture.router,
        Method::PUT,
        &third_path,
        bearer(),
        Some(json!({"role_in_project":"third-role"})),
    );
    let fourth_request = request(
        &fixture.router,
        Method::PUT,
        &fourth_path,
        bearer(),
        Some(json!({"role_in_project":"fourth-role"})),
    );
    let ((third_status, third_body), (fourth_status, fourth_body)) =
        tokio::join!(third_request, fourth_request);
    assert_eq!(third_status, StatusCode::OK, "{third_body}");
    assert_eq!(fourth_status, StatusCode::OK, "{fourth_body}");

    let (status, body) = request(
        &fixture.router,
        Method::PUT,
        &upsert_path(&third),
        bearer(),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(assignment(&body, &third)["role_in_project"], "third-role");

    let (status, body) = request(
        &fixture.router,
        Method::PUT,
        &upsert_path(&fourth),
        bearer(),
        Some(json!({"is_primary":true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(assignment(&body, &fourth)["role_in_project"], "fourth-role");
    assert_eq!(assignment(&body, &fourth)["is_primary"], true);
    assert_eq!(assignment(&body, &first)["is_primary"], false);

    let (status, project) = request(
        &fixture.router,
        Method::GET,
        &format!("/api/projects/{project_id}"),
        bearer(),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{project}");
    let roster = project["agents"].as_array().unwrap();
    assert_eq!(roster.len(), 4);
    for (agent_id, role) in [
        (first.as_str(), "member"),
        (second.as_str(), "reviewer"),
        (third.as_str(), "third-role"),
        (fourth.as_str(), "fourth-role"),
    ] {
        assert!(
            roster
                .iter()
                .any(|row| row["agent_id"] == agent_id && row["role_in_project"] == role),
            "missing {agent_id} with {role} in {roster:?}"
        );
    }
}

#[tokio::test]
async fn slug_conflicts_are_coded_for_create_and_update_including_archived_projects() {
    let fixture = fixture().await;
    let create_body = |slug: &str, name: &str| json!({"slug":slug,"name":name});

    let (status, body) = request(
        &fixture.router,
        Method::POST,
        "/api/projects",
        bearer(),
        Some(create_body("taken-name", "Taken Name")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let first_id = body["project"]["id"].as_str().unwrap().to_string();

    let expected = json!({
        "error":"slug_taken",
        "message":"Another project already uses the short name “taken-name”.",
        "slug":"taken-name"
    });
    let (status, body) = request(
        &fixture.router,
        Method::POST,
        "/api/projects",
        bearer(),
        Some(create_body("taken-name", "Duplicate Name")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body, expected);

    let (status, body) = request(
        &fixture.router,
        Method::PATCH,
        &format!("/api/projects/{first_id}"),
        bearer(),
        Some(json!({"archived":true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = request(
        &fixture.router,
        Method::POST,
        "/api/projects",
        bearer(),
        Some(create_body("taken-name", "Archived Duplicate")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body, expected);

    let (status, body) = request(
        &fixture.router,
        Method::POST,
        "/api/projects",
        bearer(),
        Some(create_body("unique-name", "Unique Name")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let second_id = body["project"]["id"].as_str().unwrap().to_string();
    let (status, body) = request(
        &fixture.router,
        Method::PATCH,
        &format!("/api/projects/{second_id}"),
        bearer(),
        Some(json!({"slug":"taken-name"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body, expected);

    let (status, body) = request(
        &fixture.router,
        Method::PATCH,
        &format!("/api/projects/{second_id}"),
        bearer(),
        Some(json!({"name":"Still Unique"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["project"]["slug"], "unique-name");
}

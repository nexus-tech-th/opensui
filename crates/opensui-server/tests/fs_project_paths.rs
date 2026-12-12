use std::path::Path;
use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{Method, StatusCode};
use opensui_acp::ProviderRegistry;
use opensui_db::Database;
use opensui_engine::OrchestratorEngine;
use opensui_server::build_router_with_web_dist;
use opensui_vault::RedactionRegistry;
use serde_json::{json, Value};
use tower::ServiceExt;

const TOKEN: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

struct Fixture {
    router: axum::Router,
    _data_tmp: tempfile::TempDir,
    home_tmp: tempfile::TempDir,
}

fn fake_repo(path: &Path, branch: &str) {
    std::fs::create_dir_all(path.join(".git")).unwrap();
    std::fs::write(
        path.join(".git/HEAD"),
        format!("ref: refs/heads/{branch}\n"),
    )
    .unwrap();
}

async fn fixture() -> Fixture {
    std::env::set_var("OPENSUI_DAEMON_TOKEN", TOKEN);
    let data_tmp = tempfile::tempdir().unwrap();
    let home_tmp = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", home_tmp.path());
    let db = Database::connect_in_memory().await.unwrap();
    let providers = ProviderRegistry::new();
    providers.register(Arc::new(opensui_acp::MockProviderAdapter::echo("mock")));
    let engine = OrchestratorEngine::new(
        db,
        providers,
        data_tmp.path().join("worktrees"),
        RedactionRegistry::new(),
        None,
    );
    engine.set_opensui_data_dir(data_tmp.path().to_path_buf());
    let dist = data_tmp.path().join("dist");
    std::fs::create_dir_all(&dist).unwrap();
    std::fs::write(
        dist.join("index.html"),
        "<!doctype html><div id=root></div>",
    )
    .unwrap();
    let router = build_router_with_web_dist(engine, Some(dist));
    Fixture {
        router,
        _data_tmp: data_tmp,
        home_tmp,
    }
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

fn project_json(project: &Value) -> &Value {
    project.get("project").unwrap_or(project)
}

fn filesystem_root_path() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let current = std::env::current_dir().unwrap();
        let mut root = std::path::PathBuf::new();
        for component in current.components() {
            root.push(component.as_os_str());
            if matches!(component, std::path::Component::RootDir) {
                break;
            }
        }
        assert!(root.is_absolute());
        root
    }
    #[cfg(not(windows))]
    {
        std::path::PathBuf::from("/")
    }
}

fn missing_absolute_path(relative: &str) -> String {
    filesystem_root_path()
        .join(relative)
        .to_string_lossy()
        .into_owned()
}

/// Canonicalize the way engine-reported paths are produced: on Windows
/// `std::fs::canonicalize` returns verbatim `\\?\`-prefixed paths while the
/// engine strips that prefix for drive-letter paths.
fn canonical_text(path: &std::path::Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap();
    let text = canonical.to_string_lossy().into_owned();
    #[cfg(windows)]
    if let Some(rest) = text.strip_prefix("\\\\?\\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return rest.to_string();
        }
    }
    text
}

#[tokio::test]
async fn fs_routes_and_project_path_contract_are_enforced() {
    let fixture = fixture().await;
    let home = fixture.home_tmp.path().to_path_buf();
    let repo = home.join("repo-one");
    let other = home.join("other-repo");
    fake_repo(&repo, "main");
    fake_repo(&other, "feature");
    std::fs::create_dir_all(home.join("plain-dir")).unwrap();

    let (status, _) = request(
        &fixture.router,
        Method::POST,
        "/api/fs/browse",
        vec![("host", "127.0.0.1:4310".into())],
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = request(
        &fixture.router,
        Method::POST,
        "/api/fs/browse",
        vec![
            ("host", "127.0.0.1:4310".into()),
            ("authorization", format!("Bearer {TOKEN}")),
            ("origin", "https://evil.example".into()),
        ],
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, json!({"error":"forbidden_origin"}));

    let (status, browse) = request(
        &fixture.router,
        Method::POST,
        "/api/fs/browse",
        bearer(),
        Some(json!({"path":"~","show_hidden":false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{browse}");
    assert_eq!(browse["display_path"], "~");
    assert_eq!(browse["path"], canonical_text(&home));
    assert_eq!(browse["truncated"], false);
    assert!(browse.get("roots").unwrap().is_array());
    assert!(browse.get("host_label").unwrap().is_string());
    let names = browse["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, vec!["other-repo", "plain-dir", "repo-one"]);
    let repo_entry = browse["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "repo-one")
        .unwrap();
    assert_eq!(repo_entry["is_git_repo"], true);
    assert_eq!(repo_entry["git_branch"], "main");
    assert_eq!(repo_entry["is_symlink"], false);
    assert_eq!(repo_entry["hidden"], false);

    let (status, body) = request(
        &fixture.router,
        Method::POST,
        "/api/fs/browse",
        bearer(),
        Some(json!({"path":"relative/path"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"invalid_path","message":"Enter an absolute folder path on this computer."})
    );
    let (status, body) = request(
        &fixture.router,
        Method::POST,
        "/api/fs/browse",
        bearer(),
        Some(json!({"path":missing_absolute_path("definitely/missing/opensui")})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body,
        json!({"error":"folder_not_found","message":"That folder doesn't exist on this computer."})
    );

    let parent = home.to_string_lossy().to_string();
    let (status, body) = request(
        &fixture.router,
        Method::POST,
        "/api/fs/mkdir",
        bearer(),
        Some(json!({"parent":parent,"name":" new-folder "})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let expected_new = canonical_text(&home.join("new-folder"));
    assert_eq!(body, json!({"path":expected_new}));
    let (status, body) = request(
        &fixture.router,
        Method::POST,
        "/api/fs/mkdir",
        bearer(),
        Some(json!({"parent":parent,"name":"new-folder"})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        json!({"error":"already_exists","message":"A folder with that name already exists."})
    );
    let (status, body) = request(
        &fixture.router,
        Method::POST,
        "/api/fs/mkdir",
        bearer(),
        Some(json!({"parent":parent,"name":"bad/name"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"invalid_name","message":"Enter a folder name without path separators or special characters."})
    );

    let repo_path = canonical_text(&repo);
    let (status, created) = request(
        &fixture.router,
        Method::POST,
        "/api/projects",
        bearer(),
        Some(json!({"slug":"repo-one","name":"Repo One","repo_path":repo_path})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let first = project_json(&created);
    assert_eq!(first["repo_path"], repo_path);
    let first_id = first["id"].as_str().unwrap().to_string();

    let (status, discover) = request(
        &fixture.router,
        Method::POST,
        "/api/fs/discover-projects",
        bearer(),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{discover}");
    assert_eq!(discover["roots_scanned"], json!(["~"]));
    assert_eq!(discover["truncated"], false);
    let candidates = discover["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2, "{discover}");
    let candidate = candidates
        .iter()
        .find(|candidate| candidate["name"] == "repo-one")
        .unwrap();
    assert_eq!(candidate["path"], repo_path);
    assert_eq!(candidate["display_path"], "~/repo-one");
    assert_eq!(candidate["git_branch"], "main");
    assert!(candidate["last_activity_at"].is_string());
    assert_eq!(candidate["existing_project_id"], first_id);

    let (status, duplicate) = request(
        &fixture.router,
        Method::POST,
        "/api/projects",
        bearer(),
        Some(json!({"slug":"duplicate","name":"Duplicate","repo_path":repo_path})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        duplicate,
        json!({"error":"project_path_taken","message":"Project “Repo One” already uses this folder.","project_id":first_id})
    );

    let missing = json!({"slug":"missing","name":"Missing","repo_path":missing_absolute_path("definitely/missing/opensui-project")});
    let (status, body) = request(
        &fixture.router,
        Method::POST,
        "/api/projects",
        bearer(),
        Some(missing),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"folder_not_found","message":"That folder doesn't exist on this computer."})
    );
    let file_path = home.join("a-file");
    std::fs::write(&file_path, "x").unwrap();
    let file =
        json!({"slug":"file","name":"File","repo_path":file_path.to_string_lossy().to_string()});
    let (status, body) = request(
        &fixture.router,
        Method::POST,
        "/api/projects",
        bearer(),
        Some(file),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"not_a_directory","message":"That path is a file, not a folder."})
    );
    let fs_root = fixture
        ._data_tmp
        .path()
        .ancestors()
        .last()
        .expect("temp dir has filesystem root")
        .to_string_lossy()
        .to_string();
    for (path, message) in [
        (fs_root.as_str(), "A filesystem root can't be a project."),
        (
            fixture
                ._data_tmp
                .path()
                .to_string_lossy()
                .to_string()
                .as_str(),
            "OpenSUI's own data folder can't be a project.",
        ),
    ] {
        let (status, body) = request(
            &fixture.router,
            Method::POST,
            "/api/projects",
            bearer(),
            Some(json!({"slug":"protected","name":"Protected","repo_path":path})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body, json!({"error":"protected_path","message":message}));
    }

    let (status, second) = request(
        &fixture.router,
        Method::POST,
        "/api/projects",
        bearer(),
        Some(json!({"slug":"second","name":"Second"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let second_id = project_json(&second)["id"].as_str().unwrap().to_string();
    let (status, body) = request(
        &fixture.router,
        Method::PATCH,
        &format!("/api/projects/{second_id}"),
        bearer(),
        Some(json!({"repo_path":repo_path})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "project_path_taken");
    let (status, body) = request(
        &fixture.router,
        Method::PATCH,
        &format!("/api/projects/{first_id}"),
        bearer(),
        Some(json!({"repo_path":repo_path})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(project_json(&body)["repo_path"], repo_path);
    let (status, body) = request(
        &fixture.router,
        Method::PATCH,
        &format!("/api/projects/{first_id}"),
        bearer(),
        Some(json!({"repo_path":"   "})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"invalid_path","message":"Enter an absolute folder path on this computer."})
    );
}

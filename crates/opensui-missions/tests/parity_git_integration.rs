use std::fs;
use std::path::Path;
use std::process::Command;

use chrono::Utc;
use opensui_missions::{
    CrossPlatformParityDriver, GitWatcherCheck, Mission, MissionDriver, MissionItemStatus,
    MissionKind, MissionStatus, MissionWorldSnapshot, ParityLayer, ParityModuleSpec,
    ZeroLlmGitWatcher,
};
use serde_json::Value;

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn commit_file(repo: &Path, path: &str, contents: &str, message: &str) -> String {
    let file = repo.join(path);
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(file, contents).unwrap();
    git(repo, &["add", path]);
    git(repo, &["commit", "-m", message]);
    git(repo, &["rev-parse", "HEAD"])
}

fn module(
    key: &str,
    title: &str,
    layer: ParityLayer,
    source: &str,
    target: &str,
) -> ParityModuleSpec {
    ParityModuleSpec {
        key: key.to_string(),
        title: title.to_string(),
        layer,
        priority: 0,
        source_paths: vec![source.to_string()],
        target_paths: vec![target.to_string()],
        file_pairs: Vec::new(),
        acceptance_criteria: vec![format!("{title} behaves like the source platform")],
    }
}

fn modules() -> Vec<ParityModuleSpec> {
    vec![
        module(
            "scaffold",
            "Project scaffold",
            ParityLayer::Layer0Scaffold,
            "Sources/App/Scaffold.swift",
            "app/src/main/java/Scaffold.kt",
        ),
        module(
            "network",
            "API client",
            ParityLayer::Layer1CoreNetworkAuth,
            "Sources/Core/APIClient.swift",
            "app/src/main/java/core/ApiClient.kt",
        ),
        module(
            "models",
            "Domain models",
            ParityLayer::Layer2DomainModels,
            "Sources/Domain/Models.swift",
            "app/src/main/java/domain/Models.kt",
        ),
        module(
            "login",
            "Login screen",
            ParityLayer::Layer3ParallelFeatureScreens,
            "Sources/Features/Auth/LoginView.swift",
            "app/src/main/java/feature/auth/LoginScreen.kt",
        ),
        module(
            "home",
            "Home screen",
            ParityLayer::Layer3ParallelFeatureScreens,
            "Sources/Features/Home/HomeView.swift",
            "app/src/main/java/feature/home/HomeScreen.kt",
        ),
        module(
            "navigation",
            "Navigation and E2E",
            ParityLayer::Layer4NavigationAndE2E,
            "Sources/App/Navigation.swift",
            "app/src/androidTest/java/NavigationE2ETest.kt",
        ),
    ]
}

fn parity_mission(config: Value) -> Mission {
    let now = Utc::now();
    Mission {
        id: "msn_parity".to_string(),
        kind: MissionKind::CrossPlatformParitySync,
        name: "iOS to Android parity".to_string(),
        goal_prompt: "Port iOS feature parity to Android and then watch for source drift"
            .to_string(),
        owner_agent_id: "agt_owner".to_string(),
        orchestrator_thread_id: None,
        status: MissionStatus::Watching,
        config,
        policy: serde_json::json!({"budgets": {"max_parallel_children": 3}}),
        target_repos: vec!["source-ios".to_string(), "target-android".to_string()],
        confidence_score: None,
        confidence_level: None,
        current_plan_version: 0,
        last_progress_at: None,
        next_wake_at: None,
        completed_at: None,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn four_step_parity_sync_uses_zero_llm_git_watcher_and_targeted_delta_items() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    git(repo, &["init"]);
    git(repo, &["config", "user.name", "OpenSUI Test"]);
    git(repo, &["config", "user.email", "test@opensui.local"]);

    let modules = modules();
    for module in &modules {
        commit_file(
            repo,
            &module.source_paths[0],
            &format!("// initial {}\n", module.key),
            &format!("initial {}", module.key),
        );
    }
    let initial_head = git(repo, &["rev-parse", "HEAD"]);
    let watcher = ZeroLlmGitWatcher::new(repo);

    let unchanged = watcher.check(Some(&initial_head)).unwrap();
    assert!(matches!(unchanged, GitWatcherCheck::NoChange { .. }));
    assert!(unchanged.burns_zero_tokens());

    let new_head = commit_file(
        repo,
        "Sources/Features/Auth/LoginView.swift",
        "// initial login\n// add passkey button\n",
        "add passkey button to login",
    );
    let changed = watcher.check(Some(&initial_head)).unwrap();
    let GitWatcherCheck::Changed(delta) = changed else {
        panic!("expected watcher delta");
    };
    assert_eq!(delta.head_sha, new_head);
    assert_eq!(
        delta.changed_paths,
        vec!["Sources/Features/Auth/LoginView.swift"]
    );
    assert!(delta.unified_diff.contains("passkey button"));

    let config = serde_json::json!({
        "parity": {
            "modules": serde_json::to_value(&modules).unwrap(),
            "last_synced_sha": initial_head,
        }
    });
    let mission = parity_mission(config);
    let snapshot = MissionWorldSnapshot {
        source_delta: Some(delta.clone()),
        ..MissionWorldSnapshot::default()
    };
    let driver = CrossPlatformParityDriver::new();
    let discovery = driver.discover(&mission, &[], &snapshot).unwrap();

    let login = discovery
        .new_items
        .iter()
        .find(|item| item.item_key == "login")
        .unwrap();
    let home = discovery
        .new_items
        .iter()
        .find(|item| item.item_key == "home")
        .unwrap();
    assert_eq!(login.depends_on, vec!["models"]);
    assert_eq!(home.depends_on, vec!["models"]);
    assert_eq!(login.layer_rank, 3);
    assert!(login
        .input
        .get("file_pair_ledger")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .any(|pair| pair.get("source_path").and_then(Value::as_str)
            == Some("Sources/Features/Auth/LoginView.swift")
            && pair.get("target_path").and_then(Value::as_str)
                == Some("app/src/main/java/feature/auth/LoginScreen.kt")));

    assert!(discovery.item_updates.iter().any(|update| {
        update.item_key == "login" && update.status == Some(MissionItemStatus::OutOfSync)
    }));
    let delta_item = discovery
        .new_items
        .iter()
        .find(|item| item.item_key.starts_with("delta:login:"))
        .expect("targeted login delta item");
    assert_eq!(delta_item.status, MissionItemStatus::Ready);
    assert!(delta_item
        .input
        .get("unified_diff")
        .and_then(Value::as_str)
        .unwrap()
        .contains("passkey button"));
    assert_eq!(delta_item.target_paths, login.target_paths);
    assert_eq!(discovery.tickets.len(), 1);
    assert!(discovery.tickets[0]
        .unified_diff
        .as_deref()
        .unwrap()
        .contains("passkey button"));
}

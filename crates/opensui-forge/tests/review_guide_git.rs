use std::fs;
use std::path::Path;
use std::process::Command;

use opensui_forge::{GuideRisk, ReviewGuideEngine, ReviewGuideInput};
use opensui_vault::RedactionRegistry;

fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn write(repo: &Path, path: &str, contents: &str) {
    let full = repo.join(path);
    fs::create_dir_all(full.parent().unwrap()).unwrap();
    fs::write(full, contents).unwrap();
}

#[tokio::test]
async fn engine_generates_real_diff_backed_guide_and_invalidates_on_new_head() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path();
    git(repo, &["init"]);
    git(repo, &["config", "user.name", "Guide Test"]);
    git(repo, &["config", "user.email", "guide-test@example.com"]);

    write(
        repo,
        "crates/opensui-forge/src/auth.rs",
        "pub fn existing() {}\n",
    );
    write(
        repo,
        "crates/opensui-forge/src/logic.rs",
        "pub fn old_logic() {}\n",
    );
    write(
        repo,
        "crates/opensui-forge/tests/logic_test.rs",
        "#[test] fn old_test() {}\n",
    );
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "base"]);
    let base = git(repo, &["rev-parse", "HEAD"]);

    write(
        repo,
        "crates/opensui-forge/src/auth.rs",
        "pub fn existing() {}\n\npub fn validate_session(token: &str) -> bool {\n    let embedded = \"custom-secret-abc123456\";\n    token.len() > embedded.len()\n}\n",
    );
    write(
        repo,
        "crates/opensui-db/migrations/0009_auth.sql",
        "CREATE TABLE auth_sessions (\n  id TEXT PRIMARY KEY,\n  token_hash TEXT NOT NULL\n);\n",
    );
    write(
        repo,
        "crates/opensui-forge/src/logic.rs",
        "pub fn old_logic() {}\n\npub fn route_review_stop(index: usize) -> usize {\n    index + 1\n}\n",
    );
    write(
        repo,
        "crates/opensui-forge/tests/logic_test.rs",
        "#[test] fn old_test() {}\n\n#[test] fn routes_review_stop() {\n    assert_eq!(2, 1 + 1);\n}\n",
    );
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "auth migration and logic"]);
    let head = git(repo, &["rev-parse", "HEAD"]);

    let redaction = RedactionRegistry::new();
    redaction.register_secret("custom-secret-abc123456");
    let engine = ReviewGuideEngine::with_redaction(redaction);
    let generated = engine
        .generate_from_git(
            repo,
            &base,
            "HEAD",
            ReviewGuideInput {
                head_sha: String::new(),
                title: "Add authenticated session storage".into(),
                files: Vec::new(),
                unified_diff: None,
                checks: Vec::new(),
                verification_commands: Vec::new(),
                visual_evidence: Vec::new(),
                coverage_notes: None,
                guide_version: 1,
                generated_at: None,
            },
        )
        .await
        .unwrap();

    assert_eq!(generated.risk_level, GuideRisk::High);
    assert!(generated.coverage_complete);
    assert_eq!(generated.guide.coverage.changed_files, 4);
    assert_eq!(generated.guide.coverage.covered_files, 4);
    assert!(!generated.guide.risk_heatmap.is_empty());
    assert_eq!(generated.guide.risk_heatmap[0].risk, "high");

    let risk_for = |path: &str| {
        generated
            .file_classifications
            .iter()
            .find(|entry| entry.path == path)
            .unwrap()
            .risk
    };
    assert_eq!(
        risk_for("crates/opensui-forge/src/auth.rs"),
        GuideRisk::High
    );
    assert_eq!(
        risk_for("crates/opensui-db/migrations/0009_auth.sql"),
        GuideRisk::High
    );
    assert_eq!(
        risk_for("crates/opensui-forge/src/logic.rs"),
        GuideRisk::Medium
    );
    assert_eq!(
        risk_for("crates/opensui-forge/tests/logic_test.rs"),
        GuideRisk::Low
    );

    let stop_position = |path: &str| {
        generated
            .guide
            .stops
            .iter()
            .position(|stop| stop.files.iter().any(|file| file.path == path))
            .unwrap()
    };
    let auth_pos = stop_position("crates/opensui-forge/src/auth.rs");
    let migration_pos = stop_position("crates/opensui-db/migrations/0009_auth.sql");
    let logic_pos = stop_position("crates/opensui-forge/src/logic.rs");
    let test_pos = stop_position("crates/opensui-forge/tests/logic_test.rs");
    assert!(auth_pos < logic_pos || migration_pos < logic_pos);
    assert!(logic_pos < test_pos);
    assert!(generated
        .guide
        .stops
        .iter()
        .any(|stop| stop.summary.contains("validate_session")
            || stop.summary.contains("CREATE TABLE")));
    assert!(generated
        .guide
        .stops
        .iter()
        .all(|stop| !stop.summary.contains("No unified-diff hunk text") || stop.files.is_empty()));

    let serialized = serde_json::to_string(&generated.guide).unwrap();
    assert!(!serialized.contains("custom-secret-abc123456"));
    assert!(serialized.contains("[REDACTED_SECRET]"));
    assert_eq!(generated.guide.head_sha, head);

    let mut stale_check = generated.guide.clone();
    assert!(!stale_check.mark_stale_if_head_moved(&head));
    write(repo, "crates/opensui-forge/src/logic.rs", "pub fn old_logic() {}\n\npub fn route_review_stop(index: usize) -> usize {\n    index + 2\n}\n");
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "move head"]);
    let moved_head = git(repo, &["rev-parse", "HEAD"]);
    assert!(stale_check.mark_stale_if_head_moved(&moved_head));
    assert!(stale_check.stale);
}

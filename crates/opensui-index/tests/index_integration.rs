use opensui_db::Database;
use opensui_index::{
    ContextCitation, ContextPackBuilder, ContextPackInput, ContextRole, IndexRepository,
    RepoIndexer, VerifiedRecipe, WikiGenerator, WikiPageInput, WikiSourceInput,
};
use opensui_vault::RedactionRegistry;
use std::fs;

fn write_fixture_repo(root: &std::path::Path) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join(".opensui")).unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"fixture\"\n").unwrap();
    fs::write(
        root.join(".opensui/environment.yaml"),
        "initialize:\n  - command: cargo test\n",
    )
    .unwrap();
    fs::write(root.join("src/a.rs"), "pub fn alpha() -> u32 {\n    1\n}\n").unwrap();
    fs::write(
        root.join("src/b.rs"),
        "use crate::a;\n\npub fn beta() -> u32 {\n    a::alpha()\n}\n",
    )
    .unwrap();
}

#[tokio::test]
async fn persists_zero_llm_index_and_incrementally_stales_wiki_and_recipes() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    write_fixture_repo(root);

    let db = Database::connect_in_memory().await.expect("db");
    let repository = IndexRepository::new(db.clone());
    let indexer = RepoIndexer::new();

    let first = indexer
        .index_repository(&repository, root, Some("example/repo"))
        .await
        .expect("first index");
    assert!(first.file_count >= 4);
    assert!(first.symbol_count >= 2);
    assert!(first.edge_count >= 1);
    assert!(first.chunk_count >= 2);
    assert!(first.recipe_count >= 1);
    assert!(!first.invalidation.added_files.is_empty());

    let file_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM repo_files WHERE repo_index_id = ?")
            .bind(&first.repo_index_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(file_rows as usize, first.file_count);
    let chunk_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM repo_chunks WHERE repo_index_id = ?")
            .bind(&first.repo_index_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(chunk_rows as usize, first.chunk_count);

    // Mark the environment recipe verified once; unchanged reindexes must preserve this state.
    sqlx::query("UPDATE repo_recipes SET last_verified_at = '2026-11-28T00:00:00Z', last_exit_code = 0 WHERE repo_index_id = ? AND command = 'cargo test'")
        .bind(&first.repo_index_id)
        .execute(db.pool())
        .await
        .unwrap();

    let page_id = repository
        .upsert_wiki_page(
            &first.repo_index_id,
            &WikiPageInput {
                page_key: "architecture-overview".into(),
                title: "Architecture Overview".into(),
                purpose: "Explain fixture architecture".into(),
                parent_page_key: None,
                body_md: "`beta` depends on `alpha`.".into(),
                diagram_mermaid: None,
                generated_by: "heuristic".into(),
                source_head_sha: first.head_sha.clone(),
                sources: vec![WikiSourceInput {
                    file_path: "src/a.rs".into(),
                    symbol_id: None,
                    start_line: 1,
                    end_line: Some(3),
                    citation_note: Some("alpha definition".into()),
                }],
            },
        )
        .await
        .expect("wiki page");

    fs::write(root.join("src/a.rs"), "pub fn alpha() -> u32 {\n    2\n}\n").unwrap();
    let second = indexer
        .index_repository(&repository, root, Some("example/repo"))
        .await
        .expect("second index");
    assert_eq!(second.indexing_version, 2);
    assert_eq!(second.invalidation.changed_files, vec!["src/a.rs"]);
    assert!(second
        .invalidation
        .affected_files
        .contains(&"src/b.rs".to_string()));

    let stale: i64 = sqlx::query_scalar("SELECT stale FROM wiki_pages WHERE id = ?")
        .bind(&page_id)
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(stale, 1);
    let affected_b: i64 = sqlx::query_scalar(
        "SELECT affected FROM repo_files WHERE repo_index_id = ? AND path = 'src/b.rs'",
    )
    .bind(&second.repo_index_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(affected_b, 1);

    let verified_at: Option<String> = sqlx::query_scalar(
        "SELECT last_verified_at FROM repo_recipes WHERE repo_index_id = ? AND command = 'cargo test'",
    )
    .bind(&second.repo_index_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(verified_at.as_deref(), Some("2026-11-28T00:00:00Z"));

    // Changing a recipe source invalidates its verification bit without deleting the recipe.
    fs::write(
        root.join(".opensui/environment.yaml"),
        "initialize:\n  - command: cargo test\n  - command: cargo clippy --all-targets\n",
    )
    .unwrap();
    let third = indexer
        .index_repository(&repository, root, Some("example/repo"))
        .await
        .expect("third index");
    assert!(third
        .invalidation
        .changed_files
        .contains(&".opensui/environment.yaml".to_string()));
    let verified_at: Option<String> = sqlx::query_scalar(
        "SELECT last_verified_at FROM repo_recipes WHERE repo_index_id = ? AND command = 'cargo test'",
    )
    .bind(&third.repo_index_id)
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert!(verified_at.is_none());

    // Removing a dependency must still invalidate transitive reverse dependents. The current
    // graph alone cannot represent that edge because its destination file no longer exists.
    fs::remove_file(root.join("src/a.rs")).unwrap();
    let fourth = indexer
        .index_repository(&repository, root, Some("example/repo"))
        .await
        .expect("fourth index");
    assert_eq!(fourth.invalidation.removed_files, vec!["src/a.rs"]);
    assert!(fourth
        .invalidation
        .affected_files
        .contains(&"src/b.rs".to_string()));
}

#[tokio::test]
async fn context_packs_persist_immutably_with_hash_and_sources() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    write_fixture_repo(root);
    let snapshot = RepoIndexer::new().scan_snapshot(root).expect("snapshot");
    let symbol = snapshot
        .symbols
        .iter()
        .find(|s| s.name == "alpha")
        .expect("alpha")
        .clone();
    let recipe = snapshot
        .recipes
        .iter()
        .find(|r| r.command == "cargo test")
        .expect("recipe")
        .clone();

    let db = Database::connect_in_memory().await.expect("db");
    let repository = IndexRepository::new(db);
    let run = RepoIndexer::new()
        .index_repository(&repository, root, Some("example/repo"))
        .await
        .expect("index fixture");

    let pack = ContextPackBuilder::new().build(ContextPackInput {
        mission_title: "Change alpha return value".into(),
        mission_id: Some("mission1".into()),
        mission_item_id: Some("item1".into()),
        repo_name: "example/repo".into(),
        repo_index_id: Some(run.repo_index_id.clone()),
        head_sha: snapshot.scan.head_sha.clone(),
        index_version: 1,
        role: ContextRole::Implementation,
        token_budget: 1000,
        constraints: vec!["Do not edit generated files.".into()],
        acceptance_criteria: vec!["cargo test passes.".into()],
        forbidden_actions: vec!["Do not force push.".into()],
        architecture_notes: vec![ContextCitation::with_path(
            "alpha is the shared calculation primitive",
            "src/a.rs",
            1,
            3,
            "wiki",
        )],
        target_symbols: vec![symbol],
        dependency_edges: snapshot.edges.clone(),
        recipes: vec![VerifiedRecipe {
            recipe,
            last_verified_at: None,
            last_exit_code: None,
        }],
        directives_and_memory: vec![ContextCitation::new(
            "Always add regression coverage",
            "memory",
        )],
        prior_failures: vec![],
    });

    repository
        .insert_context_pack(&pack)
        .await
        .expect("insert pack");
    let stored = repository
        .get_context_pack(&pack.id)
        .await
        .expect("get pack");
    assert_eq!(stored.content_hash, pack.content_hash);
    assert_eq!(stored.rendered_md, pack.rendered_md);
    assert!(stored.included_sources_json.contains("src/a.rs"));
    assert!(stored
        .rendered_md
        .contains("CONSTRAINT: Do not edit generated files."));
}

#[tokio::test]
async fn nested_gitignore_is_respected_and_chunks_are_redacted_before_sqlite() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    fs::create_dir_all(root.join("src/ignored/nested")).unwrap();
    fs::write(root.join(".gitignore"), "root-ignored.rs\n").unwrap();
    fs::write(root.join("src/.gitignore"), "ignored/\n").unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"fixture\"\n").unwrap();
    fs::write(root.join("root-ignored.rs"), "pub fn ignored_root() {}\n").unwrap();
    fs::write(
        root.join("src/ignored/nested/ignored.rs"),
        "pub fn ignored() {}\n",
    )
    .unwrap();
    fs::write(
        root.join("src/kept.rs"),
        "pub fn kept() -> u32 {\n    let _token = \"canary-secret-value\";\n    1\n}\n",
    )
    .unwrap();

    let redaction = RedactionRegistry::new();
    redaction.register_secret("canary-secret-value");
    let db = Database::connect_in_memory().await.expect("db");
    let repository = IndexRepository::new(db.clone());
    let report = RepoIndexer::new()
        .index_repo_redacted(&repository, root, Some("example/repo"), &redaction)
        .await
        .expect("redacted index");

    let paths: Vec<String> =
        sqlx::query_scalar("SELECT path FROM repo_files WHERE repo_index_id = ? ORDER BY path")
            .bind(&report.repo_index_id)
            .fetch_all(db.pool())
            .await
            .unwrap();
    assert!(paths.contains(&"src/kept.rs".to_string()));
    assert!(!paths.iter().any(|path| path == "root-ignored.rs"));
    assert!(!paths.iter().any(|path| path.starts_with("src/ignored/")));

    let chunk_text =
        sqlx::query_scalar::<_, String>("SELECT text FROM repo_chunks WHERE repo_index_id = ?")
            .bind(&report.repo_index_id)
            .fetch_all(db.pool())
            .await
            .unwrap()
            .join("\n");
    assert!(!chunk_text.contains("canary-secret-value"));
    assert!(chunk_text.contains("[REDACTED_SECRET]"));
    let fts_text = sqlx::query_scalar::<_, String>("SELECT text FROM repo_chunks_fts")
        .fetch_all(db.pool())
        .await
        .unwrap()
        .join("\n");
    assert!(!fts_text.contains("canary-secret-value"));
    assert!(fts_text.contains("[REDACTED_SECRET]"));
}

#[tokio::test]
async fn fresh_index_is_reused_from_sqlite_without_redundant_rescan() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    write_fixture_repo(root);
    for args in [
        vec!["init", "--quiet"],
        vec!["config", "user.name", "OpenSUI Test"],
        vec!["config", "user.email", "opensui-test@localhost"],
        vec!["add", "-A"],
        vec!["commit", "--quiet", "-m", "fixture"],
    ] {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .expect("git fixture command");
        assert!(output.status.success(), "git fixture failed: {:?}", output);
    }
    let redaction = RedactionRegistry::new();
    let db = Database::connect_in_memory().await.expect("db");
    let repository = IndexRepository::new(db.clone());
    let indexer = RepoIndexer::new();

    let first = indexer
        .ensure_repository_index_redacted(&repository, root, Some("example/repo"), &redaction)
        .await
        .expect("first index");
    assert!(!first.report.cache_hit);
    assert_eq!(first.report.indexing_version, 1);

    let second = indexer
        .ensure_repository_index_redacted(&repository, root, Some("example/repo"), &redaction)
        .await
        .expect("second index");
    assert!(second.report.cache_hit);
    assert_eq!(second.report.head_sha, first.report.head_sha);
    assert!(
        !second.report.head_sha.is_empty(),
        "real git HEAD must participate in freshness"
    );
    assert_eq!(second.report.repo_index_id, first.report.repo_index_id);
    assert_eq!(
        second.report.indexing_version,
        first.report.indexing_version
    );
    assert_eq!(second.snapshot.symbols.len(), first.snapshot.symbols.len());
    assert!(second
        .snapshot
        .chunks
        .iter()
        .any(|chunk| chunk.text.contains("alpha")));

    let stored_version: i64 =
        sqlx::query_scalar("SELECT indexing_version FROM repo_indexes WHERE id = ?")
            .bind(&first.report.repo_index_id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(stored_version, first.report.indexing_version);

    std::thread::sleep(std::time::Duration::from_millis(2));
    fs::write(
        root.join("src/a.rs"),
        "pub fn alpha() -> u32 {\n    12345\n}\n",
    )
    .unwrap();
    let third = indexer
        .ensure_repository_index_redacted(&repository, root, Some("example/repo"), &redaction)
        .await
        .expect("changed index");
    assert!(!third.report.cache_hit);
    assert!(third.report.indexing_version > first.report.indexing_version);
}

#[tokio::test]
async fn wiki_generator_persists_cited_mermaid_pages_and_reloads_them() {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path();
    write_fixture_repo(root);
    let redaction = RedactionRegistry::new();
    let db = Database::connect_in_memory().await.expect("db");
    let repository = IndexRepository::new(db.clone());
    let indexed = RepoIndexer::new()
        .ensure_repository_index_redacted(&repository, root, Some("example/repo"), &redaction)
        .await
        .expect("index");

    let generated = WikiGenerator::new()
        .generate_and_persist(
            &repository,
            &indexed.report.repo_index_id,
            root,
            &indexed.snapshot,
            &redaction,
        )
        .await
        .expect("generate wiki");
    assert!(generated.page_count >= 2);

    let listed = repository
        .list_wiki_pages(&indexed.report.repo_index_id)
        .await
        .expect("list wiki");
    assert!(listed
        .iter()
        .any(|page| page.page_key == "architecture-overview"));
    assert!(listed.iter().any(|page| page.page_key == "module-src"));
    assert!(listed.iter().all(|page| !page.stale));

    let overview = repository
        .get_wiki_page(&indexed.report.repo_index_id, "architecture-overview")
        .await
        .expect("overview page");
    assert!(overview.body_md.contains("# Architecture Overview"));
    assert!(overview.body_md.contains("```mermaid"));
    assert!(overview.body_md.contains("src/a.rs:1"));
    assert!(overview.body_md.contains("`alpha`"));
    assert!(overview.body_md.contains("cargo test"));
    assert!(overview
        .diagram_mermaid
        .as_deref()
        .unwrap_or_default()
        .starts_with("flowchart TD"));
    assert!(overview.sources.iter().any(|source| {
        source.file_path == "src/a.rs" && source.start_line == 1 && source.symbol_id.is_some()
    }));

    let module = repository
        .get_wiki_page(&indexed.report.repo_index_id, "module-src")
        .await
        .expect("module page");
    assert!(module.body_md.contains("src/b.rs"));
    assert!(module
        .diagram_mermaid
        .as_deref()
        .unwrap_or_default()
        .contains("-->"));
}

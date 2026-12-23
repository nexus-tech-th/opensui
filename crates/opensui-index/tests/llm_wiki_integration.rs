use std::fs;
use std::path::Path;
use std::process::Command;

use opensui_db::Database;
use opensui_index::{
    wiki_index_citations, ContextPackBuilder, ContextPackInput, ContextRole, IndexRepository,
    LlmWikiManager, LlmWikiUpsertInput, RepoIndexer, WikiCategory, WikiGenerator, WikiLayer,
    WikiLintIssueKind, WikiPageInput, WikiSourceInput,
};
use opensui_vault::RedactionRegistry;
use sqlx::Row;

fn git(root: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn init_git_fixture(root: &Path) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"wiki-fixture\"\n",
    )
    .unwrap();
    fs::write(root.join("src/a.rs"), "pub fn alpha() -> u32 { 1 }\n").unwrap();
    fs::write(root.join("src/b.rs"), "pub fn beta() -> u32 { 2 }\n").unwrap();
    fs::write(root.join("src/c.rs"), "pub fn gamma() -> u32 { 3 }\n").unwrap();
    git(root, &["init", "-b", "main"]);
    git(root, &["config", "user.name", "OpenSUI Test"]);
    git(root, &["config", "user.email", "test@opensui.local"]);
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "initial"]);
}

#[tokio::test]
async fn migration_0032_is_backward_compatible_with_bare_wiki_pages_rows() {
    let db = Database::connect_in_memory().await.unwrap();
    let repo = IndexRepository::new(db.clone());
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT INTO repo_indexes (id, local_path, default_branch, indexed_branch, head_sha, status, created_at, updated_at) VALUES ('ri_legacy', '/tmp/legacy', 'main', 'main', 'abc1234', 'READY', ?, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO wiki_pages (id, repo_index_id, page_key, title, purpose, body_md, generated_by, source_head_sha, stale, generated_at) VALUES ('wp_legacy', 'ri_legacy', 'legacy-page', 'Legacy', 'Old row without meta', 'Legacy body', 'heuristic-zero-llm', 'abc1234', 0, ?)",
    )
    .bind(&now)
    .execute(db.pool())
    .await
    .unwrap();

    let pages = repo.list_wiki_pages("ri_legacy").await.unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].wiki_layer, WikiLayer::CodeMap);
    assert_eq!(pages[0].category, WikiCategory::Architecture);
    assert!(pages[0].tags.is_empty());
    assert!(pages[0].markdown_path.is_none());

    // Confirm additive tables exist.
    for table in ["wiki_page_meta", "wiki_pages_fts", "wiki_change_log"] {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE name = ?")
            .bind(table)
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(count, 1, "missing table {table}");
    }
}

#[tokio::test]
async fn upsert_redacts_secrets_across_disk_sqlite_fts_and_logs() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    init_git_fixture(root);

    let secret_literal = "vault_super_secret_token_987654";
    let api_key_shape = "sk-proj-abcdefghijklmnopqrstuvwxyz123456";
    let redaction = RedactionRegistry::new();
    redaction.register_secret(secret_literal);

    let db = Database::connect_in_memory().await.unwrap();
    let repo = IndexRepository::new(db.clone());
    let indexed = RepoIndexer::new()
        .ensure_repository_index_redacted(&repo, root, None, &redaction)
        .await
        .unwrap();

    let page = LlmWikiManager::new()
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "auth-flow".into(),
                title: format!("Auth flow {secret_literal}"),
                category: WikiCategory::Concepts,
                purpose: format!("Explains tokens like {api_key_shape}"),
                body_md: format!(
                    "Never log {secret_literal} or {api_key_shape}. See [[architecture-overview]]."
                ),
                tags: vec!["security".into(), secret_literal.into()],
                sources: vec![WikiSourceInput {
                    file_path: "src/a.rs".into(),
                    symbol_id: None,
                    start_line: 1,
                    end_line: Some(1),
                    citation_note: Some(format!("note with {secret_literal}")),
                }],
                diagram_mermaid: Some(format!(
                    "flowchart LR\n  A[\"tok {secret_literal}\"] --> B[\"ok\"]"
                )),
                updated_by_thread_id: Some("thr_author".into()),
            },
            &redaction,
        )
        .await
        .unwrap();

    assert_eq!(page.summary.wiki_layer, WikiLayer::LlmCompiled);
    assert_eq!(page.summary.category, WikiCategory::Concepts);
    assert_eq!(page.summary.wikilinks, vec!["architecture-overview"]);
    assert_eq!(
        page.summary.markdown_path.as_deref(),
        Some(".opensui/wiki/concepts/auth-flow.md")
    );

    // Check every on-disk artifact.
    for rel in [
        ".opensui/wiki/concepts/auth-flow.md",
        ".opensui/wiki/index.md",
        ".opensui/wiki/log.md",
    ] {
        let content = fs::read_to_string(root.join(rel)).unwrap();
        assert!(
            !content.contains(secret_literal),
            "secret leaked into {rel}"
        );
        assert!(
            !content.contains(api_key_shape),
            "API key leaked into {rel}"
        );
    }

    // Check SQLite tables & FTS5.
    let raw_page_row =
        sqlx::query("SELECT title, purpose, body_md, diagram_mermaid FROM wiki_pages WHERE id = ?")
            .bind(&page.summary.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    for col in ["title", "purpose", "body_md", "diagram_mermaid"] {
        let val: Option<String> = raw_page_row.try_get(col).unwrap();
        let text = val.unwrap_or_default();
        assert!(
            !text.contains(secret_literal),
            "secret leaked in wiki_pages.{col}"
        );
        assert!(
            !text.contains(api_key_shape),
            "key leaked in wiki_pages.{col}"
        );
    }
    let fts_hits = repo
        .search_wiki_pages(
            &indexed.report.repo_index_id,
            secret_literal,
            None,
            None,
            10,
        )
        .await
        .unwrap();
    assert!(fts_hits.is_empty(), "redacted secret must never match FTS5");

    let log_entries = repo
        .list_wiki_change_log(&indexed.report.repo_index_id, 10)
        .await
        .unwrap();
    assert_eq!(log_entries.len(), 1);
    assert_eq!(log_entries[0].action, "UPSERT");
    assert!(!log_entries[0].summary.contains(secret_literal));
}

#[cfg(unix)]
#[tokio::test]
async fn rejects_path_traversal_and_symlink_escapes() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    let outside = temp.path().join("outside");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.md"), "# Outside\nsecret data").unwrap();
    init_git_fixture(&root);

    let redaction = RedactionRegistry::new();
    let db = Database::connect_in_memory().await.unwrap();
    let repo = IndexRepository::new(db);
    let indexed = RepoIndexer::new()
        .ensure_repository_index_redacted(&repo, &root, None, &redaction)
        .await
        .unwrap();
    let manager = LlmWikiManager::new();

    // Bad page keys and source paths.
    for bad_key in ["../evil", "a/b", "a\\b", "a\0b", "Upper"] {
        let err = manager
            .upsert_llm_page(
                &repo,
                &indexed.report.repo_index_id,
                &root,
                &indexed.report.head_sha,
                LlmWikiUpsertInput {
                    page_key: bad_key.into(),
                    title: "Bad".into(),
                    category: WikiCategory::Concepts,
                    purpose: "Bad".into(),
                    body_md: "body".into(),
                    tags: vec![],
                    sources: vec![],
                    diagram_mermaid: None,
                    updated_by_thread_id: None,
                },
                &redaction,
            )
            .await;
        assert!(err.is_err(), "expected page_key '{bad_key}' rejection");
    }

    let bad_src = manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            &root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "bad-src".into(),
                title: "Bad src".into(),
                category: WikiCategory::Concepts,
                purpose: "Bad".into(),
                body_md: "body".into(),
                tags: vec![],
                sources: vec![WikiSourceInput {
                    file_path: "../outside/secret.md".into(),
                    symbol_id: None,
                    start_line: 1,
                    end_line: None,
                    citation_note: None,
                }],
                diagram_mermaid: None,
                updated_by_thread_id: None,
            },
            &redaction,
        )
        .await;
    assert!(bad_src.is_err(), "expected source path traversal rejection");

    // Symlinked file inside .opensui/wiki/concepts/.
    fs::create_dir_all(root.join(".opensui/wiki/concepts")).unwrap();
    symlink(
        outside.join("secret.md"),
        root.join(".opensui/wiki/concepts/evil.md"),
    )
    .unwrap();
    let sync_err = manager
        .sync_from_disk(
            &repo,
            &indexed.report.repo_index_id,
            &root,
            &indexed.report.head_sha,
            &redaction,
        )
        .await;
    assert!(
        sync_err.is_err(),
        "expected symlink escape rejection in sync_from_disk"
    );

    // Symlinked .opensui/wiki directory.
    fs::remove_dir_all(root.join(".opensui/wiki")).unwrap();
    symlink(&outside, root.join(".opensui/wiki")).unwrap();
    let write_err = manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            &root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "valid-key".into(),
                title: "Escape".into(),
                category: WikiCategory::Concepts,
                purpose: "Escape".into(),
                body_md: "Escape".into(),
                tags: vec![],
                sources: vec![],
                diagram_mermaid: None,
                updated_by_thread_id: None,
            },
            &redaction,
        )
        .await;
    assert!(write_err.is_err(), "expected symlinked wiki root rejection");
}

#[tokio::test]
async fn layer1_refresh_preserves_layer2_and_marks_affected_pages_stale_zero_llm() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    init_git_fixture(root);

    let redaction = RedactionRegistry::new();
    let db = Database::connect_in_memory().await.unwrap();
    let repo = IndexRepository::new(db);
    let indexer = RepoIndexer::new();
    let manager = LlmWikiManager::new();

    let indexed = indexer
        .ensure_repository_index_redacted(&repo, root, None, &redaction)
        .await
        .unwrap();

    // Create an LLM-compiled page overriding architecture-overview, plus one citing src/a.rs
    // and one citing src/b.rs.
    manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "architecture-overview".into(),
                title: "Curated Architecture Overview".into(),
                category: WikiCategory::Architecture,
                purpose: "Human/LLM curated overview that must survive refresh".into(),
                body_md: "Curated body linking [[note-a]] and [[note-b]].".into(),
                tags: vec!["curated".into()],
                sources: vec![WikiSourceInput {
                    file_path: "src/c.rs".into(),
                    symbol_id: None,
                    start_line: 1,
                    end_line: None,
                    citation_note: None,
                }],
                diagram_mermaid: None,
                updated_by_thread_id: Some("thr_1".into()),
            },
            &redaction,
        )
        .await
        .unwrap();

    manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "note-a".into(),
                title: "Alpha Module Note".into(),
                category: WikiCategory::Concepts,
                purpose: "Tracks src/a.rs".into(),
                body_md: "Alpha behavior documented here.".into(),
                tags: vec!["alpha".into()],
                sources: vec![WikiSourceInput {
                    file_path: "src/a.rs".into(),
                    symbol_id: None,
                    start_line: 1,
                    end_line: None,
                    citation_note: None,
                }],
                diagram_mermaid: None,
                updated_by_thread_id: None,
            },
            &redaction,
        )
        .await
        .unwrap();

    manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "note-b".into(),
                title: "Beta Module Note".into(),
                category: WikiCategory::Entities,
                purpose: "Tracks src/b.rs".into(),
                body_md: "Beta stays untouched.".into(),
                tags: vec!["beta".into()],
                sources: vec![WikiSourceInput {
                    file_path: "src/b.rs".into(),
                    symbol_id: None,
                    start_line: 1,
                    end_line: None,
                    citation_note: None,
                }],
                diagram_mermaid: None,
                updated_by_thread_id: None,
            },
            &redaction,
        )
        .await
        .unwrap();

    // Commit a change ONLY to src/a.rs.
    fs::write(root.join("src/a.rs"), "pub fn alpha() -> u32 { 999 }\n").unwrap();
    git(root, &["add", "src/a.rs"]);
    git(root, &["commit", "-m", "update alpha"]);

    // Re-index and regenerate Layer 1 code maps.
    let refreshed = indexer
        .ensure_repository_index_redacted(&repo, root, None, &redaction)
        .await
        .unwrap();
    let gen_report = WikiGenerator::new()
        .generate_and_persist(
            &repo,
            &refreshed.report.repo_index_id,
            root,
            &refreshed.snapshot,
            &redaction,
        )
        .await
        .unwrap();
    assert_eq!(gen_report.preserved_llm_page_count, 1);
    assert_eq!(gen_report.stale_llm_page_count, 1);

    let overview = repo
        .get_wiki_page(&refreshed.report.repo_index_id, "architecture-overview")
        .await
        .unwrap();
    assert_eq!(overview.summary.wiki_layer, WikiLayer::LlmCompiled);
    assert_eq!(overview.summary.title, "Curated Architecture Overview");
    assert!(!overview.summary.stale);

    let note_a = repo
        .get_wiki_page(&refreshed.report.repo_index_id, "note-a")
        .await
        .unwrap();
    assert!(
        note_a.summary.stale,
        "note-a must be marked stale after src/a.rs changed"
    );
    let note_a_disk = fs::read_to_string(root.join(".opensui/wiki/concepts/note-a.md")).unwrap();
    assert!(
        note_a_disk.contains("stale: true"),
        "frontmatter stale bit must update: {note_a_disk}"
    );
    let index_disk = fs::read_to_string(root.join(".opensui/wiki/index.md")).unwrap();
    assert!(index_disk.contains("[[note-a]]") && index_disk.contains("[stale]"));

    let note_b = repo
        .get_wiki_page(&refreshed.report.repo_index_id, "note-b")
        .await
        .unwrap();
    assert!(
        !note_b.summary.stale,
        "note-b cites untouched src/b.rs and must remain fresh"
    );
}

#[tokio::test]
async fn fts5_search_handles_thai_punctuation_and_filters() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    init_git_fixture(root);

    let redaction = RedactionRegistry::new();
    let db = Database::connect_in_memory().await.unwrap();
    let repo = IndexRepository::new(db);
    let indexed = RepoIndexer::new()
        .ensure_repository_index_redacted(&repo, root, None, &redaction)
        .await
        .unwrap();
    let manager = LlmWikiManager::new();

    manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "thai-storage".into(),
                title: "ระบบจัดเก็บข้อมูล".into(),
                category: WikiCategory::Concepts,
                purpose: "ออกแบบ SQLite WAL".into(),
                body_md: "ใช้ SQLite WAL และ FTS5 สำหรับค้นหาเอกสาร".into(),
                tags: vec!["thai".into(), "sqlite".into()],
                sources: vec![],
                diagram_mermaid: None,
                updated_by_thread_id: None,
            },
            &redaction,
        )
        .await
        .unwrap();

    // Code-map page for layer filter test.
    repo.upsert_wiki_page(
        &indexed.report.repo_index_id,
        &WikiPageInput {
            page_key: "code-storage".into(),
            title: "Code Map Storage".into(),
            purpose: "Auto generated map".into(),
            parent_page_key: None,
            body_md: "SQLite storage helper module.".into(),
            diagram_mermaid: None,
            generated_by: "heuristic-zero-llm".into(),
            source_head_sha: indexed.report.head_sha.clone(),
            sources: vec![],
        },
    )
    .await
    .unwrap();

    // Thai substring without spaces.
    let thai_hits = repo
        .search_wiki_pages(&indexed.report.repo_index_id, "จัดเก็บ", None, None, 10)
        .await
        .unwrap();
    assert_eq!(thai_hits.len(), 1);
    assert_eq!(thai_hits[0].page_key, "thai-storage");

    // Category + layer filters.
    let filtered = repo
        .search_wiki_pages(
            &indexed.report.repo_index_id,
            "SQLite",
            Some(WikiCategory::Concepts),
            Some(WikiLayer::LlmCompiled),
            10,
        )
        .await
        .unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].page_key, "thai-storage");

    // Punctuation / quote injection must not error; quoted literals still match safely while
    // FTS operator keywords are treated as literal tokens (no syntax error or widening).
    let quoted_literal = repo
        .search_wiki_pages(
            &indexed.report.repo_index_id,
            "\"SQLite\" (WAL*)",
            None,
            None,
            10,
        )
        .await
        .unwrap();
    assert!(!quoted_literal.is_empty());

    let operator_injection = repo
        .search_wiki_pages(
            &indexed.report.repo_index_id,
            "\"SQLite\" OR (WAL* AND NEAR/5",
            None,
            None,
            10,
        )
        .await
        .unwrap();
    assert!(operator_injection.is_empty());

    let punct_only = repo
        .search_wiki_pages(&indexed.report.repo_index_id, "!!!\"()*^", None, None, 10)
        .await
        .unwrap();
    assert!(punct_only.is_empty());

    let empty = repo
        .search_wiki_pages(&indexed.report.repo_index_id, "   ", None, None, 10)
        .await
        .unwrap();
    assert_eq!(empty.len(), 2);
}

#[tokio::test]
async fn lint_detects_all_five_issue_kinds_and_feeds_context_pack() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    init_git_fixture(root);

    let redaction = RedactionRegistry::new();
    let db = Database::connect_in_memory().await.unwrap();
    let repo = IndexRepository::new(db);
    let indexed = RepoIndexer::new()
        .ensure_repository_index_redacted(&repo, root, None, &redaction)
        .await
        .unwrap();
    let manager = LlmWikiManager::new();

    // 1. Orphan + broken wikilink (while ignoring inline/fenced code wikilinks) + missing source.
    manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "orphan-broken".into(),
                title: "Retry Lessons".into(),
                category: WikiCategory::Experiments,
                purpose: "Backoff experiment lesson".into(),
                body_md: "Links to [[does-not-exist]] and [[linked-target]]. Ignore `[[not-a-link]]`.\n```\n[[also-ignored]]\n```".into(),
                tags: vec!["backoff".into(), "rsi".into()],
                sources: vec![WikiSourceInput {
                    file_path: "src/deleted.rs".into(),
                    symbol_id: None,
                    start_line: 1,
                    end_line: None,
                    citation_note: None,
                }],
                diagram_mermaid: None,
                updated_by_thread_id: Some("thr_lint".into()),
            },
            &redaction,
        )
        .await
        .unwrap();

    // 2. Linked target (not orphan) + duplicate title of orphan-broken.
    manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "linked-target".into(),
                title: "retry lessons".into(),
                category: WikiCategory::Concepts,
                purpose: "Target page".into(),
                body_md: "Linked from orphan-broken.".into(),
                tags: vec!["backoff".into()],
                sources: vec![WikiSourceInput {
                    file_path: "src/a.rs".into(),
                    symbol_id: None,
                    start_line: 1,
                    end_line: None,
                    citation_note: None,
                }],
                diagram_mermaid: None,
                updated_by_thread_id: None,
            },
            &redaction,
        )
        .await
        .unwrap();

    let report = manager
        .lint_wiki(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            Some("thr_lint"),
            &redaction,
        )
        .await
        .unwrap();

    let has = |kind: WikiLintIssueKind, key: &str| {
        report
            .issues
            .iter()
            .any(|issue| issue.kind == kind && issue.page_key == key)
    };
    assert!(has(WikiLintIssueKind::BrokenWikilink, "orphan-broken"));
    assert!(
        !report
            .issues
            .iter()
            .any(|i| i.target.as_deref() == Some("not-a-link")
                || i.target.as_deref() == Some("also-ignored")),
        "code block wikilinks must be ignored"
    );
    assert!(has(WikiLintIssueKind::OrphanPage, "orphan-broken"));
    assert!(!has(WikiLintIssueKind::OrphanPage, "linked-target"));
    assert!(has(WikiLintIssueKind::MissingSourceFile, "orphan-broken"));
    assert!(has(WikiLintIssueKind::StalePage, "orphan-broken"));
    assert!(
        report.issues.iter().any(|issue| {
            issue.kind == WikiLintIssueKind::DuplicatePageCandidate
                && ((issue.page_key == "linked-target"
                    && issue.target.as_deref() == Some("orphan-broken"))
                    || (issue.page_key == "orphan-broken"
                        && issue.target.as_deref() == Some("linked-target")))
        }),
        "expected duplicate candidate pair between linked-target and orphan-broken: {:?}",
        report.issues
    );

    // Verify ContextPack integration ranks experiments/query matches first.
    let pages = repo
        .list_wiki_pages(&indexed.report.repo_index_id)
        .await
        .unwrap();
    let citations = wiki_index_citations(&pages, &["backoff", "rsi"], 5);
    assert_eq!(citations[0].source_kind, "llm_wiki:experiments");
    let pack = ContextPackBuilder::new().build(ContextPackInput {
        mission_title: "Tune backoff".into(),
        mission_id: None,
        mission_item_id: None,
        repo_name: "fixture".into(),
        repo_index_id: Some(indexed.report.repo_index_id.clone()),
        head_sha: indexed.report.head_sha.clone(),
        index_version: 1,
        role: ContextRole::Implementation,
        token_budget: 1000,
        constraints: vec![],
        acceptance_criteria: vec![],
        forbidden_actions: vec![],
        architecture_notes: citations,
        target_symbols: vec![],
        dependency_edges: vec![],
        recipes: vec![],
        directives_and_memory: vec![],
        prior_failures: vec![],
    });
    assert!(pack.rendered_md.contains("[[orphan-broken]]"));
    assert!(pack.rendered_md.contains("(stale)"));

    let logs = repo
        .list_wiki_change_log(&indexed.report.repo_index_id, 10)
        .await
        .unwrap();
    assert!(logs.iter().any(|entry| entry.action == "LINT"));
    let log_md = fs::read_to_string(root.join(".opensui/wiki/log.md")).unwrap();
    assert!(log_md.contains("| LINT |"));
}

#[tokio::test]
async fn sync_from_disk_preserves_code_map_pages_and_imports_manual_notes() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    init_git_fixture(root);

    let redaction = RedactionRegistry::new();
    let db = Database::connect_in_memory().await.unwrap();
    let repo = IndexRepository::new(db);
    let indexed = RepoIndexer::new()
        .ensure_repository_index_redacted(&repo, root, None, &redaction)
        .await
        .unwrap();

    // Seed a Layer 1 CODE_MAP page.
    repo.upsert_wiki_page(
        &indexed.report.repo_index_id,
        &WikiPageInput {
            page_key: "architecture-overview".into(),
            title: "Generated Code Map".into(),
            purpose: "Auto generated".into(),
            parent_page_key: None,
            body_md: "Code map body.".into(),
            diagram_mermaid: None,
            generated_by: "heuristic-zero-llm".into(),
            source_head_sha: indexed.report.head_sha.clone(),
            sources: vec![],
        },
    )
    .await
    .unwrap();

    fs::create_dir_all(root.join(".opensui/wiki/architecture")).unwrap();
    fs::create_dir_all(root.join(".opensui/wiki/entities")).unwrap();
    // Should NOT clobber existing CODE_MAP page.
    fs::write(
        root.join(".opensui/wiki/architecture/architecture-overview.md"),
        "---\npage_key: architecture-overview\ntitle: Hijacked\nlayer: llm_compiled\n---\n\nTry to overwrite.\n",
    )
    .unwrap();
    // Should import cleanly.
    fs::write(
        root.join(".opensui/wiki/entities/droplet-state.md"),
        "---\npage_key: droplet-state\ntitle: Droplet State\ncategory: entities\npurpose: Durable agent state\ntags:\n  - state\n  - sqlite\nsources:\n  - src/a.rs:1-1\n---\n\nTracks [[architecture-overview]].\n",
    )
    .unwrap();

    let report = LlmWikiManager::new()
        .sync_from_disk(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            &redaction,
        )
        .await
        .unwrap();
    assert_eq!(report.synced_pages, 1);
    assert_eq!(report.skipped_pages, 1);

    let arch = repo
        .get_wiki_page(&indexed.report.repo_index_id, "architecture-overview")
        .await
        .unwrap();
    assert_eq!(arch.summary.title, "Generated Code Map");
    assert_eq!(arch.summary.wiki_layer, WikiLayer::CodeMap);

    let entity = repo
        .get_wiki_page(&indexed.report.repo_index_id, "droplet-state")
        .await
        .unwrap();
    assert_eq!(entity.summary.wiki_layer, WikiLayer::LlmCompiled);
    assert_eq!(entity.summary.category, WikiCategory::Entities);
    assert_eq!(entity.sources.len(), 1);
    assert_eq!(entity.summary.wikilinks, vec!["architecture-overview"]);
}

#[tokio::test]
async fn layer1_refresh_preserves_unsynced_disk_edits_and_marks_stale() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    init_git_fixture(root);

    let redaction = RedactionRegistry::new();
    let db = Database::connect_in_memory().await.unwrap();
    let repo = IndexRepository::new(db);
    let indexer = RepoIndexer::new();
    let manager = LlmWikiManager::new();

    let indexed = indexer
        .ensure_repository_index_redacted(&repo, root, None, &redaction)
        .await
        .unwrap();
    manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "manual-note".into(),
                title: "Manual Note".into(),
                category: WikiCategory::Concepts,
                purpose: "Tracks src/a.rs".into(),
                body_md: "Original body.".into(),
                tags: vec!["notes".into()],
                sources: vec![WikiSourceInput {
                    file_path: "src/a.rs".into(),
                    symbol_id: None,
                    start_line: 1,
                    end_line: None,
                    citation_note: None,
                }],
                diagram_mermaid: None,
                updated_by_thread_id: None,
            },
            &redaction,
        )
        .await
        .unwrap();

    // Edit the wiki Markdown directly on disk WITHOUT calling sync_from_disk first,
    // and also modify the cited source file.
    let note_path = root.join(".opensui/wiki/concepts/manual-note.md");
    let updated_disk = fs::read_to_string(&note_path)
        .unwrap()
        .replace("Original body.", "Fresh unsynced manual edit.");
    fs::write(&note_path, updated_disk).unwrap();
    fs::write(root.join("src/a.rs"), "pub fn alpha() -> u32 { 777 }\n").unwrap();
    git(root, &["add", "src/a.rs"]);
    git(root, &["commit", "-m", "edit src/a.rs"]);

    let refreshed = indexer
        .ensure_repository_index_redacted(&repo, root, None, &redaction)
        .await
        .unwrap();
    WikiGenerator::new()
        .generate_and_persist(
            &repo,
            &refreshed.report.repo_index_id,
            root,
            &refreshed.snapshot,
            &redaction,
        )
        .await
        .unwrap();

    let after_disk = fs::read_to_string(&note_path).unwrap();
    assert!(
        after_disk.contains("Fresh unsynced manual edit."),
        "manual disk edit must survive Layer 1 refresh: {after_disk}"
    );
    assert!(
        after_disk.contains("stale: true"),
        "frontmatter stale flag must update: {after_disk}"
    );
    let page = repo
        .get_wiki_page(&refreshed.report.repo_index_id, "manual-note")
        .await
        .unwrap();
    assert!(page.summary.stale);
    assert!(page.body_md.contains("Fresh unsynced manual edit."));
}

#[tokio::test]
async fn wiki_writes_preserve_cache_hit_and_freshness_in_git_and_non_git_repos() {
    use opensui_index::is_ignored_path;

    assert!(is_ignored_path(Path::new(".opensui/wiki/index.md")));
    assert!(is_ignored_path(Path::new(".opensui/wiki/concepts/a.md")));
    assert!(!is_ignored_path(Path::new(".opensui/wiki.json")));
    assert!(!is_ignored_path(Path::new(".opensui/environment.yaml")));

    for is_git in [true, false] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        if is_git {
            init_git_fixture(root);
        } else {
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(root.join("Cargo.toml"), "[package]\nname = \"nogit\"\n").unwrap();
            fs::write(root.join("src/a.rs"), "pub fn alpha() -> u32 { 1 }\n").unwrap();
        }

        let redaction = RedactionRegistry::new();
        let db = Database::connect_in_memory().await.unwrap();
        let repo = IndexRepository::new(db);
        let indexer = RepoIndexer::new();
        let manager = LlmWikiManager::new();

        let first = indexer
            .ensure_repository_index_redacted(&repo, root, None, &redaction)
            .await
            .unwrap();
        assert!(!first.report.cache_hit);

        manager
            .upsert_llm_page(
                &repo,
                &first.report.repo_index_id,
                root,
                &first.report.head_sha,
                LlmWikiUpsertInput {
                    page_key: "cache-safe".into(),
                    title: "Cache Safe Note".into(),
                    category: WikiCategory::Concepts,
                    purpose: "Should not self-stale".into(),
                    body_md: "Links [[architecture-overview]].".into(),
                    tags: vec!["cache".into()],
                    sources: vec![WikiSourceInput {
                        file_path: "src/a.rs".into(),
                        symbol_id: None,
                        start_line: 1,
                        end_line: None,
                        citation_note: None,
                    }],
                    diagram_mermaid: None,
                    updated_by_thread_id: None,
                },
                &redaction,
            )
            .await
            .unwrap();

        let second = indexer
            .ensure_repository_index_redacted(&repo, root, None, &redaction)
            .await
            .unwrap();
        assert!(
            second.report.cache_hit,
            "writing .opensui/wiki must preserve RepoIndexer cache hit (is_git={is_git})"
        );

        let lint = manager
            .lint_wiki(
                &repo,
                &second.report.repo_index_id,
                root,
                &second.report.head_sha,
                None,
                &redaction,
            )
            .await
            .unwrap();
        assert_eq!(
            lint.stale_count, 0,
            "page must remain fresh after wiki upsert + lint (is_git={is_git})"
        );

        WikiGenerator::new()
            .generate_and_persist(
                &repo,
                &second.report.repo_index_id,
                root,
                &second.snapshot,
                &redaction,
            )
            .await
            .unwrap();
        let page = repo
            .get_wiki_page(&second.report.repo_index_id, "cache-safe")
            .await
            .unwrap();
        assert!(
            !page.summary.stale,
            "page must remain fresh after Layer 1 refresh (is_git={is_git})"
        );
    }
}

#[tokio::test]
async fn sync_skips_malformed_oversized_mismatched_and_duplicate_files_safely() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    init_git_fixture(root);

    let redaction = RedactionRegistry::new();
    let db = Database::connect_in_memory().await.unwrap();
    let repo = IndexRepository::new(db);
    let indexed = RepoIndexer::new()
        .ensure_repository_index_redacted(&repo, root, None, &redaction)
        .await
        .unwrap();

    fs::create_dir_all(root.join(".opensui/wiki/concepts")).unwrap();
    fs::create_dir_all(root.join(".opensui/wiki/entities")).unwrap();

    // Valid page.
    fs::write(
        root.join(".opensui/wiki/concepts/good-note.md"),
        "---\npage_key: good-note\ntitle: Good Note\npurpose: Valid\n---\n\nHealthy content.\n",
    )
    .unwrap();
    // Malformed YAML frontmatter (must NOT abort sync!).
    fs::write(
        root.join(".opensui/wiki/concepts/broken-yaml.md"),
        "---\npage_key: [unclosed\ntitle: Oops\n---\n\nBody.\n",
    )
    .unwrap();
    // Mismatched page_key vs file stem.
    fs::write(
        root.join(".opensui/wiki/concepts/wrong-stem.md"),
        "---\npage_key: other-key\ntitle: Mismatch\n---\n\nBody.\n",
    )
    .unwrap();
    // Duplicate key across another category directory (`concepts` comes before `entities` or alphabetical).
    fs::write(
        root.join(".opensui/wiki/entities/good-note.md"),
        "---\npage_key: good-note\ntitle: Duplicate\n---\n\nDuplicate body.\n",
    )
    .unwrap();
    // Oversized file (> 512 KiB).
    fs::write(
        root.join(".opensui/wiki/concepts/huge-note.md"),
        "a".repeat(520 * 1024),
    )
    .unwrap();

    let manager = LlmWikiManager::new();
    let sync = manager
        .sync_from_disk(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            &redaction,
        )
        .await
        .unwrap();
    assert_eq!(sync.synced_pages, 1);
    assert_eq!(sync.skipped_pages, 4);

    let hits = repo
        .search_wiki_pages(&indexed.report.repo_index_id, "Healthy", None, None, 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].page_key, "good-note");

    let lint = manager
        .lint_wiki(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            None,
            &redaction,
        )
        .await
        .unwrap();
    assert_eq!(lint.checked_pages, 1);
}

#[tokio::test]
async fn thai_git_diff_path_triggers_staleness_and_combining_marks_stay_intact() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    init_git_fixture(root);

    let thai_rel = "src/คู่มือ.rs";
    fs::write(root.join(thai_rel), "pub fn thai_fn() -> u32 { 1 }\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "add thai source"]);

    let redaction = RedactionRegistry::new();
    let db = Database::connect_in_memory().await.unwrap();
    let repo = IndexRepository::new(db);
    let indexer = RepoIndexer::new();
    let manager = LlmWikiManager::new();

    let indexed = indexer
        .ensure_repository_index_redacted(&repo, root, None, &redaction)
        .await
        .unwrap();
    manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "thai-guide-note".into(),
                title: "คู่มือระบบน้ำ".into(),
                category: WikiCategory::Concepts,
                purpose: "เอกสารภาษาไทย".into(),
                body_md: "อธิบายระบบน้ำและฐานข้อมูล".into(),
                tags: vec!["คู่มือ".into()],
                sources: vec![WikiSourceInput {
                    file_path: thai_rel.into(),
                    symbol_id: None,
                    start_line: 1,
                    end_line: None,
                    citation_note: None,
                }],
                diagram_mermaid: None,
                updated_by_thread_id: Some("thr_1\n|injected".into()),
            },
            &redaction,
        )
        .await
        .unwrap();

    // Verify FTS5 finds full Thai token with combining marks intact.
    let thai_hits = repo
        .search_wiki_pages(&indexed.report.repo_index_id, "คู่มือระบบน้ำ", None, None, 10)
        .await
        .unwrap();
    assert_eq!(thai_hits.len(), 1);
    assert_eq!(thai_hits[0].page_key, "thai-guide-note");

    // Verify log.md sanitized newlines and pipes in source_thread_id.
    let log_md = fs::read_to_string(root.join(".opensui/wiki/log.md")).unwrap();
    assert!(!log_md.contains("|injected"));

    // Modify Thai source file and confirm zero-LLM stale detection catches it via -z & quotePath=false.
    fs::write(root.join(thai_rel), "pub fn thai_fn() -> u32 { 2 }\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "update thai source"]);

    let refreshed = indexer
        .ensure_repository_index_redacted(&repo, root, None, &redaction)
        .await
        .unwrap();
    let stale_report = manager
        .refresh_llm_stale_flags(
            &repo,
            &refreshed.report.repo_index_id,
            root,
            &refreshed.report.head_sha,
            &redaction,
        )
        .await
        .unwrap();
    assert_eq!(stale_report.stale_llm_pages, 1);

    let page = repo
        .get_wiki_page(&refreshed.report.repo_index_id, "thai-guide-note")
        .await
        .unwrap();
    assert!(
        page.summary.stale,
        "non-ASCII Thai git path change must mark page stale"
    );
}

#[tokio::test]
async fn deleting_wiki_page_cleans_fts_and_relocating_category_removes_old_file() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    init_git_fixture(root);

    let redaction = RedactionRegistry::new();
    let db = Database::connect_in_memory().await.unwrap();
    let repo = IndexRepository::new(db.clone());
    let indexed = RepoIndexer::new()
        .ensure_repository_index_redacted(&repo, root, None, &redaction)
        .await
        .unwrap();
    let manager = LlmWikiManager::new();

    let page = manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "move-me".into(),
                title: "Move Me".into(),
                category: WikiCategory::Concepts,
                purpose: "Initial location".into(),
                body_md: "UniqueTokenForDeleteTest".into(),
                tags: vec![],
                sources: vec![],
                diagram_mermaid: None,
                updated_by_thread_id: None,
            },
            &redaction,
        )
        .await
        .unwrap();
    assert!(root.join(".opensui/wiki/concepts/move-me.md").exists());

    // Relocate category concepts -> entities: old file removed after DB upsert commits.
    manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "move-me".into(),
                title: "Move Me".into(),
                category: WikiCategory::Entities,
                purpose: "New location".into(),
                body_md: "UniqueTokenForDeleteTest".into(),
                tags: vec![],
                sources: vec![],
                diagram_mermaid: None,
                updated_by_thread_id: None,
            },
            &redaction,
        )
        .await
        .unwrap();
    assert!(!root.join(".opensui/wiki/concepts/move-me.md").exists());
    assert!(root.join(".opensui/wiki/entities/move-me.md").exists());

    // Verify deleting wiki_pages row triggers trg_wiki_pages_fts_delete.
    let fts_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM wiki_pages_fts WHERE wiki_page_id = ?")
            .bind(&page.summary.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(fts_before, 1);

    sqlx::query("DELETE FROM wiki_pages WHERE id = ?")
        .bind(&page.summary.id)
        .execute(db.pool())
        .await
        .unwrap();

    let fts_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM wiki_pages_fts WHERE wiki_page_id = ?")
            .bind(&page.summary.id)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(fts_after, 0);

    // Verify direct error messages do not echo raw secret-shaped paths.
    let secret = "raw_secret_path_leak_99999";
    let err = manager
        .upsert_llm_page(
            &repo,
            &indexed.report.repo_index_id,
            root,
            &indexed.report.head_sha,
            LlmWikiUpsertInput {
                page_key: "safe-key".into(),
                title: "Safe".into(),
                category: WikiCategory::Concepts,
                purpose: "Safe".into(),
                body_md: "Safe".into(),
                tags: vec![],
                sources: vec![WikiSourceInput {
                    file_path: format!("../{secret}"),
                    symbol_id: None,
                    start_line: 1,
                    end_line: None,
                    citation_note: None,
                }],
                diagram_mermaid: None,
                updated_by_thread_id: None,
            },
            &redaction,
        )
        .await
        .unwrap_err();
    assert!(
        !err.to_string().contains(secret),
        "error message leaked raw path: {err}"
    );
}

#[tokio::test]
async fn migration_0032_backfills_preexisting_wiki_pages_into_fts() {
    let db = Database::connect_in_memory().await.unwrap();
    let now = chrono::Utc::now().to_rfc3339();
    // Simulate a pre-0032 row missing from FTS5, then verify the backfill SQL in 0032 works idempotently.
    sqlx::query(
        "INSERT INTO repo_indexes (id, local_path, default_branch, indexed_branch, head_sha, status, created_at, updated_at) VALUES ('ri_bf', '/tmp/bf', 'main', 'main', 'abc1234', 'READY', ?, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(db.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO wiki_pages (id, repo_index_id, page_key, title, purpose, body_md, generated_by, source_head_sha, stale, generated_at) VALUES ('wp_bf', 'ri_bf', 'legacy-bf', 'Legacy Backfill', 'Old row', 'BackfillNeedleToken', 'heuristic-zero-llm', 'abc1234', 0, ?)",
    )
    .bind(&now)
    .execute(db.pool())
    .await
    .unwrap();

    sqlx::query(
        r#"
        INSERT INTO wiki_pages_fts (
            wiki_page_id, repo_index_id, page_key, title, category, tags, body_md
        )
        SELECT p.id, p.repo_index_id, p.page_key, p.title, 'architecture', '', p.body_md
        FROM wiki_pages p
        WHERE NOT EXISTS (
            SELECT 1 FROM wiki_pages_fts f WHERE f.wiki_page_id = p.id
        );
        "#,
    )
    .execute(db.pool())
    .await
    .unwrap();

    let repo = IndexRepository::new(db);
    let hits = repo
        .search_wiki_pages("ri_bf", "BackfillNeedleToken", None, None, 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].page_key, "legacy-bf");
}

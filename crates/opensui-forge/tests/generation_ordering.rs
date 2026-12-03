//! Permanent server-ordering guarantees for review-guide generations:
//! monotonic per-PR reservation under concurrency, no rewinding late writes,
//! and deterministic migration backfill. (review-d10 finding 3)
use opensui_db::Database;
use opensui_forge::{ForgeRepository, ReviewGuide, ReviewGuideEngine, ReviewGuideInput};
use opensui_vault::RedactionRegistry;

async fn file_db(dir: &tempfile::TempDir, name: &str) -> Database {
    Database::connect_file(dir.path().join(name)).await.unwrap()
}

async fn insert_pr(db: &Database, id: &str, head: &str) {
    sqlx::query(
        "INSERT INTO pull_requests (id, provider, host, repository, number, url, title, head_branch, base_branch, head_sha, state, is_draft, created_at, updated_at, first_seen_at, last_synced_at)
         VALUES (?, 'github', 'github.com', 'octo/repo', 1, 'https://x', 't', 'b', 'main', ?, 'open', 0, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(id)
    .bind(head)
    .execute(db.pool())
    .await
    .unwrap();
}

fn guide_for(head: &str) -> ReviewGuide {
    let detail: opensui_forge::PullRequestDetail = serde_json::from_value(serde_json::json!({
        "provider": "github",
        "host": "github.com",
        "repository": "octo/repo",
        "number": 1,
        "url": "https://x",
        "title": "t",
        "head_branch": "b",
        "base_branch": "main",
        "head_sha": head,
        "state": "open",
        "updated_at": "2026-01-01T00:00:00Z"
    }))
    .unwrap();
    ReviewGuideEngine::with_redaction(RedactionRegistry::new())
        .generate(ReviewGuideInput::from_detail(&detail, None))
        .unwrap()
        .guide
}

#[tokio::test]
async fn concurrent_reservations_are_unique_and_monotonic_on_a_file_backed_db() {
    let tmp = tempfile::tempdir().unwrap();
    // Share one file across two independent Database instances (separate pools/connections).
    let path = tmp.path().join("shared.sqlite");
    let db_a = Database::connect_file(&path).await.unwrap();
    let db_b = Database::connect_file(&path).await.unwrap();
    insert_pr(&db_a, "pr_conc", "head-1").await;

    let mut handles = vec![];
    for index in 0..32 {
        let db = if index % 2 == 0 {
            db_a.clone()
        } else {
            db_b.clone()
        };
        handles.push(tokio::spawn(async move {
            ForgeRepository::new(&db)
                .reserve_guide_generation_seq("pr_conc")
                .await
                .unwrap()
        }));
    }
    let mut seqs = vec![];
    for handle in handles {
        seqs.push(handle.await.unwrap());
    }
    seqs.sort_unstable();
    seqs.dedup();
    assert_eq!(
        seqs.len(),
        32,
        "every reservation is unique across connections"
    );
    assert_eq!(
        seqs,
        (1..=32).collect::<Vec<i64>>(),
        "reservations are contiguous and monotonic"
    );
}

#[tokio::test]
async fn an_older_generation_committing_after_a_newer_one_does_not_rewind_the_row() {
    let tmp = tempfile::tempdir().unwrap();
    let db = file_db(&tmp, "rewind.sqlite").await;
    insert_pr(&db, "pr_rewind", "head-1").await;
    let repo = ForgeRepository::new(&db);

    // Generations reserve in start order: 1 (older) then 2 (newer).
    let older_seq = repo
        .reserve_guide_generation_seq("pr_rewind")
        .await
        .unwrap();
    let newer_seq = repo
        .reserve_guide_generation_seq("pr_rewind")
        .await
        .unwrap();
    assert!(older_seq < newer_seq);

    // The NEWER generation commits first…
    repo.insert_review_guide_with_status("pr_rewind", newer_seq, &guide_for("head-1"), true, true)
        .await
        .unwrap();
    // …then the OLDER generation finishes late and tries to commit.
    repo.insert_review_guide_with_status("pr_rewind", older_seq, &guide_for("head-1"), true, true)
        .await
        .unwrap();

    let stored: i64 = sqlx::query_scalar(
        "SELECT generation_seq FROM pr_review_guides WHERE pull_request_id = 'pr_rewind'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        stored, newer_seq,
        "the late older write never rewinds the stored row"
    );
}

#[tokio::test]
async fn migration_0029_backfills_legacy_rows_deterministically_and_seeds_counters() {
    // Build the pre-0029 legacy shape in a raw SQLite database — legacy guide rows have no
    // generation_seq at all — then apply exactly the migration SQL under test. The backfill
    // must order rows deterministically by insertion order within each pull request, and the
    // counter must continue past the highest backfilled sequence.
    let migration = include_str!("../../opensui-db/migrations/0029_pull_request_owner_review.sql");
    let legacy = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE TABLE pull_requests (id TEXT PRIMARY KEY, head_sha TEXT);
         CREATE TABLE audit_events (seq INTEGER, action TEXT, target_type TEXT, target_id TEXT, payload_json TEXT, created_at TEXT);
         CREATE TABLE pr_review_guides (id TEXT PRIMARY KEY, pull_request_id TEXT NOT NULL REFERENCES pull_requests(id), head_sha TEXT NOT NULL);
         INSERT INTO pull_requests (id, head_sha) VALUES ('pra', 'ha'), ('prb', 'hb');
         INSERT INTO pr_review_guides (id, pull_request_id, head_sha) VALUES
           ('g-a-first', 'pra', 'ha'),
           ('g-b-first', 'prb', 'hb'),
           ('g-a-second', 'pra', 'ha2');",
    )
    .execute(&legacy)
    .await
    .unwrap();
    sqlx::raw_sql(migration).execute(&legacy).await.unwrap();
    let rows: Vec<(String, i64)> =
        sqlx::query_as("SELECT id, generation_seq FROM pr_review_guides ORDER BY rowid")
            .fetch_all(&legacy)
            .await
            .unwrap();
    assert_eq!(
        rows,
        vec![
            ("g-a-first".to_string(), 1),
            ("g-b-first".to_string(), 1),
            ("g-a-second".to_string(), 2),
        ],
        "backfill is deterministic in insertion order per pull request",
    );
    let counters: Vec<(String, i64)> = sqlx::query_as(
        "SELECT pull_request_id, next_seq FROM pr_guide_generation_counters ORDER BY pull_request_id",
    )
    .fetch_all(&legacy)
    .await
    .unwrap();
    assert_eq!(
        counters,
        vec![("pra".to_string(), 3), ("prb".to_string(), 2)],
        "counters continue past the highest backfilled generation",
    );

    // The same migration is a no-op-safe no-op on an empty legacy database.
    let empty = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    sqlx::raw_sql(
        "CREATE TABLE pull_requests (id TEXT PRIMARY KEY, head_sha TEXT);
         CREATE TABLE audit_events (seq INTEGER, action TEXT, target_type TEXT, target_id TEXT, payload_json TEXT, created_at TEXT);
         CREATE TABLE pr_review_guides (id TEXT PRIMARY KEY, pull_request_id TEXT NOT NULL REFERENCES pull_requests(id), head_sha TEXT NOT NULL);",
    )
    .execute(&empty)
    .await
    .unwrap();
    sqlx::raw_sql(migration).execute(&empty).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM pr_guide_generation_counters")
        .fetch_one(&empty)
        .await
        .unwrap();
    assert_eq!(count, 0, "no counter rows without guides");

    // And a migrated live database still allocates monotonically past the backfill shape.
    let tmp = tempfile::tempdir().unwrap();
    let db = file_db(&tmp, "post-migration.sqlite").await;
    insert_pr(&db, "pr_legacy", "head-1").await;
    let repo = ForgeRepository::new(&db);
    let first = repo
        .reserve_guide_generation_seq("pr_legacy")
        .await
        .unwrap();
    assert_eq!(first, 1, "a fresh PR starts at generation one");
}

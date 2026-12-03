-- Durable owner-review posting state. One row tracks the latest OpenSUI decision generation
-- for each pull request; earlier generations live in the audit chain rather than mutable state.
-- dispatch_seq only makes each owner-initiated outbox idempotency key unique; execution
-- fencing is the per-PR mutex plus generation and status predicates, not this counter.
CREATE TABLE pull_request_review_postings (
    pull_request_id TEXT PRIMARY KEY REFERENCES pull_requests(id) ON DELETE CASCADE,
    generation INTEGER NOT NULL CHECK (generation > 0),
    dispatch_seq INTEGER NOT NULL DEFAULT 0 CHECK (dispatch_seq >= 0),
    decision TEXT NOT NULL CHECK (decision IN ('approve', 'request_changes')),
    reviewed_head_sha TEXT,
    body TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK (status IN (
        'local_only', 'not_posted', 'pending', 'posting', 'posted', 'posted_as_comment', 'failed'
    )),
    reason TEXT CHECK (reason IS NULL OR reason IN (
        'no_reviewed_head', 'unsupported_forge', 'own_pull_request', 'retries_exhausted',
        'no_credentials', 'forge_unavailable', 'unauthorized', 'not_found', 'head_moved',
        'rejected', 'review_listing_incomplete'
    )),
    github_review_id TEXT,
    github_review_html_url TEXT,
    posted_event TEXT CHECK (posted_event IS NULL OR posted_event IN ('APPROVE', 'REQUEST_CHANGES', 'COMMENT')),
    attempt_count INTEGER NOT NULL DEFAULT 0 CHECK (attempt_count >= 0),
    error_detail TEXT,
    next_attempt_at TEXT,
    first_attempted_at TEXT,
    last_attempted_at TEXT,
    posted_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX pull_request_review_postings_status_idx
    ON pull_request_review_postings(status, updated_at);

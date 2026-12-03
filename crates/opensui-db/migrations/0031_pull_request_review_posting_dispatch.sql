-- Round-1 hardening for durable review posting: every owner-initiated dispatch gets its
-- own monotone sequence, and retry backoff is durable rather than only an outbox hint.
-- SQLite cannot alter the reason CHECK constraint in place, so rebuild the small state
-- table while preserving every existing row and column verbatim.
ALTER TABLE pull_request_review_postings RENAME TO pull_request_review_postings_old;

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

INSERT INTO pull_request_review_postings (
    pull_request_id, generation, dispatch_seq, decision, reviewed_head_sha, body, status, reason,
    github_review_id, github_review_html_url, posted_event, attempt_count, error_detail,
    next_attempt_at, first_attempted_at, last_attempted_at, posted_at, created_at, updated_at
)
SELECT
    pull_request_id, generation, CASE WHEN status IN ('pending', 'posting') THEN 1 ELSE 0 END, decision, reviewed_head_sha, body, status, reason,
    github_review_id, github_review_html_url, posted_event, attempt_count, error_detail,
    NULL, first_attempted_at, last_attempted_at, posted_at, created_at, updated_at
FROM pull_request_review_postings_old;

DROP TABLE pull_request_review_postings_old;

CREATE INDEX pull_request_review_postings_status_idx
    ON pull_request_review_postings(status, updated_at);

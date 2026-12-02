-- Owner decisions made inside OpenSUI are not the forge host's review projection.
-- Keep them, and the head they were made against, outside the provider-resynced columns.
ALTER TABLE pull_requests ADD COLUMN owner_review_decision TEXT;
ALTER TABLE pull_requests ADD COLUMN owner_reviewed_head_sha TEXT;
ALTER TABLE pull_requests ADD COLUMN owner_reviewed_at TEXT;

-- Reviews recorded before these columns existed are still owner-authored evidence in the
-- audit chain. Preserve the decision and timestamp, but deliberately leave the reviewed head
-- NULL: the old write did not bind the decision to a verifiable head, and guessing one would
-- be dishonest after later provider syncs.
UPDATE pull_requests
SET owner_review_decision = (
    SELECT CASE json_extract(a.payload_json, '$.decision')
        WHEN 'approve' THEN 'approved'
        WHEN 'request_changes' THEN 'changes_requested'
    END
    FROM audit_events a
    WHERE a.action = 'forge.pr.review'
      AND a.target_type = 'pull_request'
      AND a.target_id = pull_requests.id
      AND json_extract(a.payload_json, '$.decision') IN ('approve', 'request_changes')
    ORDER BY a.seq DESC
    LIMIT 1
),
owner_reviewed_at = (
    SELECT a.created_at
    FROM audit_events a
    WHERE a.action = 'forge.pr.review'
      AND a.target_type = 'pull_request'
      AND a.target_id = pull_requests.id
      AND json_extract(a.payload_json, '$.decision') IN ('approve', 'request_changes')
    ORDER BY a.seq DESC
    LIMIT 1
)
WHERE EXISTS (
    SELECT 1
    FROM audit_events a
    WHERE a.action = 'forge.pr.review'
      AND a.target_type = 'pull_request'
      AND a.target_id = pull_requests.id
      AND json_extract(a.payload_json, '$.decision') IN ('approve', 'request_changes')
);

-- Server-enforced guide generation ordering. `generated_at` timestamps are not a safe
-- ordering token (clock regressions, equal wall times, arrival-order ambiguity), so every
-- generation reserves a monotonic per-PR sequence before it starts and the conflict upsert
-- only ever moves the stored row forward.
ALTER TABLE pr_review_guides ADD COLUMN generation_seq INTEGER NOT NULL DEFAULT 0;
UPDATE pr_review_guides SET generation_seq = (
    SELECT COUNT(*) FROM pr_review_guides prior
    WHERE prior.pull_request_id = pr_review_guides.pull_request_id
      AND prior.rowid <= pr_review_guides.rowid
);
CREATE TABLE pr_guide_generation_counters (
    pull_request_id TEXT PRIMARY KEY REFERENCES pull_requests(id),
    next_seq INTEGER NOT NULL DEFAULT 1
);
INSERT INTO pr_guide_generation_counters (pull_request_id, next_seq)
SELECT pull_request_id, MAX(generation_seq) + 1
FROM pr_review_guides
GROUP BY pull_request_id;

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

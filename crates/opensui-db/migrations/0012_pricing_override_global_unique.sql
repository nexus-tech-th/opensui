-- 0012_pricing_override_global_unique.sql
-- SQLite UNIQUE(provider, model) does not deduplicate NULL provider values.
-- Keep the newest global row per model, then enforce global uniqueness with a
-- partial unique index. Provider-specific overrides retain the 0008 UNIQUE key.

UPDATE usage_price_overrides
SET provider = NULL
WHERE provider IS NOT NULL
  AND TRIM(provider, ' ' || char(9) || char(10) || char(13)) = '';

DELETE FROM usage_price_overrides
WHERE provider IS NULL
  AND rowid NOT IN (
    SELECT MAX(rowid)
    FROM usage_price_overrides
    WHERE provider IS NULL
    GROUP BY model
  );

CREATE UNIQUE INDEX IF NOT EXISTS idx_pricing_overrides_global_model
    ON usage_price_overrides(model)
    WHERE provider IS NULL;

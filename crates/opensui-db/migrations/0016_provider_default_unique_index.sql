-- 0016_provider_default_unique_index.sql
-- Enforce the provider-instance single-default invariant at the database layer.

CREATE UNIQUE INDEX IF NOT EXISTS provider_instances_one_default_per_provider
ON provider_instances(provider_id)
WHERE is_default = 1;

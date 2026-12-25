-- 0032_llm_wiki_fts_and_log.sql
-- Additive Phase 2 schema for the 2-layer LLM Wiki:
--   1. Optional 1:1 metadata extension over wiki_pages (Layer 1 CODE_MAP vs Layer 2 LLM_COMPILED).
--   2. SQLite FTS5 index across wiki page keys, titles, categories, tags, and redacted Markdown.
--   3. Append-only provenance log for upserts, syncs, refreshes, and zero-LLM lint runs.

CREATE TABLE IF NOT EXISTS wiki_page_meta (
    wiki_page_id TEXT PRIMARY KEY REFERENCES wiki_pages(id) ON DELETE CASCADE,
    wiki_layer TEXT NOT NULL DEFAULT 'CODE_MAP'
        CHECK (wiki_layer IN ('CODE_MAP', 'LLM_COMPILED')),
    category TEXT NOT NULL DEFAULT 'architecture'
        CHECK (category IN ('architecture', 'concepts', 'entities', 'experiments', 'custom')),
    markdown_path TEXT,
    tags_json TEXT NOT NULL DEFAULT '[]',
    wikilinks_json TEXT NOT NULL DEFAULT '[]',
    updated_by_thread_id TEXT,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_wiki_page_meta_layer_category
    ON wiki_page_meta(wiki_layer, category);

CREATE VIRTUAL TABLE IF NOT EXISTS wiki_pages_fts USING fts5(
    wiki_page_id UNINDEXED,
    repo_index_id UNINDEXED,
    page_key,
    title,
    category,
    tags,
    body_md,
    tokenize = 'unicode61'
);

CREATE TRIGGER IF NOT EXISTS trg_wiki_pages_fts_delete
AFTER DELETE ON wiki_pages
BEGIN
    DELETE FROM wiki_pages_fts WHERE wiki_page_id = OLD.id;
END;

INSERT INTO wiki_pages_fts (
    wiki_page_id, repo_index_id, page_key, title, category, tags, body_md
)
SELECT p.id, p.repo_index_id, p.page_key, p.title, 'architecture', '', p.body_md
FROM wiki_pages p
WHERE NOT EXISTS (
    SELECT 1 FROM wiki_pages_fts f WHERE f.wiki_page_id = p.id
);

CREATE TABLE IF NOT EXISTS wiki_change_log (
    id TEXT PRIMARY KEY,
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id) ON DELETE CASCADE,
    action TEXT NOT NULL,
    page_key TEXT,
    summary TEXT NOT NULL,
    source_thread_id TEXT,
    source_head_sha TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_wiki_change_log_repo_created
    ON wiki_change_log(repo_index_id, created_at DESC);

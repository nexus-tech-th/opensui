-- 0005_repo_index_wiki.sql
-- OpenSUI Deep Repo Intelligence: zero-LLM L0-L2 index, recipes, living wiki metadata,
-- and immutable budgeted context packs.
--
-- Migration ownership note: mission_id / mission_item_id are deliberately indexed TEXT
-- columns without foreign keys because the mission schema lands in a later migration.

CREATE TABLE IF NOT EXISTS repo_indexes (
    id TEXT PRIMARY KEY,
    repo_url TEXT,
    local_path TEXT NOT NULL,
    default_branch TEXT NOT NULL,
    indexed_branch TEXT NOT NULL,
    head_sha TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'QUEUED', -- QUEUED, SCANNING, PARSING, GRAPHING, WIKI_GENERATING, READY, FAILED, STALE
    effort_level TEXT NOT NULL DEFAULT 'LOW', -- LOW, MEDIUM, HIGH
    indexing_version INTEGER NOT NULL DEFAULT 1,
    coverage_json TEXT NOT NULL DEFAULT '{}',
    last_error TEXT,
    started_at TEXT,
    ready_at TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(local_path, indexed_branch)
);

CREATE TABLE IF NOT EXISTS repo_files (
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    language TEXT,
    size_bytes INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    is_generated INTEGER NOT NULL DEFAULT 0,
    is_vendored INTEGER NOT NULL DEFAULT 0,
    affected INTEGER NOT NULL DEFAULT 0,
    package_path TEXT,
    summary TEXT,
    last_seen_sha TEXT NOT NULL,
    PRIMARY KEY (repo_index_id, path)
);

CREATE TABLE IF NOT EXISTS repo_symbols (
    id TEXT PRIMARY KEY,
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id) ON DELETE CASCADE,
    file_path TEXT NOT NULL,
    symbol_kind TEXT NOT NULL,             -- FUNCTION, CLASS, STRUCT, TRAIT, INTERFACE, MODULE, CONSTANT, TEST, COMPONENT
    name TEXT NOT NULL,
    qualified_name TEXT,
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    signature TEXT,
    docstring TEXT,
    exported INTEGER NOT NULL DEFAULT 0,
    ref_count INTEGER NOT NULL DEFAULT 0,
    importance_score REAL NOT NULL DEFAULT 0,
    def_hash TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS repo_edges (
    id TEXT PRIMARY KEY,
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id) ON DELETE CASCADE,
    edge_kind TEXT NOT NULL,               -- IMPORTS, CALLS, IMPLEMENTS, EXTENDS, REFERENCES, TESTS, CONFIGURES
    src_symbol_id TEXT REFERENCES repo_symbols(id) ON DELETE CASCADE,
    dst_symbol_id TEXT REFERENCES repo_symbols(id) ON DELETE CASCADE,
    src_file_path TEXT NOT NULL,
    dst_file_path TEXT,
    dst_name TEXT,
    confidence REAL NOT NULL DEFAULT 0.5,
    evidence_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS repo_chunks (
    id TEXT PRIMARY KEY,
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id) ON DELETE CASCADE,
    file_path TEXT NOT NULL,
    symbol_id TEXT REFERENCES repo_symbols(id) ON DELETE CASCADE,
    chunk_kind TEXT NOT NULL,              -- SYMBOL, MODULE_REMAINDER, WINDOW, DOC, CONFIG, TEST
    start_line INTEGER NOT NULL,
    end_line INTEGER NOT NULL,
    token_count INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    text TEXT NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS repo_chunks_fts USING fts5(
    chunk_id UNINDEXED,
    text,
    symbol_names,
    tokenize = 'unicode61'
);

-- Optional semantic retrieval. Vectors are portable blobs in SQLite; a rebuildable vec0
-- shadow ANN index may be maintained by embedders without changing canonical storage.
CREATE TABLE IF NOT EXISTS repo_chunk_embeddings (
    chunk_id TEXT NOT NULL REFERENCES repo_chunks(id) ON DELETE CASCADE,
    embedding_model TEXT NOT NULL,
    dimensions INTEGER NOT NULL,
    vector_f32 BLOB NOT NULL,              -- little-endian f32 array, length = dimensions * 4
    content_hash TEXT NOT NULL,
    created_at TEXT NOT NULL,
    PRIMARY KEY (chunk_id, embedding_model)
);

CREATE TABLE IF NOT EXISTS repo_recipes (
    id TEXT PRIMARY KEY,
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,                    -- BUILD, TEST, LINT, TYPECHECK, RUN_DEV, E2E, ANDROID, IOS, MIGRATION,
                                           -- INITIALIZE, MAINTENANCE, KNOWLEDGE
    label TEXT NOT NULL,
    command TEXT NOT NULL,
    working_dir TEXT NOT NULL DEFAULT '.',
    source_file TEXT NOT NULL,
    confidence REAL NOT NULL DEFAULT 0.5,
    required INTEGER NOT NULL DEFAULT 0,
    last_verified_at TEXT,
    last_exit_code INTEGER,
    evidence_json TEXT NOT NULL DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS wiki_pages (
    id TEXT PRIMARY KEY,
    repo_index_id TEXT NOT NULL REFERENCES repo_indexes(id) ON DELETE CASCADE,
    page_key TEXT NOT NULL,
    title TEXT NOT NULL,
    purpose TEXT NOT NULL,
    parent_page_id TEXT REFERENCES wiki_pages(id) ON DELETE SET NULL,
    body_md TEXT NOT NULL,
    diagram_mermaid TEXT,
    generated_by TEXT NOT NULL,            -- heuristic, llm:<provider>/<model>
    source_head_sha TEXT NOT NULL,
    stale INTEGER NOT NULL DEFAULT 0,
    generated_at TEXT NOT NULL,
    UNIQUE(repo_index_id, page_key)
);

CREATE TABLE IF NOT EXISTS wiki_page_sources (
    wiki_page_id TEXT NOT NULL REFERENCES wiki_pages(id) ON DELETE CASCADE,
    file_path TEXT NOT NULL,
    symbol_id TEXT REFERENCES repo_symbols(id) ON DELETE SET NULL,
    start_line INTEGER NOT NULL DEFAULT 0,
    end_line INTEGER,
    citation_note TEXT,
    PRIMARY KEY (wiki_page_id, file_path, start_line)
);

CREATE TABLE IF NOT EXISTS context_packs (
    id TEXT PRIMARY KEY,
    mission_id TEXT,
    mission_item_id TEXT,
    repo_index_id TEXT REFERENCES repo_indexes(id) ON DELETE CASCADE,
    role TEXT NOT NULL,                    -- orchestrator, implementation, review, research, verification, routine
    token_budget INTEGER NOT NULL,
    rendered_md TEXT NOT NULL,
    included_sources_json TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS ix_repo_files_hash
    ON repo_files(repo_index_id, content_hash);

CREATE INDEX IF NOT EXISTS ix_repo_files_affected
    ON repo_files(repo_index_id, affected, path);

CREATE INDEX IF NOT EXISTS ix_repo_symbols_name
    ON repo_symbols(repo_index_id, name, symbol_kind);

CREATE INDEX IF NOT EXISTS ix_repo_symbols_file
    ON repo_symbols(repo_index_id, file_path, start_line);

CREATE INDEX IF NOT EXISTS ix_repo_symbols_importance
    ON repo_symbols(repo_index_id, importance_score DESC, exported DESC);

CREATE INDEX IF NOT EXISTS ix_repo_edges_src
    ON repo_edges(repo_index_id, src_symbol_id, edge_kind);

CREATE INDEX IF NOT EXISTS ix_repo_edges_dst
    ON repo_edges(repo_index_id, dst_symbol_id, edge_kind);

CREATE INDEX IF NOT EXISTS ix_repo_edges_files
    ON repo_edges(repo_index_id, src_file_path, dst_file_path);

CREATE INDEX IF NOT EXISTS ix_repo_chunks_file
    ON repo_chunks(repo_index_id, file_path, start_line);

CREATE INDEX IF NOT EXISTS ix_repo_chunk_embeddings_model
    ON repo_chunk_embeddings(embedding_model, dimensions);

CREATE INDEX IF NOT EXISTS ix_repo_recipes_lookup
    ON repo_recipes(repo_index_id, kind, required, confidence DESC);

CREATE INDEX IF NOT EXISTS ix_wiki_pages_stale
    ON wiki_pages(repo_index_id, stale, page_key);

CREATE INDEX IF NOT EXISTS ix_wiki_page_sources_path
    ON wiki_page_sources(file_path, wiki_page_id);

CREATE INDEX IF NOT EXISTS ix_context_packs_item
    ON context_packs(mission_item_id, role, created_at);

CREATE INDEX IF NOT EXISTS ix_context_packs_mission
    ON context_packs(mission_id, role, created_at);

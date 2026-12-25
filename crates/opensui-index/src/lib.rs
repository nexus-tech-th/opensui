pub mod context_pack;
pub mod error;
pub mod graph;
pub mod indexer;
pub mod llm_wiki;
pub mod recipes;
pub mod scanner;
pub mod store;
pub mod symbols;
pub mod types;
pub mod wiki;

pub use error::{IndexError, IndexResult};
pub use graph::{compute_invalidation, module_pagerank, rank_symbols, ModuleGraphBuilder};
pub use llm_wiki::{
    extract_wikilinks, validate_page_key, validate_relative_repo_path, LlmWikiManager,
    LlmWikiUpsertInput, StaleRefreshReport, WikiCatalog, WikiCategory, WikiChangeLogEntry,
    WikiLayer, WikiLintIssue, WikiLintIssueKind, WikiLintReport, WikiPageMetaInput,
    WikiSearchResult, WikiSyncReport,
};
pub use recipes::RecipeDetector;
pub use scanner::{classify_language, is_ignored_path, unique_languages, RepoScanner};
pub use symbols::SymbolExtractor;
pub use types::{
    symbol_key, ExtractionResult, FileInventory, ImportRef, InvalidationReport, ModuleEdge,
    RankedSymbol, Recipe, RecipeKind, RepoChunk, RepoFreshness, RepoScan, Symbol, SymbolKind,
};

pub use wiki::{
    GeneratedWikiPage, WikiConfig, WikiGenerationReport, WikiGenerator, WikiPageConfig,
    WikiPagePlan, WikiPlanner, WikiSteeringConfig,
};

pub use context_pack::{
    wiki_index_citations, wiki_page_citation, BudgetAllocation, ContextCitation, ContextPack,
    ContextPackBuilder, ContextPackInput, ContextRole, VerifiedRecipe,
};

pub use store::{
    IndexRepository, IndexSnapshotCounts, IndexStore, PersistedIndexSnapshot, RepoIndexHandle,
    SnapshotPersistInput, StoredContextPack, StoredRepoIndex, StoredWikiPage, StoredWikiSource,
    WikiPageInput, WikiPageSummary, WikiSourceInput,
};

pub use indexer::{IndexRunReport, IndexSnapshot, IndexedRepositorySnapshot, RepoIndexer};

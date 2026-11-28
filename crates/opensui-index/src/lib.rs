pub mod context_pack;
pub mod error;
pub mod graph;
pub mod indexer;
pub mod recipes;
pub mod scanner;
pub mod store;
pub mod symbols;
pub mod types;
pub mod wiki;

pub use error::{IndexError, IndexResult};
pub use graph::{compute_invalidation, module_pagerank, rank_symbols, ModuleGraphBuilder};
pub use recipes::RecipeDetector;
pub use scanner::{classify_language, is_ignored_path, unique_languages, RepoScanner};
pub use symbols::SymbolExtractor;
pub use types::{
    symbol_key, ExtractionResult, FileInventory, ImportRef, InvalidationReport, ModuleEdge,
    RankedSymbol, Recipe, RecipeKind, RepoChunk, RepoScan, Symbol, SymbolKind,
};

pub use wiki::{WikiConfig, WikiPageConfig, WikiPagePlan, WikiPlanner, WikiSteeringConfig};

pub use context_pack::{
    BudgetAllocation, ContextCitation, ContextPack, ContextPackBuilder, ContextPackInput,
    ContextRole, VerifiedRecipe,
};

pub use store::{
    IndexRepository, RepoIndexHandle, SnapshotPersistInput, StoredContextPack, WikiPageInput,
    WikiSourceInput,
};

pub use indexer::{IndexRunReport, IndexSnapshot, RepoIndexer};

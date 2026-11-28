use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone)]
pub struct FileInventory {
    pub path: String,
    pub language: Option<String>,
    pub size_bytes: u64,
    pub content_hash: String,
    pub is_generated: bool,
    pub is_vendored: bool,
    pub is_binary: bool,
    pub package_path: Option<String>,
}

impl FileInventory {
    pub fn is_indexable_text(&self) -> bool {
        !self.is_binary && !self.is_generated && !self.is_vendored && self.language.is_some()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoFreshness {
    pub indexed_branch: String,
    /// Git HEAD when the repository has one. Non-git directories and unborn Git branches
    /// use the tree signature as their freshness identity instead.
    pub head_sha: Option<String>,
    /// Bounded signature of dirty/untracked path metadata (or of a bounded non-git walk).
    /// It is a fingerprint only and never contains file names or repository contents.
    pub tree_signature: String,
    pub is_git: bool,
    pub complete: bool,
    pub signature_entries: usize,
}

#[derive(Debug, Clone)]
pub struct RepoScan {
    pub root: PathBuf,
    pub indexed_branch: String,
    pub head_sha: String,
    pub freshness: RepoFreshness,
    pub files: Vec<FileInventory>,
    pub errors: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SymbolKind {
    Function,
    Class,
    Struct,
    Trait,
    Interface,
    Module,
    Constant,
    Test,
    Component,
    Enum,
    Object,
    TypeAlias,
    Extension,
}

impl SymbolKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Function => "FUNCTION",
            Self::Class => "CLASS",
            Self::Struct => "STRUCT",
            Self::Trait => "TRAIT",
            Self::Interface => "INTERFACE",
            Self::Module => "MODULE",
            Self::Constant => "CONSTANT",
            Self::Test => "TEST",
            Self::Component => "COMPONENT",
            Self::Enum => "ENUM",
            Self::Object => "OBJECT",
            Self::TypeAlias => "TYPE_ALIAS",
            Self::Extension => "EXTENSION",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value.to_ascii_uppercase().as_str() {
            "FUNCTION" => Self::Function,
            "CLASS" => Self::Class,
            "STRUCT" => Self::Struct,
            "TRAIT" => Self::Trait,
            "INTERFACE" => Self::Interface,
            "MODULE" => Self::Module,
            "CONSTANT" => Self::Constant,
            "TEST" => Self::Test,
            "COMPONENT" => Self::Component,
            "ENUM" => Self::Enum,
            "OBJECT" => Self::Object,
            "TYPE_ALIAS" => Self::TypeAlias,
            "EXTENSION" => Self::Extension,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Symbol {
    pub file_path: String,
    pub symbol_kind: SymbolKind,
    pub name: String,
    pub qualified_name: String,
    pub start_line: usize,
    pub end_line: usize,
    pub signature: String,
    pub docstring: Option<String>,
    pub exported: bool,
    pub ref_count: usize,
    pub importance_score: f64,
    pub def_hash: String,
}

impl Symbol {
    pub fn stable_id(&self, repo_index_id: &str) -> String {
        let key = format!(
            "{}:{}:{}:{}:{}",
            repo_index_id,
            self.file_path,
            self.symbol_kind.as_str(),
            self.name,
            self.start_line
        );
        format!("sym_{}", blake3::hash(key.as_bytes()).to_hex())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRef {
    pub file_path: String,
    pub raw_import: String,
    pub line: usize,
}

#[derive(Debug, Clone, Default)]
pub struct ExtractionResult {
    pub symbols: Vec<Symbol>,
    pub imports: Vec<ImportRef>,
}

#[derive(Debug, Clone)]
pub struct RepoChunk {
    pub file_path: String,
    pub symbol_key: Option<String>,
    pub chunk_kind: String,
    pub start_line: usize,
    pub end_line: usize,
    pub token_count: usize,
    pub content_hash: String,
    pub text: String,
    pub symbol_names: String,
}

pub fn symbol_key(file_path: &str, name: &str, start_line: usize) -> String {
    format!("{file_path}:{name}:{start_line}")
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModuleEdge {
    pub edge_kind: String,
    pub src_file_path: String,
    pub dst_file_path: Option<String>,
    pub dst_name: String,
    pub confidence: f64,
    pub evidence_json: serde_json::Value,
}

#[derive(Debug, Clone)]
pub struct RankedSymbol {
    pub symbol: Symbol,
    pub importance: f64,
    pub inbound_reference_count: usize,
}

#[derive(Debug, Clone, Default)]
pub struct InvalidationReport {
    pub added_files: Vec<String>,
    pub changed_files: Vec<String>,
    pub removed_files: Vec<String>,
    pub affected_files: Vec<String>,
}

impl InvalidationReport {
    pub fn all_invalidated_paths(&self) -> Vec<String> {
        let mut out = self.added_files.clone();
        out.extend(self.changed_files.iter().cloned());
        out.extend(self.removed_files.iter().cloned());
        out.extend(self.affected_files.iter().cloned());
        out.sort();
        out.dedup();
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum RecipeKind {
    Build,
    Test,
    Lint,
    Typecheck,
    RunDev,
    E2e,
    Android,
    Ios,
    Migration,
    Initialize,
    Maintenance,
    Knowledge,
}

impl RecipeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Build => "BUILD",
            Self::Test => "TEST",
            Self::Lint => "LINT",
            Self::Typecheck => "TYPECHECK",
            Self::RunDev => "RUN_DEV",
            Self::E2e => "E2E",
            Self::Android => "ANDROID",
            Self::Ios => "IOS",
            Self::Migration => "MIGRATION",
            Self::Initialize => "INITIALIZE",
            Self::Maintenance => "MAINTENANCE",
            Self::Knowledge => "KNOWLEDGE",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value.to_ascii_uppercase().as_str() {
            "BUILD" => Self::Build,
            "TEST" => Self::Test,
            "LINT" => Self::Lint,
            "TYPECHECK" => Self::Typecheck,
            "RUN_DEV" => Self::RunDev,
            "E2E" => Self::E2e,
            "ANDROID" => Self::Android,
            "IOS" => Self::Ios,
            "MIGRATION" => Self::Migration,
            "INITIALIZE" => Self::Initialize,
            "MAINTENANCE" => Self::Maintenance,
            "KNOWLEDGE" => Self::Knowledge,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Recipe {
    pub kind: RecipeKind,
    pub label: String,
    pub command: String,
    pub working_dir: String,
    pub source_file: String,
    pub confidence: f64,
    pub required: bool,
}

impl Recipe {
    pub fn stable_id(&self, repo_index_id: &str) -> String {
        let key = format!(
            "{}:{}:{}:{}:{}",
            repo_index_id,
            self.kind.as_str(),
            self.label,
            self.command,
            self.source_file
        );
        format!("rcp_{}", blake3::hash(key.as_bytes()).to_hex())
    }
}

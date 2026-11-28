pub mod directive;
pub mod dreaming;
pub mod error;
pub mod learning;
pub mod memory;
pub mod redaction;
pub mod retrieval;
pub mod scanner;
pub mod store;
pub mod turn_injector;

pub use directive::{
    estimate_tokens, parse_skill_markdown, DirectiveDocument, DirectiveInput, DirectiveKind,
    DirectiveScope, InvocationPolicy, OpenSuiDirectiveSpec, ProviderSharePolicy, RetrievalSpec,
    ScopeLevel, Sensitivity, SkillFrontmatter, TriggerSpec,
};
pub use error::{KnowledgeError, KnowledgeResult};
pub use scanner::{
    ConflictingDirectiveSource, DirectiveConflict, ScanOccurrenceState, ScannedDirective,
    SkillScanError, SkillScanReport, SkillScanner, SKILL_SCAN_ROOTS,
};

pub use dreaming::{DreamingConsolidator, DreamingReport, DuplicateGroup};
pub use memory::{entries_by_path, normalize_memory_body, MemoryDrive, MemoryEntry};
pub use redaction::{
    ensure_no_secret_material, redact_and_classify, RedactionOutcome, RedactionStatus,
};

pub use turn_injector::{
    CognitionOmission, CognitionTurnBundle, CognitionTurnInjector, CognitionTurnInput,
    InjectedFailureLearning, InjectedMemory,
};
pub use store::{
    DirectiveRecord, DirectiveUsageInput, KnowledgeRepository, LearningCandidateInsert,
};

pub use retrieval::{
    ConsumerRole, DirectiveRetriever, RetrievalContext, RetrievedDirective, ScoreBreakdown,
};

pub use learning::{
    LearningCandidateInput, LearningCandidateKind, LearningCandidateOutcome, LearningEventInput,
    LearningEventKind, LearningPipeline, LearningPolicyDecision, RiskLevel,
};

pub mod acp_registry_runtime;
pub mod applications;
pub mod control_plane;
pub mod error;
pub mod mission_runtime;
pub mod orchestrator;
pub mod playbook_gates;
pub mod projects_channels;
pub mod prompts;
pub mod provider_control;
pub mod runtime_services;
pub mod vault_recovery;
pub mod verifier;

pub use control_plane::*;
pub use error::{EngineError, EngineResult};
pub use orchestrator::OrchestratorEngine;
pub use verifier::{ClosedLoopVerifier, VerifyOutcome};

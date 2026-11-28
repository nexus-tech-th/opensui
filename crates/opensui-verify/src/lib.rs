pub mod error;
pub mod evidence;
pub mod review_gate;
pub mod runner;
pub mod sandboxed;
pub mod test_plan;

pub use error::{VerifyError, VerifyResult};
pub use evidence::{
    AssertionEvidence, CommandEvidence, VerificationEvidence, VerificationEvidenceParts,
    VerificationExecutor, VerificationIndependenceLevel,
};
pub use review_gate::{
    ReviewFinding, ReviewFindingStatus, ReviewGate, ReviewGateDecision, ReviewGateInput,
    ReviewLineage, ReviewSeverity,
};
pub use runner::{
    AssertionExecutionInput, CommandSuiteRequest, VerificationAssertionStatus, VerificationRunner,
};
pub use sandboxed::{verify_command_with_sandbox, VerifyCommandSandboxRequest};
pub use test_plan::{
    GroundedContext, TestPlanValidationError, VisualAssertion, VisualEvidenceKind, VisualTestKind,
    VisualTestPlan,
};

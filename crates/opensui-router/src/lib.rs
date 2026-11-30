//! Quota-aware smart model routing and budget governance.

pub mod error;
pub mod failover;
pub mod gate;
pub mod policy;
pub mod repository;
pub mod router;
pub mod schedule;
pub mod types;

pub use error::{RouterError, RouterResult};
pub use failover::{plan_failover, FailoverKind, FailoverPlan};
pub use gate::{GateState, UsageLimitGate, UsageLimitKey};
pub use policy::{effective_interactive_reserve_percent, BudgetGuardEvaluator};
pub use repository::RouterRepository;
pub use router::SmartModelRouter;
pub use schedule::{ResetAwareScheduler, ScheduleDecision, ScheduleRequest};
pub use types::*;

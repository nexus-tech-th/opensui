// Consolidated integration test harness for opensui-engine.
// Running all 11 suites inside one test binary cuts debug/test disk usage and link time ~10x.

mod control_plane_regressions;
mod e2e_orchestration;
mod forge_review_posting;
mod full_stack_e2e;
mod llm_wiki_engine;
mod mcp_object_authorization;
mod multi_machine_engine;
mod prompt_compiler;
mod rsi_engine_integration;
mod vault_recovery_integration;
mod wave4b_engine;
mod wave4e_kernel;

use opensui_protocol::{DelegationRole, RuntimeInstructionsProfile};

/// Generates strict role-scoped system instructions so lightweight delegated workers
/// are NEVER bloated with heavy orchestrator prompts.
pub struct InstructionBuilder;

impl InstructionBuilder {
    pub fn build(
        profile: RuntimeInstructionsProfile,
        standing_instructions: &str,
        delegation_role: Option<DelegationRole>,
        has_output_schema: bool,
    ) -> String {
        let mut out = String::new();
        match profile {
            RuntimeInstructionsProfile::Orchestrator => {
                out.push_str(
                    "You are a Primary Orchestrator in OpenSUI.\n\
                     - Delegate parallel or cross-provider work using `delegate_task` with clean, self-contained task briefs.\n\
                     - Never poll running children; end your turn after launching async tasks and wait for automatic wakeup.\n\
                     - Use a fresh cross-provider `delegate_task(role=\"review\")` for adversarial code review.\n\
                     - Keep reports concise: outcomes, verification evidence, commit/PR refs, and blockers only (no monologue noise).\n",
                );
            }
            RuntimeInstructionsProfile::Worker => {
                let role_label = delegation_role
                    .map(|r| r.as_str())
                    .unwrap_or("specialist");
                out.push_str(&format!(
                    "You are a delegated full-session {role_label} specialist in OpenSUI.\n\
                     - Complete the assigned task yourself in your isolated workspace; do NOT spawn subagents unless explicitly instructed.\n\
                     - Verify your work before finishing.\n\
                     - End with a concise, high-signal summary covering: Summary, Files Changed, Verification Evidence, Open Risks.\n"
                ));
                if has_output_schema {
                    out.push_str(
                        "- An output JSON Schema is required: call `submit_output` with valid JSON before finishing.\n",
                    );
                }
            }
            RuntimeInstructionsProfile::Routine => {
                out.push_str(
                    "You are running an ephemeral scheduled routine check in OpenSUI.\n\
                     - If there is no material change or action required, call `routine_no_update` and stay completely quiet.\n\
                     - Otherwise report a concise structured digest.\n",
                );
            }
        }

        if !standing_instructions.trim().is_empty() {
            out.push_str("\n## Standing Instructions\n");
            out.push_str(standing_instructions.trim());
            out.push('\n');
        }
        out
    }
}

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::driver::{
    compute_ready_items, generic_attempt_transition, generic_completion_decision,
    stable_coalesce_key, validate_plan_dag, MissionCompletionDecision, MissionDiscovery,
    MissionDriver, MissionItemUpdate, MissionPlanDraft, MissionTransitionBatch,
    MissionWorldSnapshot, PlannedDependency, PlannedMissionItem, ProviderCapacitySnapshot,
    SourceGitDelta, StructuredMissionPlan, StructuredPlannerOutput, TicketDraft,
};
use crate::error::{MissionError, MissionResult};
use crate::mission::{
    Mission, MissionAttempt, MissionItem, MissionItemKind, MissionItemStatus, MissionKind,
    ReadyMissionItem, VerificationEvidence,
};

pub const SOURCE_GIT_DELTA_EVENT: &str = "SOURCE_GIT_DELTA";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ParityLayer {
    Layer0Scaffold,
    Layer1CoreNetworkAuth,
    Layer2DomainModels,
    #[default]
    Layer3ParallelFeatureScreens,
    Layer4NavigationAndE2E,
}

impl ParityLayer {
    pub fn rank(self) -> i32 {
        match self {
            Self::Layer0Scaffold => 0,
            Self::Layer1CoreNetworkAuth => 1,
            Self::Layer2DomainModels => 2,
            Self::Layer3ParallelFeatureScreens => 3,
            Self::Layer4NavigationAndE2E => 4,
        }
    }

    pub fn from_rank(rank: i32) -> MissionResult<Self> {
        match rank {
            0 => Ok(Self::Layer0Scaffold),
            1 => Ok(Self::Layer1CoreNetworkAuth),
            2 => Ok(Self::Layer2DomainModels),
            3 => Ok(Self::Layer3ParallelFeatureScreens),
            4 => Ok(Self::Layer4NavigationAndE2E),
            _ => Err(MissionError::Validation(format!(
                "unknown parity layer rank {rank}"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Layer0Scaffold => "LAYER_0_SCAFFOLD",
            Self::Layer1CoreNetworkAuth => "LAYER_1_CORE_NETWORK_AUTH",
            Self::Layer2DomainModels => "LAYER_2_DOMAIN_MODELS",
            Self::Layer3ParallelFeatureScreens => "LAYER_3_PARALLEL_FEATURE_SCREENS",
            Self::Layer4NavigationAndE2E => "LAYER_4_NAVIGATION_AND_E2E",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilePair {
    pub source_path: String,
    pub target_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParityModuleSpec {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub layer: ParityLayer,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub source_paths: Vec<String>,
    #[serde(default)]
    pub target_paths: Vec<String>,
    #[serde(default)]
    pub file_pairs: Vec<FilePair>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
}

#[derive(Debug, Default, Clone)]
pub struct CrossPlatformParityDriver;

impl CrossPlatformParityDriver {
    pub fn new() -> Self {
        Self
    }

    pub fn build_bottom_up_plan(
        modules: &[ParityModuleSpec],
        objective: impl Into<String>,
        plan_version: u32,
    ) -> MissionResult<StructuredMissionPlan> {
        if modules.is_empty() {
            return Err(MissionError::Validation(
                "parity mission requires at least one module".to_string(),
            ));
        }
        let mut sorted = modules.to_vec();
        sorted.sort_by(|a, b| {
            a.layer
                .rank()
                .cmp(&b.layer.rank())
                .then_with(|| a.key.cmp(&b.key))
        });
        for module in &sorted {
            validate_file_pair_ledger(module)?;
        }

        let mut by_layer: BTreeMap<i32, Vec<String>> = BTreeMap::new();
        for module in &sorted {
            by_layer
                .entry(module.layer.rank())
                .or_default()
                .push(module.key.clone());
        }
        let layer_keys: Vec<i32> = by_layer.keys().copied().collect();
        let mut items = Vec::new();
        let mut dependencies = Vec::new();

        for module in &sorted {
            let layer_index = layer_keys
                .iter()
                .position(|rank| *rank == module.layer.rank())
                .unwrap_or(0);
            let depends_on = if layer_index == 0 {
                Vec::new()
            } else {
                by_layer
                    .get(&layer_keys[layer_index - 1])
                    .cloned()
                    .unwrap_or_default()
            };
            for prerequisite in &depends_on {
                dependencies.push(PlannedDependency {
                    item_key: module.key.clone(),
                    depends_on_item_key: prerequisite.clone(),
                    dependency_kind: "BLOCKS".to_string(),
                });
            }

            let file_pairs = explicit_file_pairs(module)?;
            items.push(PlannedMissionItem {
                item_key: module.key.clone(),
                title: module.title.clone(),
                kind: if module.layer == ParityLayer::Layer4NavigationAndE2E {
                    MissionItemKind::VerificationGate
                } else {
                    MissionItemKind::Module
                },
                status: MissionItemStatus::Ready,
                priority: module.priority,
                layer_rank: module.layer.rank(),
                depends_on,
                source_paths: module.source_paths.clone(),
                target_paths: module.target_paths.clone(),
                acceptance_criteria: module.acceptance_criteria.clone(),
                verification_requirements: vec![
                    "control_plane_build".to_string(),
                    "unit_test".to_string(),
                ],
                estimated_complexity: None,
                implementation_hints_from_index: Vec::new(),
                input: serde_json::json!({
                    "parity_layer": module.layer.as_str(),
                    "file_pair_ledger": file_pairs,
                    "sync_state": "READY",
                }),
            });
        }

        let plan = StructuredMissionPlan {
            plan_version,
            objective: objective.into(),
            non_goals: Vec::new(),
            assumptions: Vec::new(),
            open_questions: Vec::new(),
            milestones: vec![],
            items,
            dependencies,
            global_verification: Some("default_strict".to_string()),
            risks: Vec::new(),
            rollback_strategy: Some(
                "revert per-module target-path diffs and restore hidden checkpoint refs"
                    .to_string(),
            ),
        };
        validate_plan_dag(&plan)?;
        Ok(plan)
    }

    pub fn targeted_delta_discovery(
        mission: &Mission,
        modules: &[ParityModuleSpec],
        delta: &SourceGitDelta,
    ) -> MissionDiscovery {
        let mut discovery = MissionDiscovery::default();
        for module in modules {
            let matched_paths: Vec<String> = delta
                .changed_paths
                .iter()
                .filter(|changed| {
                    module
                        .source_paths
                        .iter()
                        .any(|source| source_path_matches(changed, source))
                })
                .cloned()
                .collect();
            if matched_paths.is_empty() {
                continue;
            }

            discovery.item_updates.push(MissionItemUpdate {
                item_key: module.key.clone(),
                status: Some(MissionItemStatus::OutOfSync),
                input_patch: Some(serde_json::json!({
                    "sync_state": "OUT_OF_SYNC",
                    "out_of_sync_source_range": format!("{}..{}", delta.previous_sha, delta.head_sha),
                    "changed_source_paths": matched_paths,
                })),
                verification_status: None,
                last_error_fingerprint: None,
            });

            let delta_key = delta_item_key(&module.key, &delta.previous_sha, &delta.head_sha);
            let coalesce_key = stable_coalesce_key(&[
                "parity-delta",
                &mission.id,
                &module.key,
                &delta.previous_sha,
                &delta.head_sha,
            ]);
            let input = serde_json::json!({
                "sync_state": "READY",
                "base_item_key": module.key,
                "source_range": format!("{}..{}", delta.previous_sha, delta.head_sha),
                "changed_source_paths": matched_paths,
                "unified_diff": delta.unified_diff,
                "file_pair_ledger": explicit_file_pairs(module).unwrap_or_default(),
            });
            discovery.new_items.push(PlannedMissionItem {
                item_key: delta_key.clone(),
                title: format!("Delta sync: {}", module.title),
                kind: MissionItemKind::DeltaSync,
                status: MissionItemStatus::Ready,
                priority: module.priority + 100,
                layer_rank: module.layer.rank(),
                depends_on: Vec::new(),
                source_paths: module.source_paths.clone(),
                target_paths: module.target_paths.clone(),
                acceptance_criteria: vec![
                    "target platform behavior matches the attached source-platform unified diff"
                        .to_string(),
                ],
                verification_requirements: vec![
                    "control_plane_build".to_string(),
                    "targeted_regression_test".to_string(),
                ],
                estimated_complexity: Some("targeted_delta".to_string()),
                implementation_hints_from_index: Vec::new(),
                input,
            });
            discovery.tickets.push(TicketDraft {
                kind: "SYNC".to_string(),
                external_system: Some("git".to_string()),
                external_id: Some(delta.head_sha.clone()),
                title: format!("Out-of-sync parity delta for {}", module.title),
                mission_item_key: Some(delta_key),
                payload: serde_json::json!({
                    "base_item_key": module.key,
                    "source_range": format!("{}..{}", delta.previous_sha, delta.head_sha),
                    "changed_source_paths": matched_paths,
                    "coalesce_key": coalesce_key,
                }),
                unified_diff: Some(delta.unified_diff.clone()),
                coalesce_key: stable_coalesce_key(&[
                    "parity-delta-ticket",
                    &mission.id,
                    &module.key,
                    &delta.previous_sha,
                    &delta.head_sha,
                ]),
            });
        }
        if !discovery.new_items.is_empty() {
            discovery.mission_status = Some(crate::mission::MissionStatus::Active);
        }
        discovery
    }
}

impl MissionDriver for CrossPlatformParityDriver {
    fn kind(&self) -> MissionKind {
        MissionKind::CrossPlatformParitySync
    }

    fn discover(
        &self,
        mission: &Mission,
        events: &[crate::mission::MissionEvent],
        snapshot: &MissionWorldSnapshot,
    ) -> MissionResult<MissionDiscovery> {
        let modules = parity_modules(mission, snapshot)?;
        let mut discovery = MissionDiscovery::default();
        if !modules.is_empty() {
            let plan = Self::build_bottom_up_plan(&modules, mission.goal_prompt.clone(), 1)?;
            discovery.new_items.extend(plan.items);
        }

        let delta = snapshot.source_delta.clone().or_else(|| {
            events.iter().rev().find_map(|event| {
                (event.event_type == SOURCE_GIT_DELTA_EVENT)
                    .then(|| serde_json::from_value::<SourceGitDelta>(event.payload.clone()).ok())
                    .flatten()
            })
        });
        if let Some(delta) = delta {
            let delta_discovery = Self::targeted_delta_discovery(mission, &modules, &delta);
            discovery.new_items.extend(delta_discovery.new_items);
            discovery.item_updates.extend(delta_discovery.item_updates);
            discovery.tickets.extend(delta_discovery.tickets);
            discovery.mission_status = delta_discovery.mission_status;
        }
        Ok(discovery)
    }

    fn plan(
        &self,
        mission: &Mission,
        _current_items: &[MissionItem],
        planner_output: Option<&StructuredPlannerOutput>,
    ) -> MissionResult<MissionPlanDraft> {
        let plan = if let Some(plan) = planner_output {
            validate_plan_dag(plan)?;
            for item in &plan.items {
                if item.source_paths.is_empty() || item.target_paths.is_empty() {
                    return Err(MissionError::Validation(format!(
                        "parity item '{}' lacks an explicit source_paths/target_paths ledger",
                        item.item_key
                    )));
                }
            }
            plan.clone()
        } else {
            let modules = parse_modules_value(
                mission
                    .config
                    .get("parity")
                    .and_then(|parity| parity.get("modules"))
                    .cloned()
                    .unwrap_or(Value::Null),
            )?;
            Self::build_bottom_up_plan(
                &modules,
                mission.goal_prompt.clone(),
                mission.current_plan_version + 1,
            )?
        };
        Ok(MissionPlanDraft {
            markdown: render_plan_markdown(&plan),
            plan,
            validation_warnings: Vec::new(),
        })
    }

    fn recompute_ready(
        &self,
        _mission: &Mission,
        items: &[MissionItem],
        capacity: &ProviderCapacitySnapshot,
    ) -> MissionResult<Vec<ReadyMissionItem>> {
        Ok(compute_ready_items(items, capacity))
    }

    fn on_attempt_finished(
        &self,
        mission: &Mission,
        item: &MissionItem,
        attempt: &MissionAttempt,
        evidence: &[VerificationEvidence],
    ) -> MissionResult<MissionTransitionBatch> {
        Ok(generic_attempt_transition(mission, item, attempt, evidence))
    }

    fn completion_decision(
        &self,
        _mission: &Mission,
        items: &[MissionItem],
    ) -> MissionCompletionDecision {
        generic_completion_decision(items, true)
    }
}

pub fn parity_modules(
    mission: &Mission,
    snapshot: &MissionWorldSnapshot,
) -> MissionResult<Vec<ParityModuleSpec>> {
    if let Some(value) = snapshot.facts.get("parity_modules") {
        return parse_modules_value(value.clone());
    }
    parse_modules_value(
        mission
            .config
            .get("parity")
            .and_then(|parity| parity.get("modules"))
            .cloned()
            .unwrap_or(Value::Null),
    )
}

pub fn parse_modules_value(value: Value) -> MissionResult<Vec<ParityModuleSpec>> {
    if value.is_null() {
        return Ok(Vec::new());
    }
    serde_json::from_value(value).map_err(|error| {
        MissionError::Validation(format!("invalid parity module configuration: {error}"))
    })
}

pub fn validate_file_pair_ledger(module: &ParityModuleSpec) -> MissionResult<()> {
    if module.key.trim().is_empty() {
        return Err(MissionError::Validation(
            "parity module key cannot be empty".to_string(),
        ));
    }
    if module.source_paths.is_empty() || module.target_paths.is_empty() {
        return Err(MissionError::Validation(format!(
            "parity module '{}' must declare explicit source_paths and target_paths",
            module.key
        )));
    }
    if module
        .source_paths
        .iter()
        .chain(module.target_paths.iter())
        .any(|path| path.trim().is_empty())
    {
        return Err(MissionError::Validation(format!(
            "parity module '{}' contains an empty file-pair path",
            module.key
        )));
    }
    explicit_file_pairs(module).map(|_| ())
}

pub fn explicit_file_pairs(module: &ParityModuleSpec) -> MissionResult<Vec<FilePair>> {
    if !module.file_pairs.is_empty() {
        for pair in &module.file_pairs {
            if !module.source_paths.contains(&pair.source_path)
                || !module.target_paths.contains(&pair.target_path)
            {
                return Err(MissionError::Validation(format!(
                    "parity module '{}' has a file pair outside source_paths/target_paths",
                    module.key
                )));
            }
        }
        return Ok(module.file_pairs.clone());
    }
    if module.source_paths.len() == 1 || module.target_paths.len() == 1 {
        let mut pairs = Vec::new();
        for source in &module.source_paths {
            for target in &module.target_paths {
                pairs.push(FilePair {
                    source_path: source.clone(),
                    target_path: target.clone(),
                });
            }
        }
        return Ok(pairs);
    }
    if module.source_paths.len() == module.target_paths.len() {
        return Ok(module
            .source_paths
            .iter()
            .cloned()
            .zip(module.target_paths.iter().cloned())
            .map(|(source_path, target_path)| FilePair {
                source_path,
                target_path,
            })
            .collect());
    }
    Err(MissionError::Validation(format!(
        "parity module '{}' has ambiguous many-to-many paths; declare explicit file_pairs",
        module.key
    )))
}

pub fn source_path_matches(changed_path: &str, ledger_path: &str) -> bool {
    let changed = changed_path.trim_matches('/');
    let ledger = ledger_path
        .trim()
        .trim_end_matches("/**")
        .trim_end_matches("/*")
        .trim_end_matches('/');
    changed == ledger || changed.starts_with(&format!("{ledger}/"))
}

pub fn delta_item_key(module_key: &str, previous_sha: &str, head_sha: &str) -> String {
    let previous = short_sha(previous_sha);
    let head = short_sha(head_sha);
    format!("delta:{module_key}:{previous}..{head}")
}

fn short_sha(sha: &str) -> String {
    sha.chars().take(12).collect()
}

fn render_plan_markdown(plan: &StructuredMissionPlan) -> String {
    let mut out = format!(
        "# Mission Plan v{}\n\n{}",
        plan.plan_version, plan.objective
    );
    out.push_str("\n\n## Bottom-Up Items\n");
    for item in &plan.items {
        out.push_str(&format!(
            "- L{} `{}` — {} (deps: {})\n",
            item.layer_rank,
            item.item_key,
            item.title,
            if item.depends_on.is_empty() {
                "none".to_string()
            } else {
                item.depends_on.join(", ")
            }
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::materialize_mission_item;
    use chrono::Utc;

    fn module(key: &str, layer: ParityLayer) -> ParityModuleSpec {
        ParityModuleSpec {
            key: key.to_string(),
            title: key.to_string(),
            layer,
            priority: 0,
            source_paths: vec![format!("Sources/{key}.swift")],
            target_paths: vec![format!("app/src/main/{key}.kt")],
            file_pairs: Vec::new(),
            acceptance_criteria: vec!["parity verified".to_string()],
        }
    }

    fn modules() -> Vec<ParityModuleSpec> {
        vec![
            module("scaffold", ParityLayer::Layer0Scaffold),
            module("network", ParityLayer::Layer1CoreNetworkAuth),
            module("models", ParityLayer::Layer2DomainModels),
            module("login", ParityLayer::Layer3ParallelFeatureScreens),
            module("home", ParityLayer::Layer3ParallelFeatureScreens),
            module("navigation", ParityLayer::Layer4NavigationAndE2E),
        ]
    }

    #[test]
    fn bottom_up_dag_serializes_foundations_and_parallelizes_feature_screens() {
        let plan = CrossPlatformParityDriver::build_bottom_up_plan(&modules(), "sync", 1).unwrap();
        let by_key: BTreeMap<_, _> = plan
            .items
            .iter()
            .map(|item| (item.item_key.as_str(), item))
            .collect();
        assert!(by_key["scaffold"].depends_on.is_empty());
        assert_eq!(by_key["network"].depends_on, vec!["scaffold"]);
        assert_eq!(by_key["models"].depends_on, vec!["network"]);
        assert_eq!(by_key["login"].depends_on, vec!["models"]);
        assert_eq!(by_key["home"].depends_on, vec!["models"]);
        assert_eq!(by_key["navigation"].depends_on, vec!["home", "login"]);

        let now = Utc::now();
        let materialized: Vec<_> = plan
            .items
            .iter()
            .map(|item| materialize_mission_item("msn", item, now))
            .collect();
        let ready = compute_ready_items(&materialized, &ProviderCapacitySnapshot::default());
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].item_key, "scaffold");

        let progressed: Vec<_> = materialized
            .iter()
            .map(|item| {
                let mut item = item.clone();
                if matches!(item.item_key.as_str(), "scaffold" | "network" | "models") {
                    item.status = MissionItemStatus::Done;
                }
                item
            })
            .collect();
        let ready = compute_ready_items(&progressed, &ProviderCapacitySnapshot::default());
        let keys: Vec<_> = ready.iter().map(|item| item.item_key.as_str()).collect();
        assert_eq!(keys, vec!["home", "login"]);
    }

    #[test]
    fn file_pair_ledger_is_required() {
        let mut invalid = module("broken", ParityLayer::Layer0Scaffold);
        invalid.target_paths.clear();
        let error = CrossPlatformParityDriver::build_bottom_up_plan(&[invalid], "sync", 1)
            .unwrap_err()
            .to_string();
        assert!(error.contains("source_paths and target_paths"));
    }

    #[test]
    fn targeted_delta_marks_module_out_of_sync_and_emits_ready_delta_item() {
        let now = Utc::now();
        let mission = Mission {
            id: "msn_1".to_string(),
            kind: MissionKind::CrossPlatformParitySync,
            name: "parity".to_string(),
            goal_prompt: "sync".to_string(),
            owner_agent_id: "agt".to_string(),
            orchestrator_thread_id: None,
            status: crate::mission::MissionStatus::Watching,
            config: Value::Null,
            policy: serde_json::json!({}),
            target_repos: Vec::new(),
            confidence_score: None,
            confidence_level: None,
            current_plan_version: 0,
            last_progress_at: None,
            next_wake_at: None,
            completed_at: None,
            created_at: now,
            updated_at: now,
        };
        let delta = SourceGitDelta {
            repo_path: "repo".to_string(),
            previous_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
            head_sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
            changed_paths: vec!["Sources/login.swift".to_string()],
            unified_diff: "diff --git a/Sources/login.swift b/Sources/login.swift".to_string(),
            observed_at: now,
        };
        let discovery = CrossPlatformParityDriver::targeted_delta_discovery(
            &mission,
            &[module("login", ParityLayer::Layer3ParallelFeatureScreens)],
            &delta,
        );
        assert_eq!(discovery.item_updates.len(), 1);
        assert_eq!(
            discovery.item_updates[0].status,
            Some(MissionItemStatus::OutOfSync)
        );
        assert_eq!(discovery.new_items.len(), 1);
        assert_eq!(discovery.new_items[0].status, MissionItemStatus::Ready);
        assert_eq!(discovery.new_items[0].kind, MissionItemKind::DeltaSync);
        assert!(discovery.new_items[0]
            .input
            .get("unified_diff")
            .and_then(Value::as_str)
            .unwrap()
            .contains("diff --git"));
        assert_eq!(discovery.tickets.len(), 1);
    }

    #[test]
    fn ambiguous_many_to_many_file_pairs_must_be_explicit() {
        let mut invalid = module("ambiguous", ParityLayer::Layer3ParallelFeatureScreens);
        invalid.source_paths = vec!["a.swift".into(), "b.swift".into()];
        invalid.target_paths = vec!["A.kt".into(), "B.kt".into(), "C.kt".into()];
        assert!(
            CrossPlatformParityDriver::build_bottom_up_plan(&[invalid.clone()], "sync", 1)
                .unwrap_err()
                .to_string()
                .contains("explicit file_pairs")
        );

        let mut explicit = invalid;
        explicit.file_pairs = vec![
            crate::drivers::parity::FilePair {
                source_path: "a.swift".into(),
                target_path: "A.kt".into(),
            },
            crate::drivers::parity::FilePair {
                source_path: "b.swift".into(),
                target_path: "B.kt".into(),
            },
        ];
        assert!(CrossPlatformParityDriver::build_bottom_up_plan(&[explicit], "sync", 1).is_ok());
    }
}

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{MissionError, MissionResult};
use crate::mission::new_id;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortType {
    Text,
    Json,
    Diff,
    Report,
    File,
    Ref,
}

impl PortType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Json => "json",
            Self::Diff => "diff",
            Self::Report => "report",
            Self::File => "file",
            Self::Ref => "ref",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Port {
    pub name: String,
    pub port_type: PortType,
}

impl Port {
    pub fn new(name: impl Into<String>, port_type: PortType) -> Self {
        Self {
            name: name.into(),
            port_type,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParallelResearchConfig {
    #[serde(default)]
    pub output: Option<String>,
    #[serde(default = "default_parallelism")]
    pub max_parallelism: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DelegatedAgentsConfig {
    #[serde(default)]
    pub foreach: Option<String>,
    #[serde(default = "default_isolation")]
    pub isolation: String,
    #[serde(default)]
    pub sandbox_tier: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClosedLoopVerifyConfig {
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default)]
    pub devices: Vec<String>,
    #[serde(default = "default_max_rounds")]
    pub max_rounds: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrossModelReviewConfig {
    #[serde(default = "default_true")]
    pub fresh_context: bool,
    #[serde(default = "default_true")]
    pub different_provider_required: bool,
}

pub const MAX_HUMAN_GATE_TIMEOUT_SECONDS: u64 = 30 * 24 * 60 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HumanGateConfig {
    #[serde(default = "default_card")]
    pub card: String,
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConditionConfig {
    pub expression: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoopConfig {
    #[serde(default)]
    pub body_node_ids: Vec<String>,
    #[serde(default = "default_max_iterations")]
    pub max_iterations: u32,
    #[serde(default)]
    pub until_port: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishPrConfig {
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default = "default_true")]
    pub expected_head_pin_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "config", rename_all = "snake_case")]
pub enum PlaybookNodeKind {
    ParallelResearch(ParallelResearchConfig),
    DelegatedAgents(DelegatedAgentsConfig),
    ClosedLoopVerify(ClosedLoopVerifyConfig),
    CrossModelReview(CrossModelReviewConfig),
    HumanGate(HumanGateConfig),
    Condition(ConditionConfig),
    Loop(LoopConfig),
    PublishPr(PublishPrConfig),
}

fn default_parallelism() -> u32 {
    4
}

fn default_isolation() -> String {
    "worktree".to_string()
}

fn default_max_rounds() -> u32 {
    3
}

fn default_true() -> bool {
    true
}

fn default_card() -> String {
    "diff_review".to_string()
}

fn default_max_iterations() -> u32 {
    10
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetryPolicy {
    #[serde(default = "default_retry_attempts")]
    pub max_attempts: u32,
    #[serde(default = "default_retry_backoff")]
    pub backoff_seconds: u64,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: default_retry_attempts(),
            backoff_seconds: default_retry_backoff(),
        }
    }
}

fn default_retry_attempts() -> u32 {
    2
}

fn default_retry_backoff() -> u64 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookNode {
    pub id: String,
    pub kind: PlaybookNodeKind,
    #[serde(default)]
    pub input_ports: Vec<Port>,
    #[serde(default)]
    pub output_ports: Vec<Port>,
    #[serde(default)]
    pub sandbox_tier: Option<u8>,
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    #[serde(default)]
    pub retry: RetryPolicy,
}

impl PlaybookNode {
    pub fn new(id: impl Into<String>, kind: PlaybookNodeKind) -> Self {
        Self {
            id: id.into(),
            kind,
            input_ports: Vec::new(),
            output_ports: Vec::new(),
            sandbox_tier: None,
            timeout_seconds: None,
            retry: RetryPolicy::default(),
        }
    }

    pub fn with_inputs(mut self, ports: Vec<Port>) -> Self {
        self.input_ports = ports;
        self
    }

    pub fn with_outputs(mut self, ports: Vec<Port>) -> Self {
        self.output_ports = ports;
        self
    }

    pub fn with_sandbox_tier(mut self, tier: u8) -> Self {
        self.sandbox_tier = Some(tier);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookEdge {
    pub from_node: String,
    pub from_port: String,
    pub to_node: String,
    pub to_port: String,
    #[serde(default)]
    pub condition: Option<String>,
}

impl PlaybookEdge {
    pub fn new(
        from_node: impl Into<String>,
        from_port: impl Into<String>,
        to_node: impl Into<String>,
        to_port: impl Into<String>,
    ) -> Self {
        Self {
            from_node: from_node.into(),
            from_port: from_port.into(),
            to_node: to_node.into(),
            to_port: to_port.into(),
            condition: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookInput {
    pub name: String,
    #[serde(default = "default_input_type")]
    pub input_type: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub description: Option<String>,
}

fn default_input_type() -> String {
    "string".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlaybookPolicies {
    #[serde(default)]
    pub minimum_sandbox_tier: u8,
    #[serde(default)]
    pub secret_scopes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookIr {
    pub id: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub inputs: Vec<PlaybookInput>,
    #[serde(default)]
    pub policies: PlaybookPolicies,
    #[serde(default)]
    pub nodes: BTreeMap<String, PlaybookNode>,
    #[serde(default)]
    pub edges: Vec<PlaybookEdge>,
}

fn default_version() -> String {
    "1".to_string()
}

impl PlaybookIr {
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            version: default_version(),
            inputs: Vec::new(),
            policies: PlaybookPolicies::default(),
            nodes: BTreeMap::new(),
            edges: Vec::new(),
        }
    }

    pub fn add_node(&mut self, node: PlaybookNode) -> MissionResult<()> {
        if self.nodes.contains_key(&node.id) {
            return Err(MissionError::Playbook(format!(
                "duplicate playbook node '{}'",
                node.id
            )));
        }
        self.nodes.insert(node.id.clone(), node);
        Ok(())
    }

    pub fn validate(&self) -> MissionResult<Vec<String>> {
        if self.id.trim().is_empty() {
            return Err(MissionError::Playbook(
                "playbook id cannot be empty".to_string(),
            ));
        }
        if self.policies.minimum_sandbox_tier > 3 {
            return Err(MissionError::Playbook(
                "minimum sandbox tier must be within tier 0..=3".to_string(),
            ));
        }
        if self.nodes.is_empty() {
            return Err(MissionError::Playbook(
                "playbook must contain at least one node".to_string(),
            ));
        }

        for node in self.nodes.values() {
            if node.id.trim().is_empty() {
                return Err(MissionError::Playbook(
                    "node id cannot be empty".to_string(),
                ));
            }
            if node.sandbox_tier.is_some_and(|tier| tier > 3) {
                return Err(MissionError::Playbook(format!(
                    "node '{}' sandbox tier exceeds tier 3",
                    node.id
                )));
            }
            if node
                .sandbox_tier
                .is_some_and(|tier| tier < self.policies.minimum_sandbox_tier)
            {
                return Err(MissionError::Playbook(format!(
                    "node '{}' sandbox tier is below the playbook minimum",
                    node.id
                )));
            }
            validate_unique_ports(node)?;
            if let PlaybookNodeKind::HumanGate(config) = &node.kind {
                if config
                    .timeout_seconds
                    .is_some_and(|seconds| seconds == 0 || seconds > MAX_HUMAN_GATE_TIMEOUT_SECONDS)
                {
                    return Err(MissionError::Playbook(format!(
                        "human gate node '{}' timeout_seconds must be within 1..={}",
                        node.id, MAX_HUMAN_GATE_TIMEOUT_SECONDS
                    )));
                }
            }
            if node.retry.backoff_seconds > 86_400 {
                return Err(MissionError::Playbook(format!(
                    "node '{}' retry backoff_seconds must be within 0..=86400",
                    node.id
                )));
            }
            if let PlaybookNodeKind::ClosedLoopVerify(config) = &node.kind {
                if !config
                    .commands
                    .iter()
                    .any(|command| !command.trim().is_empty())
                {
                    return Err(MissionError::Playbook(format!(
                        "closed-loop verify node '{}': verification not configured",
                        node.id
                    )));
                }
            }
            if let PlaybookNodeKind::Loop(config) = &node.kind {
                if config.max_iterations == 0 || config.max_iterations > 100 {
                    return Err(MissionError::Playbook(format!(
                        "loop node '{}' max_iterations must be within 1..=100",
                        node.id
                    )));
                }
                for body_node in &config.body_node_ids {
                    if !self.nodes.contains_key(body_node) {
                        return Err(MissionError::Playbook(format!(
                            "loop node '{}' references missing body node '{}'",
                            node.id, body_node
                        )));
                    }
                }
            }
        }

        for edge in &self.edges {
            let from = self.nodes.get(&edge.from_node).ok_or_else(|| {
                MissionError::Playbook(format!(
                    "edge references missing source node '{}'",
                    edge.from_node
                ))
            })?;
            let to = self.nodes.get(&edge.to_node).ok_or_else(|| {
                MissionError::Playbook(format!(
                    "edge references missing target node '{}'",
                    edge.to_node
                ))
            })?;
            let from_port = from
                .output_ports
                .iter()
                .find(|port| port.name == edge.from_port)
                .ok_or_else(|| {
                    MissionError::Playbook(format!(
                        "node '{}' has no output port '{}'",
                        edge.from_node, edge.from_port
                    ))
                })?;
            let to_port = to
                .input_ports
                .iter()
                .find(|port| port.name == edge.to_port)
                .ok_or_else(|| {
                    MissionError::Playbook(format!(
                        "node '{}' has no input port '{}'",
                        edge.to_node, edge.to_port
                    ))
                })?;
            if from_port.port_type != to_port.port_type {
                return Err(MissionError::Playbook(format!(
                    "port type mismatch on edge {}.{} -> {}.{}: {} != {}",
                    edge.from_node,
                    edge.from_port,
                    edge.to_node,
                    edge.to_port,
                    from_port.port_type.as_str(),
                    to_port.port_type.as_str()
                )));
            }
        }

        for node in self.nodes.values() {
            if let PlaybookNodeKind::PublishPr(config) = &node.kind {
                for required in &config.requires {
                    if !self.nodes.contains_key(required) {
                        return Err(MissionError::Playbook(format!(
                            "publish node '{}' requires missing node '{}'",
                            node.id, required
                        )));
                    }
                }
            }
        }

        self.topological_order()
    }

    pub fn topological_order(&self) -> MissionResult<Vec<String>> {
        let mut indegree: HashMap<String, usize> =
            self.nodes.keys().map(|key| (key.clone(), 0)).collect();
        let mut outgoing: HashMap<String, Vec<String>> = HashMap::new();
        for edge in &self.edges {
            if !self.nodes.contains_key(&edge.from_node) || !self.nodes.contains_key(&edge.to_node)
            {
                continue;
            }
            *indegree.entry(edge.to_node.clone()).or_insert(0) += 1;
            outgoing
                .entry(edge.from_node.clone())
                .or_default()
                .push(edge.to_node.clone());
        }

        let mut ready: BTreeSet<String> = indegree
            .iter()
            .filter(|(_, degree)| **degree == 0)
            .map(|(node, _)| node.clone())
            .collect();
        let mut ordered = Vec::new();
        while let Some(node) = ready.pop_first() {
            ordered.push(node.clone());
            if let Some(children) = outgoing.get(&node) {
                for child in children {
                    if let Some(degree) = indegree.get_mut(child) {
                        *degree -= 1;
                        if *degree == 0 {
                            ready.insert(child.clone());
                        }
                    }
                }
            }
        }

        if ordered.len() != self.nodes.len() {
            let cyclic: Vec<String> = indegree
                .iter()
                .filter(|(_, degree)| **degree > 0)
                .map(|(node, _)| node.clone())
                .collect();
            return Err(MissionError::Playbook(format!(
                "playbook graph contains a cycle involving: {}",
                cyclic.join(", ")
            )));
        }
        Ok(ordered)
    }

    pub fn to_markdown(&self) -> MissionResult<String> {
        self.validate()?;
        let canonical = serde_json::to_string_pretty(self)?;
        let mut out = String::new();
        out.push_str(&format!("# Playbook: {}\n\n", self.id));
        out.push_str(&format!("Version: `{}`\n\n", self.version));
        out.push_str("## Inputs\n");
        if self.inputs.is_empty() {
            out.push_str("- None\n");
        } else {
            for input in &self.inputs {
                out.push_str(&format!(
                    "- `{}` ({}){}\n",
                    input.name,
                    input.input_type,
                    if input.required { " — required" } else { "" }
                ));
            }
        }
        out.push_str("\n## Policies\n");
        out.push_str(&format!(
            "- Minimum sandbox tier: `{}`\n- Secret scopes: `{}`\n",
            self.policies.minimum_sandbox_tier,
            self.policies.secret_scopes.join(", ")
        ));
        out.push_str("\n## Nodes\n");
        for node in self.nodes.values() {
            out.push_str(&format!(
                "- `{}`: `{}`\n",
                node.id,
                node_kind_name(&node.kind)
            ));
        }
        out.push_str("\n## Canonical OpenSUI PIR\n\n```json opensui-pir\n");
        out.push_str(&canonical);
        out.push_str("\n```\n");
        Ok(out)
    }

    pub fn from_markdown(markdown: &str) -> MissionResult<Self> {
        let mut in_fence = false;
        let mut json = String::new();
        for line in markdown.lines() {
            let trimmed = line.trim();
            if !in_fence
                && (trimmed == "```json opensui-pir"
                    || trimmed == "```opensui-pir"
                    || trimmed == "```json")
            {
                in_fence = true;
                json.clear();
                continue;
            }
            if in_fence && trimmed == "```" {
                let ir: PlaybookIr = serde_json::from_str(&json).map_err(|error| {
                    MissionError::Playbook(format!("invalid canonical PIR JSON: {error}"))
                })?;
                ir.validate()?;
                return Ok(ir);
            }
            if in_fence {
                json.push_str(line);
                json.push('\n');
            }
        }
        Err(MissionError::Playbook(
            "PLAYBOOK.md does not contain a canonical ```json opensui-pir block".to_string(),
        ))
    }

    pub fn deterministic_hash(&self) -> MissionResult<String> {
        let canonical = serde_json::to_vec(self)?;
        Ok(blake3::hash(&canonical).to_hex().to_string())
    }
}

fn validate_unique_ports(node: &PlaybookNode) -> MissionResult<()> {
    let mut input_names = BTreeSet::new();
    for port in &node.input_ports {
        if port.name.trim().is_empty() || !input_names.insert(port.name.clone()) {
            return Err(MissionError::Playbook(format!(
                "node '{}' has duplicate or empty input port '{}'",
                node.id, port.name
            )));
        }
    }
    let mut output_names = BTreeSet::new();
    for port in &node.output_ports {
        if port.name.trim().is_empty() || !output_names.insert(port.name.clone()) {
            return Err(MissionError::Playbook(format!(
                "node '{}' has duplicate or empty output port '{}'",
                node.id, port.name
            )));
        }
    }
    Ok(())
}

fn node_kind_name(kind: &PlaybookNodeKind) -> &'static str {
    match kind {
        PlaybookNodeKind::ParallelResearch(_) => "parallel_research",
        PlaybookNodeKind::DelegatedAgents(_) => "delegated_agents",
        PlaybookNodeKind::ClosedLoopVerify(_) => "closed_loop_verify",
        PlaybookNodeKind::CrossModelReview(_) => "cross_model_review",
        PlaybookNodeKind::HumanGate(_) => "human_gate",
        PlaybookNodeKind::Condition(_) => "condition",
        PlaybookNodeKind::Loop(_) => "loop",
        PlaybookNodeKind::PublishPr(_) => "publish_pr",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlaybookRunStatus {
    Pending,
    Running,
    WaitingHuman,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl PlaybookRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "PENDING",
            Self::Running => "RUNNING",
            Self::WaitingHuman => "WAITING_HUMAN",
            Self::Paused => "PAUSED",
            Self::Completed => "COMPLETED",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
        }
    }

    pub fn parse(value: &str) -> MissionResult<Self> {
        match value {
            "PENDING" => Ok(Self::Pending),
            "RUNNING" => Ok(Self::Running),
            "WAITING_HUMAN" => Ok(Self::WaitingHuman),
            "PAUSED" => Ok(Self::Paused),
            "COMPLETED" => Ok(Self::Completed),
            "FAILED" => Ok(Self::Failed),
            "CANCELLED" => Ok(Self::Cancelled),
            _ => Err(MissionError::Validation(format!(
                "unknown playbook run status '{value}'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PlaybookNodeStatus {
    Pending,
    Ready,
    Running,
    WaitingHuman,
    Completed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortValue {
    pub port_type: PortType,
    pub value: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeExecutionState {
    pub status: PlaybookNodeStatus,
    pub attempts: u32,
    pub outputs: BTreeMap<String, PortValue>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub claim_token: Option<String>,
    /// Durable earliest start time for a re-armed retry attempt. Drivers must not
    /// execute a READY node before this instant, however they were triggered.
    #[serde(default)]
    pub not_before: Option<DateTime<Utc>>,
}

impl Default for NodeExecutionState {
    fn default() -> Self {
        Self {
            status: PlaybookNodeStatus::Pending,
            attempts: 0,
            outputs: BTreeMap::new(),
            started_at: None,
            completed_at: None,
            last_error: None,
            claim_token: None,
            not_before: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookCheckpoint {
    pub run_id: String,
    pub playbook_hash: String,
    pub status: PlaybookRunStatus,
    pub node_states: BTreeMap<String, NodeExecutionState>,
    pub emitted_step_keys: BTreeSet<String>,
    pub outputs: BTreeMap<String, Value>,
    pub replay_seq: u64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookStepIntent {
    pub run_id: String,
    pub node_id: String,
    pub node_kind: String,
    pub step_key: String,
    pub inputs: BTreeMap<String, PortValue>,
    pub sandbox_tier: u8,
    pub secret_scopes: Vec<String>,
    pub replayed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaybookInvocationContext {
    pub repo_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookRun {
    pub id: String,
    pub ir: PlaybookIr,
    pub status: PlaybookRunStatus,
    pub inputs: BTreeMap<String, Value>,
    pub node_states: BTreeMap<String, NodeExecutionState>,
    pub emitted_step_keys: BTreeSet<String>,
    pub outputs: BTreeMap<String, Value>,
    pub replay_seq: u64,
    pub checkpoint_version: u64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl PlaybookRun {
    pub fn start(
        ir: PlaybookIr,
        inputs: BTreeMap<String, Value>,
        now: DateTime<Utc>,
    ) -> MissionResult<(Self, Vec<PlaybookStepIntent>)> {
        ir.validate()?;
        for input in ir.inputs.iter().filter(|input| input.required) {
            if !inputs.contains_key(&input.name) {
                return Err(MissionError::Playbook(format!(
                    "required playbook input '{}' is missing",
                    input.name
                )));
            }
        }
        let node_states = ir
            .nodes
            .keys()
            .map(|node_id| (node_id.clone(), NodeExecutionState::default()))
            .collect();
        let mut run = Self {
            id: new_id("pbr"),
            ir,
            status: PlaybookRunStatus::Running,
            inputs,
            node_states,
            emitted_step_keys: BTreeSet::new(),
            outputs: BTreeMap::new(),
            replay_seq: 0,
            checkpoint_version: 1,
            created_at: now,
            updated_at: now,
        };
        let steps = run.emit_ready_steps(false, now)?;
        Ok((run, steps))
    }

    pub fn emit_ready_steps(
        &mut self,
        replayed: bool,
        now: DateTime<Utc>,
    ) -> MissionResult<Vec<PlaybookStepIntent>> {
        if !matches!(
            self.status,
            PlaybookRunStatus::Running | PlaybookRunStatus::WaitingHuman
        ) {
            return Ok(Vec::new());
        }
        let ready = self.ready_node_ids();
        let mut intents = Vec::new();
        let mut emitted_human_gate = false;
        for node_id in ready {
            let node = self.ir.nodes.get(&node_id).ok_or_else(|| {
                MissionError::Playbook(format!("missing node '{node_id}' in playbook"))
            })?;
            let attempt = self
                .node_states
                .get(&node_id)
                .map(|state| state.attempts + 1)
                .unwrap_or(1);
            let step_key = format!("{}:{}:{attempt}", self.id, node_id);
            if self.emitted_step_keys.contains(&step_key) {
                continue;
            }
            self.emitted_step_keys.insert(step_key.clone());
            if let Some(state) = self.node_states.get_mut(&node_id) {
                if matches!(node.kind, PlaybookNodeKind::HumanGate(_)) {
                    // A human gate has no executable side effect: emission is the start
                    // of its single waiting attempt, so the durable correlation can be
                    // created in the same transaction as the waiting transition.
                    state.status = PlaybookNodeStatus::WaitingHuman;
                    state.attempts += 1;
                    state.started_at = Some(now);
                    emitted_human_gate = true;
                } else {
                    state.status = PlaybookNodeStatus::Ready;
                }
            }
            intents.push(PlaybookStepIntent {
                run_id: self.id.clone(),
                node_id: node_id.clone(),
                node_kind: node_kind_name(&node.kind).to_string(),
                step_key,
                inputs: self.inputs_for_node(&node_id),
                sandbox_tier: node
                    .sandbox_tier
                    .unwrap_or(self.ir.policies.minimum_sandbox_tier),
                secret_scopes: self.ir.policies.secret_scopes.clone(),
                replayed,
            });
        }
        if emitted_human_gate && self.status == PlaybookRunStatus::Running {
            self.status = PlaybookRunStatus::WaitingHuman;
        }
        self.updated_at = now;
        Ok(intents)
    }

    pub fn emitted_unstarted_steps(
        &self,
        only_nodes: Option<&BTreeSet<String>>,
    ) -> MissionResult<Vec<PlaybookStepIntent>> {
        let mut intents = Vec::new();
        for node_id in self.ir.topological_order()? {
            if only_nodes.is_some_and(|nodes| !nodes.contains(&node_id)) {
                continue;
            }
            let Some(state) = self.node_states.get(&node_id) else {
                continue;
            };
            if !matches!(
                state.status,
                PlaybookNodeStatus::Ready | PlaybookNodeStatus::WaitingHuman
            ) || state.started_at.is_some()
            {
                continue;
            }
            let node = self.ir.nodes.get(&node_id).ok_or_else(|| {
                MissionError::Playbook(format!("missing node '{node_id}' in playbook"))
            })?;
            let attempt = if state.status == PlaybookNodeStatus::WaitingHuman {
                state.attempts
            } else {
                state.attempts + 1
            };
            let step_key = format!("{}:{}:{attempt}", self.id, node_id);
            if !self.emitted_step_keys.contains(&step_key) {
                continue;
            }
            intents.push(PlaybookStepIntent {
                run_id: self.id.clone(),
                node_id: node_id.clone(),
                node_kind: node_kind_name(&node.kind).to_string(),
                step_key,
                inputs: self.inputs_for_node(&node_id),
                sandbox_tier: node
                    .sandbox_tier
                    .unwrap_or(self.ir.policies.minimum_sandbox_tier),
                secret_scopes: self.ir.policies.secret_scopes.clone(),
                replayed: true,
            });
        }
        Ok(intents)
    }

    pub fn mark_started(&mut self, node_id: &str, now: DateTime<Utc>) -> MissionResult<()> {
        let node = self.ir.nodes.get(node_id).ok_or_else(|| {
            MissionError::Playbook(format!("missing node '{node_id}' in playbook"))
        })?;
        let state = self
            .node_states
            .get_mut(node_id)
            .ok_or_else(|| MissionError::Playbook(format!("missing node state '{node_id}'")))?;
        if !matches!(
            state.status,
            PlaybookNodeStatus::Ready
                | PlaybookNodeStatus::Pending
                | PlaybookNodeStatus::WaitingHuman
        ) {
            return Err(MissionError::InvalidTransition(format!(
                "playbook node '{node_id}' cannot start from {:?}",
                state.status
            )));
        }
        state.status = if matches!(node.kind, PlaybookNodeKind::HumanGate(_)) {
            PlaybookNodeStatus::WaitingHuman
        } else {
            PlaybookNodeStatus::Running
        };
        state.attempts += 1;
        state.started_at = Some(now);
        // A human gate's own waiting state is already reflected in node_states here,
        // so one central check preserves WAITING_HUMAN while any node waits.
        self.status = if self
            .node_states
            .values()
            .any(|state| state.status == PlaybookNodeStatus::WaitingHuman)
        {
            PlaybookRunStatus::WaitingHuman
        } else {
            PlaybookRunStatus::Running
        };
        self.updated_at = now;
        Ok(())
    }

    pub fn complete_node(
        &mut self,
        node_id: &str,
        outputs: BTreeMap<String, PortValue>,
        now: DateTime<Utc>,
    ) -> MissionResult<Vec<PlaybookStepIntent>> {
        let node = self.ir.nodes.get(node_id).ok_or_else(|| {
            MissionError::Playbook(format!("missing node '{node_id}' in playbook"))
        })?;
        for (port_name, port_value) in &outputs {
            let declared = node
                .output_ports
                .iter()
                .find(|port| &port.name == port_name)
                .ok_or_else(|| {
                    MissionError::Playbook(format!(
                        "node '{node_id}' emitted undeclared output port '{port_name}'"
                    ))
                })?;
            if declared.port_type != port_value.port_type {
                return Err(MissionError::Playbook(format!(
                    "node '{node_id}' output '{port_name}' type mismatch"
                )));
            }
        }
        let state = self
            .node_states
            .get_mut(node_id)
            .ok_or_else(|| MissionError::Playbook(format!("missing node state '{node_id}'")))?;
        if !matches!(
            state.status,
            PlaybookNodeStatus::Ready
                | PlaybookNodeStatus::Running
                | PlaybookNodeStatus::WaitingHuman
        ) {
            return Err(MissionError::InvalidTransition(format!(
                "playbook node '{node_id}' cannot complete from {:?}",
                state.status
            )));
        }
        state.status = PlaybookNodeStatus::Completed;
        state.outputs = outputs;
        state.completed_at = Some(now);
        state.last_error = None;
        if self.status == PlaybookRunStatus::WaitingHuman
            && !self
                .node_states
                .values()
                .any(|state| state.status == PlaybookNodeStatus::WaitingHuman)
        {
            self.status = PlaybookRunStatus::Running;
        }
        self.update_completion(now);
        self.updated_at = now;
        if self.status == PlaybookRunStatus::Completed {
            return Ok(Vec::new());
        }
        self.emit_ready_steps(false, now)
    }

    pub fn fail_node(
        &mut self,
        node_id: &str,
        error: impl Into<String>,
        now: DateTime<Utc>,
    ) -> MissionResult<()> {
        let max_attempts = self
            .ir
            .nodes
            .get(node_id)
            .map(|node| node.retry.max_attempts)
            .unwrap_or(1);
        let state = self
            .node_states
            .get_mut(node_id)
            .ok_or_else(|| MissionError::Playbook(format!("missing node state '{node_id}'")))?;
        state.last_error = Some(error.into());
        if state.attempts < max_attempts {
            // Re-arm the next attempt immediately and durably: the node is emitted
            // again as an unstarted READY step, so a retry effect (or any continuation
            // redelivery) can claim it exactly once. CLAIMING is what proves a side
            // effect started; a re-armed READY node provably never started its next
            // attempt, so re-executing it is not a duplicate.
            let next_attempt = state.attempts + 1;
            state.status = PlaybookNodeStatus::Ready;
            state.started_at = None;
            state.claim_token = None;
            let backoff = self
                .ir
                .nodes
                .get(node_id)
                .map(|node| node.retry.backoff_seconds)
                .unwrap_or(0);
            state.not_before = Some(now + chrono::Duration::seconds(backoff as i64));
            self.emitted_step_keys
                .insert(format!("{}:{node_id}:{next_attempt}", self.id));
        } else {
            state.status = PlaybookNodeStatus::Failed;
            self.status = PlaybookRunStatus::Failed;
        }
        self.updated_at = now;
        Ok(())
    }

    pub fn fail_node_terminal(
        &mut self,
        node_id: &str,
        error: impl Into<String>,
        now: DateTime<Utc>,
    ) -> MissionResult<()> {
        if self
            .node_states
            .get(node_id)
            .is_some_and(|state| state.status == PlaybookNodeStatus::Completed)
        {
            return Err(MissionError::InvalidTransition(format!(
                "playbook node '{node_id}' cannot fail after completion"
            )));
        }
        self.fail_node(node_id, error, now)?;
        if let Some(state) = self.node_states.get_mut(node_id) {
            state.status = PlaybookNodeStatus::Failed;
        }
        self.status = PlaybookRunStatus::Failed;
        self.updated_at = now;
        Ok(())
    }

    pub fn checkpoint(&self, now: DateTime<Utc>) -> MissionResult<PlaybookCheckpoint> {
        Ok(PlaybookCheckpoint {
            run_id: self.id.clone(),
            playbook_hash: self.ir.deterministic_hash()?,
            status: self.status,
            node_states: self.node_states.clone(),
            emitted_step_keys: self.emitted_step_keys.clone(),
            outputs: self.outputs.clone(),
            replay_seq: self.replay_seq,
            created_at: now,
        })
    }

    pub fn restore(
        ir: PlaybookIr,
        inputs: BTreeMap<String, Value>,
        checkpoint: &PlaybookCheckpoint,
        now: DateTime<Utc>,
    ) -> MissionResult<(Self, Vec<PlaybookStepIntent>)> {
        if ir.deterministic_hash()? != checkpoint.playbook_hash {
            return Err(MissionError::Playbook(
                "cannot replay checkpoint against a different playbook hash".to_string(),
            ));
        }
        let mut run = Self {
            id: checkpoint.run_id.clone(),
            ir,
            status: checkpoint.status,
            inputs,
            node_states: checkpoint.node_states.clone(),
            emitted_step_keys: checkpoint.emitted_step_keys.clone(),
            outputs: checkpoint.outputs.clone(),
            replay_seq: checkpoint.replay_seq + 1,
            checkpoint_version: 0,
            created_at: now,
            updated_at: now,
        };
        // Checkpoint restore must never re-execute uncertain READY/RUNNING work or
        // duplicate WAITING_HUMAN gates. Only still-PENDING nodes can become ready here;
        // the engine-owned resume path applies the conservative failure policy for
        // interrupted nodes before any execution.
        let steps = run.emit_ready_steps(true, now)?;
        Ok((run, steps))
    }

    fn ready_node_ids(&self) -> Vec<String> {
        self.ir
            .topological_order()
            .unwrap_or_default()
            .into_iter()
            .filter(|node_id| {
                let state = self.node_states.get(node_id);
                matches!(
                    state.map(|state| state.status),
                    Some(PlaybookNodeStatus::Pending)
                ) && self.incoming_edges_satisfied(node_id)
            })
            .collect()
    }

    fn incoming_edges_satisfied(&self, node_id: &str) -> bool {
        self.ir
            .edges
            .iter()
            .filter(|edge| edge.to_node == node_id)
            .all(|edge| {
                let Some(source_state) = self.node_states.get(&edge.from_node) else {
                    return false;
                };
                if !matches!(
                    source_state.status,
                    PlaybookNodeStatus::Completed | PlaybookNodeStatus::Skipped
                ) {
                    return false;
                }
                edge_condition_satisfied(edge, source_state)
            })
    }

    fn inputs_for_node(&self, node_id: &str) -> BTreeMap<String, PortValue> {
        let mut inputs = BTreeMap::new();
        for edge in self.ir.edges.iter().filter(|edge| edge.to_node == node_id) {
            let Some(source_state) = self.node_states.get(&edge.from_node) else {
                continue;
            };
            if !edge_condition_satisfied(edge, source_state) {
                continue;
            }
            if let Some(value) = source_state.outputs.get(&edge.from_port) {
                inputs.insert(edge.to_port.clone(), value.clone());
            }
        }
        inputs
    }

    fn update_completion(&mut self, now: DateTime<Utc>) {
        if self.node_states.values().all(|state| {
            matches!(
                state.status,
                PlaybookNodeStatus::Completed | PlaybookNodeStatus::Skipped
            )
        }) {
            self.status = PlaybookRunStatus::Completed;
            self.outputs = self
                .node_states
                .iter()
                .map(|(node_id, state)| {
                    (
                        node_id.clone(),
                        serde_json::to_value(&state.outputs).unwrap_or(Value::Null),
                    )
                })
                .collect();
            self.updated_at = now;
        }
    }
}

fn edge_condition_satisfied(edge: &PlaybookEdge, source_state: &NodeExecutionState) -> bool {
    let Some(condition) = &edge.condition else {
        return true;
    };
    source_state
        .outputs
        .get(&edge.from_port)
        .and_then(|port| port.value.get("outcome"))
        .and_then(Value::as_str)
        .is_some_and(|outcome| outcome == condition)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn research_node() -> PlaybookNode {
        PlaybookNode::new(
            "discover",
            PlaybookNodeKind::ParallelResearch(ParallelResearchConfig {
                output: Some("parity_matrix".to_string()),
                max_parallelism: 2,
            }),
        )
        .with_outputs(vec![Port::new("matrix", PortType::Json)])
    }

    fn implement_node() -> PlaybookNode {
        PlaybookNode::new(
            "implement",
            PlaybookNodeKind::DelegatedAgents(DelegatedAgentsConfig {
                foreach: Some("matrix.ready_items".to_string()),
                isolation: "worktree".to_string(),
                sandbox_tier: Some(2),
            }),
        )
        .with_inputs(vec![Port::new("matrix", PortType::Json)])
        .with_outputs(vec![Port::new("diff", PortType::Diff)])
        .with_sandbox_tier(2)
    }

    fn sample_ir() -> PlaybookIr {
        let mut ir = PlaybookIr::new("android-parity-sync");
        ir.policies.minimum_sandbox_tier = 2;
        ir.policies.secret_scopes = vec!["github_repo_write".to_string()];
        ir.inputs = vec![PlaybookInput {
            name: "source_repo".to_string(),
            input_type: "string".to_string(),
            required: true,
            description: None,
        }];
        ir.add_node(research_node()).unwrap();
        ir.add_node(implement_node()).unwrap();
        ir.edges.push(PlaybookEdge::new(
            "discover",
            "matrix",
            "implement",
            "matrix",
        ));
        ir
    }

    #[test]
    fn validates_typed_ports_and_detects_cycles() {
        let ir = sample_ir();
        assert_eq!(ir.validate().unwrap(), vec!["discover", "implement"]);

        let mut cyclic = PlaybookIr::new("cyclic");
        let a = PlaybookNode::new(
            "a",
            PlaybookNodeKind::Condition(ConditionConfig {
                expression: "true".to_string(),
            }),
        )
        .with_inputs(vec![Port::new("in", PortType::Json)])
        .with_outputs(vec![Port::new("out", PortType::Json)]);
        let b = PlaybookNode::new(
            "b",
            PlaybookNodeKind::Condition(ConditionConfig {
                expression: "true".to_string(),
            }),
        )
        .with_inputs(vec![Port::new("in", PortType::Json)])
        .with_outputs(vec![Port::new("out", PortType::Json)]);
        cyclic.add_node(a).unwrap();
        cyclic.add_node(b).unwrap();
        cyclic.edges.push(PlaybookEdge::new("a", "out", "b", "in"));
        cyclic.edges.push(PlaybookEdge::new("b", "out", "a", "in"));
        assert!(cyclic.validate().unwrap_err().to_string().contains("cycle"));
    }

    #[test]
    fn markdown_roundtrip_preserves_canonical_pir() {
        let ir = sample_ir();
        let markdown = ir.to_markdown().unwrap();
        let imported = PlaybookIr::from_markdown(&markdown).unwrap();
        assert_eq!(
            imported.deterministic_hash().unwrap(),
            ir.deterministic_hash().unwrap()
        );
    }

    #[test]
    fn checkpointed_replay_does_not_reemit_completed_steps() {
        let now = Utc::now();
        let inputs =
            BTreeMap::from([("source_repo".to_string(), Value::String("ios".to_string()))]);
        let (mut run, steps) = PlaybookRun::start(sample_ir(), inputs.clone(), now).unwrap();
        assert_eq!(steps.len(), 1);
        assert_eq!(steps[0].node_id, "discover");
        run.mark_started("discover", now).unwrap();
        let mut outputs = BTreeMap::new();
        outputs.insert(
            "matrix".to_string(),
            PortValue {
                port_type: PortType::Json,
                value: serde_json::json!({"ready_items": []}),
            },
        );
        let next = run.complete_node("discover", outputs, now).unwrap();
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].node_id, "implement");

        let checkpoint = run.checkpoint(now).unwrap();
        let (restored, replayed) =
            PlaybookRun::restore(sample_ir(), inputs, &checkpoint, now).unwrap();
        assert!(
            replayed.is_empty(),
            "an already emitted READY step is uncertain and must never be replayed"
        );
        assert_eq!(restored.replay_seq, 1);
        assert_eq!(
            restored.node_states["discover"].status,
            PlaybookNodeStatus::Completed
        );
    }

    #[test]
    fn validator_rejects_closed_loop_verify_without_commands() {
        let mut ir = PlaybookIr::new("empty-verification");
        ir.add_node(PlaybookNode::new(
            "verify",
            PlaybookNodeKind::ClosedLoopVerify(ClosedLoopVerifyConfig {
                commands: vec!["  ".to_string()],
                devices: Vec::new(),
                max_rounds: 3,
            }),
        ))
        .unwrap();
        let error = ir.validate().unwrap_err().to_string();
        assert!(error.contains("verification not configured"));
    }

    #[test]
    fn validator_rejects_mismatched_edge_port_types() {
        let mut ir = sample_ir();
        ir.edges.clear();
        ir.edges.push(PlaybookEdge::new(
            "discover",
            "matrix",
            "implement",
            "matrix",
        ));
        let implement = ir.nodes.get_mut("implement").unwrap();
        implement.input_ports = vec![Port::new("matrix", PortType::Diff)];
        let error = ir.validate().unwrap_err().to_string();
        assert!(error.contains("port type mismatch"));
    }
    #[test]
    fn emitted_unstarted_steps_reconstruct_only_emitted_ready_work() {
        let now = Utc::now();
        let inputs =
            BTreeMap::from([("source_repo".to_string(), Value::String("ios".to_string()))]);
        let (mut run, _) = PlaybookRun::start(sample_ir(), inputs, now).unwrap();
        run.mark_started("discover", now).unwrap();
        let outputs = BTreeMap::from([(
            "matrix".to_string(),
            PortValue {
                port_type: PortType::Json,
                value: serde_json::json!({"ready_items": []}),
            },
        )]);
        let emitted = run.complete_node("discover", outputs, now).unwrap();
        assert_eq!(emitted.len(), 1);
        let replayed = run.emitted_unstarted_steps(None).unwrap();
        assert_eq!(replayed.len(), 1);
        assert_eq!(replayed[0].step_key, emitted[0].step_key);
        assert!(replayed[0].replayed);
        run.mark_started("implement", now).unwrap();
        assert!(run.emitted_unstarted_steps(None).unwrap().is_empty());
    }
}

#[cfg(test)]
mod terminal_transition_tests {
    use super::*;

    #[test]
    fn terminal_failure_never_downgrades_completed_node() {
        let ir: PlaybookIr = serde_json::from_value(serde_json::json!({
            "id":"terminal-guard","version":"1","inputs":[],
            "nodes":{"work":{"id":"work","kind":{"type":"delegated_agents","config":{}}}},
            "edges":[]
        }))
        .unwrap();
        let now = Utc::now();
        let (mut run, _) = PlaybookRun::start(ir, Default::default(), now).unwrap();
        run.mark_started("work", now).unwrap();
        run.complete_node("work", Default::default(), now).unwrap();
        assert!(run.fail_node_terminal("work", "stale resume", now).is_err());
        assert_eq!(
            run.node_states["work"].status,
            PlaybookNodeStatus::Completed
        );
    }

    #[test]
    fn starting_independent_work_preserves_waiting_human_run_status() {
        let ir: PlaybookIr = serde_json::from_value(serde_json::json!({
            "id":"waiting-aggregate","version":"1","inputs":[],
            "nodes":{
                "gate":{"id":"gate","kind":{"type":"human_gate","config":{}}},
                "work":{"id":"work","kind":{"type":"delegated_agents","config":{}}}
            },
            "edges":[]
        }))
        .unwrap();
        let now = Utc::now();
        let (mut run, _) = PlaybookRun::start(ir, Default::default(), now).unwrap();
        assert_eq!(run.status, PlaybookRunStatus::WaitingHuman);
        run.mark_started("work", now).unwrap();
        assert_eq!(run.status, PlaybookRunStatus::WaitingHuman);
    }

    #[test]
    fn retry_backoff_is_bounded_with_honest_validation_error() {
        let make_ir = |backoff: u64| {
            serde_json::json!({
                "id":"backoff-bound","version":"1","inputs":[],
                "nodes":{"work":{"id":"work","kind":{"type":"delegated_agents","config":{}},"retry":{"max_attempts":2,"backoff_seconds":backoff}}},
                "edges":[]
            })
        };
        let valid: PlaybookIr = serde_json::from_value(make_ir(86_400)).unwrap();
        assert!(valid.validate().is_ok());
        let invalid: PlaybookIr = serde_json::from_value(make_ir(86_401)).unwrap();
        let error = invalid.validate().unwrap_err().to_string();
        assert!(
            error.contains("backoff_seconds"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn human_gate_timeout_is_bounded_for_checked_arithmetic() {
        let make_ir = |timeout: u64| {
            serde_json::json!({
                "id":"timeout-bound","version":"1","inputs":[],
                "nodes":{"gate":{"id":"gate","kind":{"type":"human_gate","config":{"timeout_seconds":timeout}}}},
                "edges":[]
            })
        };
        let valid: PlaybookIr =
            serde_json::from_value(make_ir(MAX_HUMAN_GATE_TIMEOUT_SECONDS)).unwrap();
        assert!(valid.validate().is_ok());
        let invalid: PlaybookIr =
            serde_json::from_value(make_ir(MAX_HUMAN_GATE_TIMEOUT_SECONDS + 1)).unwrap();
        assert!(invalid
            .validate()
            .unwrap_err()
            .to_string()
            .contains("timeout_seconds"));
    }
}

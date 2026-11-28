use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;

use crate::error::{KnowledgeError, KnowledgeResult};

/// Semantic kind of an OpenSUI directive. The file format remains a portable SKILL.md;
/// this kind controls retrieval and invocation policy without breaking other vendors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DirectiveKind {
    Rule,
    #[default]
    Knowledge,
    Playbook,
    Workflow,
}

impl DirectiveKind {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "RULE" => Some(Self::Rule),
            "KNOWLEDGE" => Some(Self::Knowledge),
            "PLAYBOOK" => Some(Self::Playbook),
            "WORKFLOW" => Some(Self::Workflow),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rule => "RULE",
            Self::Knowledge => "KNOWLEDGE",
            Self::Playbook => "PLAYBOOK",
            Self::Workflow => "WORKFLOW",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ScopeLevel {
    Personal,
    #[default]
    Repository,
    Organization,
    Enterprise,
    Bot,
}

impl ScopeLevel {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "PERSONAL" => Some(Self::Personal),
            "REPOSITORY" => Some(Self::Repository),
            "ORGANIZATION" => Some(Self::Organization),
            "ENTERPRISE" => Some(Self::Enterprise),
            "BOT" => Some(Self::Bot),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "PERSONAL",
            Self::Repository => "REPOSITORY",
            Self::Organization => "ORGANIZATION",
            Self::Enterprise => "ENTERPRISE",
            Self::Bot => "BOT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Sensitivity {
    Public,
    #[default]
    Internal,
    Confidential,
    SecretAdjacent,
}

impl Sensitivity {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "PUBLIC" => Some(Self::Public),
            "INTERNAL" => Some(Self::Internal),
            "CONFIDENTIAL" => Some(Self::Confidential),
            "SECRET_ADJACENT" => Some(Self::SecretAdjacent),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "PUBLIC",
            Self::Internal => "INTERNAL",
            Self::Confidential => "CONFIDENTIAL",
            Self::SecretAdjacent => "SECRET_ADJACENT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ProviderSharePolicy {
    #[default]
    ApprovedProviders,
    LocalOnly,
    OrchestratorOnly,
    NeverInject,
}

impl ProviderSharePolicy {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "APPROVED_PROVIDERS" => Some(Self::ApprovedProviders),
            "LOCAL_ONLY" => Some(Self::LocalOnly),
            "ORCHESTRATOR_ONLY" => Some(Self::OrchestratorOnly),
            "NEVER_INJECT" => Some(Self::NeverInject),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApprovedProviders => "APPROVED_PROVIDERS",
            Self::LocalOnly => "LOCAL_ONLY",
            Self::OrchestratorOnly => "ORCHESTRATOR_ONLY",
            Self::NeverInject => "NEVER_INJECT",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum InvocationPolicy {
    #[default]
    ModelOrUser,
    UserOnly,
    AutoRequired,
    Never,
}

impl InvocationPolicy {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "MODEL_OR_USER" => Some(Self::ModelOrUser),
            "USER_ONLY" => Some(Self::UserOnly),
            "AUTO_REQUIRED" => Some(Self::AutoRequired),
            "NEVER" => Some(Self::Never),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::ModelOrUser => "MODEL_OR_USER",
            Self::UserOnly => "USER_ONLY",
            Self::AutoRequired => "AUTO_REQUIRED",
            Self::Never => "NEVER",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectiveScope {
    #[serde(default)]
    pub level: ScopeLevel,
    #[serde(default, deserialize_with = "deserialize_string_list")]
    pub repos: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_string_list")]
    pub path_globs: Vec<String>,
}

impl Default for DirectiveScope {
    fn default() -> Self {
        Self {
            level: ScopeLevel::Repository,
            repos: Vec::new(),
            path_globs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerSpec {
    #[serde(default, deserialize_with = "deserialize_string_list")]
    pub mission_kinds: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_string_list")]
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetrievalSpec {
    #[serde(default = "default_priority")]
    pub priority: u32,
    #[serde(default)]
    pub max_tokens: Option<usize>,
}

impl Default for RetrievalSpec {
    fn default() -> Self {
        Self {
            priority: default_priority(),
            max_tokens: None,
        }
    }
}

fn default_priority() -> u32 {
    50
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectiveInput {
    pub name: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub description: String,
}

/// OpenSUI extension namespace inside SKILL.md frontmatter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenSuiDirectiveSpec {
    #[serde(default)]
    pub directive_kind: DirectiveKind,
    #[serde(default)]
    pub scope: DirectiveScope,
    #[serde(default)]
    pub triggers: TriggerSpec,
    #[serde(default)]
    pub retrieval: RetrievalSpec,
    #[serde(default)]
    pub inputs: Vec<DirectiveInput>,
    #[serde(default)]
    pub success_criteria: Vec<String>,
    #[serde(default)]
    pub forbidden_actions: Vec<String>,
    #[serde(default)]
    pub verification_profile: Option<String>,
    #[serde(default)]
    pub sensitivity: Sensitivity,
    #[serde(default)]
    pub provider_share_policy: ProviderSharePolicy,
    #[serde(default)]
    pub invocation_policy: InvocationPolicy,
}

impl Default for OpenSuiDirectiveSpec {
    fn default() -> Self {
        Self {
            directive_kind: DirectiveKind::Knowledge,
            scope: DirectiveScope::default(),
            triggers: TriggerSpec::default(),
            retrieval: RetrievalSpec::default(),
            inputs: Vec::new(),
            success_criteria: Vec::new(),
            forbidden_actions: Vec::new(),
            verification_profile: None,
            sensitivity: Sensitivity::Internal,
            provider_share_policy: ProviderSharePolicy::ApprovedProviders,
            invocation_policy: InvocationPolicy::ModelOrUser,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillFrontmatter {
    pub name: String,
    pub description: String,
    #[serde(
        default,
        rename = "allowed-tools",
        deserialize_with = "deserialize_string_list"
    )]
    pub allowed_tools: Vec<String>,
    #[serde(default, rename = "argument-hint")]
    pub argument_hint: Option<String>,
    #[serde(default, deserialize_with = "deserialize_string_list")]
    pub triggers: Vec<String>,
    #[serde(default)]
    pub metadata: serde_yaml::Value,
    #[serde(default)]
    pub opensui: Option<OpenSuiDirectiveSpec>,
    #[serde(default)]
    pub macro_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DirectiveDocument {
    pub name: String,
    pub description: String,
    pub allowed_tools: Vec<String>,
    pub argument_hint: Option<String>,
    pub vendor_triggers: Vec<String>,
    pub macro_name: Option<String>,
    pub opensui: OpenSuiDirectiveSpec,
    pub body_md: String,
    pub frontmatter_json: serde_json::Value,
    pub content_hash: String,
}

impl DirectiveDocument {
    pub fn estimated_tokens(&self) -> usize {
        estimate_tokens(&self.body_md) + estimate_tokens(&self.description)
    }
}

pub fn estimate_tokens(text: &str) -> usize {
    // Deterministic, provider-neutral approximation: four UTF-8 bytes roughly map to one token.
    // The +3 performs ceiling division without floating point or locale-dependent whitespace rules.
    text.len().div_ceil(4)
}

/// Parse and validate a portable SKILL.md plus the OpenSUI extension block.
pub fn parse_skill_markdown(source_name: &str, input: &str) -> KnowledgeResult<DirectiveDocument> {
    let (frontmatter, body) = split_frontmatter(input).ok_or_else(|| {
        KnowledgeError::Validation(format!(
            "{source_name}: SKILL.md must start with YAML frontmatter delimited by ---"
        ))
    })?;

    let yaml_value: serde_yaml::Value = serde_yaml::from_str(frontmatter)?;
    let parsed: SkillFrontmatter = serde_yaml::from_value(yaml_value.clone())?;
    let opensui = parsed.opensui.clone().unwrap_or_default();
    validate_frontmatter(source_name, &parsed, &opensui, body)?;

    let content_hash = blake3::hash(input.as_bytes()).to_hex().to_string();
    Ok(DirectiveDocument {
        name: parsed.name.trim().to_string(),
        description: parsed.description.trim().to_string(),
        allowed_tools: parsed.allowed_tools,
        argument_hint: parsed.argument_hint,
        vendor_triggers: parsed.triggers,
        macro_name: parsed.macro_name,
        opensui,
        body_md: body.trim().to_string(),
        frontmatter_json: yaml_to_json(&yaml_value),
        content_hash,
    })
}

fn validate_frontmatter(
    source_name: &str,
    parsed: &SkillFrontmatter,
    opensui: &OpenSuiDirectiveSpec,
    body: &str,
) -> KnowledgeResult<()> {
    let mut errors = Vec::new();
    if parsed.name.trim().is_empty() {
        errors.push("name is required".to_string());
    } else if parsed.name.chars().any(char::is_whitespace) {
        errors.push("name must be a whitespace-free skill identifier".to_string());
    }
    if parsed.description.trim().is_empty() {
        errors.push("description is required".to_string());
    }
    if body.trim().is_empty() {
        errors.push(
            "markdown body is required; safety-critical guidance must not live only in metadata"
                .to_string(),
        );
    }
    if matches!(opensui.retrieval.max_tokens, Some(0)) {
        errors.push("opensui.retrieval.max_tokens must be greater than zero".to_string());
    }
    for input in &opensui.inputs {
        if input.name.trim().is_empty() {
            errors.push("opensui.inputs entries must have non-empty names".to_string());
        }
    }
    if matches!(opensui.directive_kind, DirectiveKind::Workflow)
        && opensui
            .verification_profile
            .as_deref()
            .unwrap_or("")
            .trim()
            .is_empty()
    {
        errors.push("WORKFLOW directives should declare opensui.verification_profile".to_string());
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(KnowledgeError::Validation(format!(
            "{source_name}: {}",
            errors.join("; ")
        )))
    }
}

fn split_frontmatter(input: &str) -> Option<(&str, &str)> {
    let mut offset = 0usize;
    let mut lines = input.split_inclusive('\n');
    let first = lines.next()?;
    if first.trim_end_matches(['\n', '\r']) != "---" {
        return None;
    }
    offset += first.len();
    let yaml_start = offset;

    for line in lines {
        let line_start = offset;
        offset += line.len();
        if line.trim_end_matches(['\n', '\r']) == "---" {
            let yaml_end = line_start;
            let body_start = offset;
            return Some((&input[yaml_start..yaml_end], &input[body_start..]));
        }
    }
    None
}

pub fn yaml_to_json(value: &serde_yaml::Value) -> serde_json::Value {
    match value {
        serde_yaml::Value::Null => serde_json::Value::Null,
        serde_yaml::Value::Bool(v) => serde_json::Value::Bool(*v),
        serde_yaml::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                serde_json::Value::Number(i.into())
            } else if let Some(u) = n.as_u64() {
                serde_json::Value::Number(u.into())
            } else if let Some(f) = n.as_f64() {
                serde_json::Number::from_f64(f)
                    .map(serde_json::Value::Number)
                    .unwrap_or(serde_json::Value::Null)
            } else {
                serde_json::Value::Null
            }
        }
        serde_yaml::Value::String(s) => serde_json::Value::String(s.clone()),
        serde_yaml::Value::Sequence(items) => {
            serde_json::Value::Array(items.iter().map(yaml_to_json).collect())
        }
        serde_yaml::Value::Mapping(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (key, value) in map {
                let key = match key {
                    serde_yaml::Value::String(s) => s.clone(),
                    other => serde_yaml::to_string(other)
                        .unwrap_or_else(|_| "<non-string-key>".to_string())
                        .trim()
                        .to_string(),
                };
                out.insert(key, yaml_to_json(value));
            }
            serde_json::Value::Object(out)
        }
        serde_yaml::Value::Tagged(tagged) => yaml_to_json(&tagged.value),
    }
}

fn deserialize_string_list<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    struct StringListVisitor;

    impl<'de> Visitor<'de> for StringListVisitor {
        type Value = Vec<String>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("a string or a sequence of strings")
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(Vec::new())
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(Vec::new())
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            if value.trim().is_empty() {
                Ok(Vec::new())
            } else if value.contains(',') {
                Ok(value
                    .split(',')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .map(ToOwned::to_owned)
                    .collect())
            } else {
                Ok(vec![value.trim().to_string()])
            }
        }

        fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            self.visit_str(&value)
        }

        fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
        where
            A: SeqAccess<'de>,
        {
            let mut out = Vec::new();
            while let Some(value) = seq.next_element::<serde_yaml::Value>()? {
                match value {
                    serde_yaml::Value::String(s) => out.push(s),
                    serde_yaml::Value::Number(n) => out.push(n.to_string()),
                    serde_yaml::Value::Bool(b) => out.push(b.to_string()),
                    other => {
                        return Err(de::Error::custom(format!(
                            "expected scalar string in list, got {other:?}"
                        )))
                    }
                }
            }
            Ok(out)
        }

        fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
        where
            A: MapAccess<'de>,
        {
            // Some vendors encode triggers as a mapping. Preserve keys as deterministic entries
            // rather than silently discarding the user's intent.
            let mut keys = Vec::new();
            while let Some((key, _value)) =
                map.next_entry::<serde_yaml::Value, serde_yaml::Value>()?
            {
                if let serde_yaml::Value::String(key) = key {
                    keys.push(key);
                }
            }
            Ok(keys)
        }
    }

    deserializer.deserialize_any(StringListVisitor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_opensui_extension_and_standard_frontmatter() {
        let input = r#"---
name: android-keystore-ci
description: Use when debugging Android CI signing.
allowed-tools: Bash, Read
triggers: ["user", "model"]
opensui:
  directive_kind: KNOWLEDGE
  scope:
    level: repository
    repos: ["nexus-tech-th/mobile-android"]
    path_globs: ["android/**"]
  triggers:
    mission_kinds: ["CONTINUOUS_MAINTENANCE"]
    keywords: ["keystore"]
  retrieval:
    priority: 80
    max_tokens: 500
  success_criteria:
    - Signing evidence is attached.
  forbidden_actions:
    - Never commit keystores.
  verification_profile: android_strict
---

# Android keystore CI

Never commit keystore files.
"#;
        let doc = parse_skill_markdown("SKILL.md", input).expect("valid skill");
        assert_eq!(doc.name, "android-keystore-ci");
        assert_eq!(doc.opensui.directive_kind, DirectiveKind::Knowledge);
        assert_eq!(
            doc.opensui.scope.repos,
            vec!["nexus-tech-th/mobile-android"]
        );
        assert_eq!(doc.opensui.retrieval.priority, 80);
        assert_eq!(doc.opensui.success_criteria.len(), 1);
        assert!(doc.body_md.contains("Never commit"));
        assert!(!doc.content_hash.is_empty());
    }

    #[test]
    fn rejects_missing_frontmatter_and_blank_body() {
        assert!(parse_skill_markdown("bad", "no frontmatter").is_err());
        let blank = "---\nname: x\ndescription: y\n---\n";
        assert!(parse_skill_markdown("bad", blank).is_err());
    }
}

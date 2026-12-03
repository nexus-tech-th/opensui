use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{SandboxError, SandboxResult};

pub const ENVIRONMENT_BLUEPRINT_PATH: &str = ".opensui/environment.yaml";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvironmentBlueprint {
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub platforms: BTreeMap<String, EnvironmentPlatform>,
    #[serde(default)]
    pub secrets: Vec<EnvironmentSecretRef>,
    #[serde(default)]
    pub artifact_retention: ArtifactRetention,
}

impl EnvironmentBlueprint {
    pub fn from_yaml_str(yaml: &str) -> SandboxResult<Self> {
        let value: serde_yaml::Value = serde_yaml::from_str(yaml)?;
        reject_raw_secret_literals(&value)?;
        let blueprint: Self = serde_yaml::from_value(value)?;
        blueprint.validate()?;
        Ok(blueprint)
    }

    pub async fn from_repo_path(repo_root: impl AsRef<Path>) -> SandboxResult<Self> {
        let path = repo_root.as_ref().join(ENVIRONMENT_BLUEPRINT_PATH);
        let yaml = tokio::fs::read_to_string(&path).await?;
        Self::from_yaml_str(&yaml)
    }

    pub fn validate(&self) -> SandboxResult<()> {
        if self.version != 1 {
            return Err(SandboxError::InvalidSpec(format!(
                "unsupported environment blueprint version {}; expected 1",
                self.version
            )));
        }
        if self.name.trim().is_empty() {
            return Err(SandboxError::InvalidSpec(
                "environment blueprint name must not be empty".to_string(),
            ));
        }
        for (platform_name, platform) in &self.platforms {
            platform.validate(platform_name)?;
        }
        for secret in &self.secrets {
            if secret.name.trim().is_empty()
                || secret.inject_as.trim().is_empty()
                || secret.scope.trim().is_empty()
            {
                return Err(SandboxError::InvalidSpec(
                    "environment secret references require non-empty name, inject_as, and scope"
                        .to_string(),
                ));
            }
        }
        Ok(())
    }

    /// Canonical JSON serialization used exclusively for deterministic hashing.
    /// BTreeMap key ordering makes this stable across machines and process invocations.
    pub fn canonical_json(&self) -> SandboxResult<String> {
        Ok(serde_json::to_string(self)?)
    }

    /// Deterministic BLAKE3 fingerprint of the parsed canonical blueprint.
    pub fn environment_fingerprint(&self) -> SandboxResult<String> {
        let canonical = self.canonical_json()?;
        Ok(format!(
            "blake3:{}",
            blake3::hash(canonical.as_bytes()).to_hex()
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvironmentPlatform {
    pub backend: String,
    #[serde(default)]
    pub docker: Option<DockerEnvironmentConfig>,
    #[serde(default)]
    pub ssh: Option<SshEnvironmentConfig>,
    #[serde(default)]
    pub initialize: Vec<EnvironmentStep>,
    #[serde(default)]
    pub maintenance: Vec<EnvironmentStep>,
    #[serde(default)]
    pub knowledge: BTreeMap<String, String>,
    #[serde(default)]
    pub capabilities: BTreeMap<String, bool>,
}

impl EnvironmentPlatform {
    fn validate(&self, platform_name: &str) -> SandboxResult<()> {
        if self.backend.trim().is_empty() {
            return Err(SandboxError::InvalidSpec(format!(
                "platform {platform_name} must declare a backend"
            )));
        }
        if self.backend == "docker"
            && self
                .docker
                .as_ref()
                .and_then(|config| config.image.as_deref())
                .is_none_or(|image| image.trim().is_empty())
        {
            return Err(SandboxError::InvalidSpec(format!(
                "platform {platform_name} uses docker backend but does not declare docker.image"
            )));
        }
        for step in self.initialize.iter().chain(self.maintenance.iter()) {
            if step.name.trim().is_empty() || step.run.trim().is_empty() {
                return Err(SandboxError::InvalidSpec(format!(
                    "platform {platform_name} has an initialize/maintenance step with empty name or run"
                )));
            }
        }
        if self
            .knowledge
            .values()
            .any(|command| command.trim().is_empty())
        {
            return Err(SandboxError::InvalidSpec(format!(
                "platform {platform_name} has an empty canonical knowledge command"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvironmentStep {
    pub name: String,
    pub run: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DockerEnvironmentConfig {
    pub image: Option<String>,
    #[serde(default)]
    pub cpus: Option<u32>,
    #[serde(default)]
    pub memory_gb: Option<u32>,
    #[serde(default)]
    pub image_digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SshEnvironmentConfig {
    pub host_alias: Option<String>,
    pub user: Option<String>,
}

/// A secret reference only. Raw values are deliberately not representable in
/// this schema and are additionally rejected before deserialization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentSecretRef {
    pub name: String,
    pub inject_as: String,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtifactRetention {
    pub screenshots_days: u32,
    pub videos_days: u32,
    pub raw_logs_days: u32,
}

impl Default for ArtifactRetention {
    fn default() -> Self {
        Self {
            screenshots_days: 30,
            videos_days: 14,
            raw_logs_days: 7,
        }
    }
}

fn reject_raw_secret_literals(value: &serde_yaml::Value) -> SandboxResult<()> {
    const FORBIDDEN_KEYS: &[&str] = &[
        "value",
        "secret",
        "secret_value",
        "token",
        "password",
        "private_key",
        "credential",
        "credentials",
        "key",
        "api_key",
        "secret_key",
        "access_key",
        "client_secret",
        "refresh_token",
        "access_token",
    ];

    let Some(secrets) = value.get("secrets") else {
        return Ok(());
    };
    let Some(entries) = secrets.as_sequence() else {
        return Ok(());
    };

    for entry in entries {
        let Some(mapping) = entry.as_mapping() else {
            continue;
        };
        for (key, _) in mapping {
            let Some(key) = key.as_str() else {
                continue;
            };
            let normalized = key.trim().to_ascii_lowercase();
            if FORBIDDEN_KEYS.contains(&normalized.as_str()) {
                return Err(SandboxError::RawSecretLiteral(key.to_string()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
version: 1
name: android-ci
platforms:
  linux:
    backend: docker
    docker:
      image: ghcr.io/nexus/opensui-android-ci:api35-jdk17
      cpus: 4
      memory_gb: 12
    initialize:
      - name: Install Android SDK components
        run: sdkmanager "platform-tools" "platforms;android-35"
    maintenance:
      - name: Warm Gradle dependencies
        run: ./gradlew help --no-daemon
    knowledge:
      build: ./gradlew :app:assembleDebug
      unit_test: ./gradlew testDebugUnitTest
    capabilities:
      android_emulator: true
      browser: true
      ios_simulator: false
secrets:
  - name: GITHUB_TOKEN
    inject_as: env
    scope: read_only_repo
artifact_retention:
  screenshots_days: 30
  videos_days: 14
  raw_logs_days: 7
"#;

    #[test]
    fn parses_valid_blueprint_and_computes_deterministic_blake3_fingerprint() {
        let first = EnvironmentBlueprint::from_yaml_str(VALID).unwrap();
        let second = EnvironmentBlueprint::from_yaml_str(VALID).unwrap();

        assert_eq!(first.name, "android-ci");
        assert!(first.platforms["linux"].capabilities["android_emulator"]);
        let fingerprint = first.environment_fingerprint().unwrap();
        assert_eq!(fingerprint, second.environment_fingerprint().unwrap());
        assert!(fingerprint.starts_with("blake3:"));
        assert_eq!(fingerprint.len(), "blake3:".len() + 64);
    }

    #[test]
    fn rejects_raw_secret_literals_in_secret_entries() {
        for key in ["value", "token", "password", "private_key"] {
            let yaml = format!(
                "version: 1\nname: bad\nsecrets:\n  - name: GITHUB_TOKEN\n    inject_as: env\n    scope: repo\n    {key}: super-secret\n"
            );
            let err = EnvironmentBlueprint::from_yaml_str(&yaml).unwrap_err();
            assert!(
                matches!(err, SandboxError::RawSecretLiteral(_)),
                "key {key} produced {err}"
            );
        }
    }

    #[test]
    fn rejects_docker_platform_without_image() {
        let yaml = r#"
version: 1
name: invalid
platforms:
  linux:
    backend: docker
"#;
        let err = EnvironmentBlueprint::from_yaml_str(yaml).unwrap_err();
        assert!(err.to_string().contains("docker.image"));
    }

    #[tokio::test]
    async fn loads_blueprint_from_repo_opensui_path() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".opensui");
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(dir.join("environment.yaml"), VALID)
            .await
            .unwrap();
        let blueprint = EnvironmentBlueprint::from_repo_path(tmp.path())
            .await
            .unwrap();
        assert_eq!(blueprint.name, "android-ci");
    }
}

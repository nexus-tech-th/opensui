use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use globset::{Glob, GlobSetBuilder};
use serde::{Deserialize, Serialize};

use crate::error::{IndexError, IndexResult};
use crate::types::FileInventory;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WikiConfig {
    pub version: u32,
    #[serde(default = "default_effort")]
    pub effort: String,
    #[serde(default)]
    pub repo_notes: Vec<String>,
    #[serde(default)]
    pub pages: Vec<WikiPageConfig>,
    #[serde(default)]
    pub exclude: Vec<String>,
}

fn default_effort() -> String {
    "medium".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WikiPageConfig {
    pub key: String,
    pub title: String,
    pub purpose: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WikiPagePlan {
    pub page_key: String,
    pub title: String,
    pub purpose: String,
    pub parent_page_key: Option<String>,
    pub paths: Vec<String>,
}

/// Parser/validator for `<repo>/.opensui/wiki.json`, the versioned steering config for L4 living wiki generation.
pub struct WikiSteeringConfig;

impl WikiSteeringConfig {
    pub fn load(repo_root: impl AsRef<Path>) -> IndexResult<Option<WikiConfig>> {
        let path = repo_root.as_ref().join(".opensui/wiki.json");
        if !path.is_file() {
            return Ok(None);
        }
        let config: WikiConfig = serde_json::from_str(&std::fs::read_to_string(path)?)?;
        Self::validate(&config)?;
        Ok(Some(config))
    }

    pub fn validate(config: &WikiConfig) -> IndexResult<()> {
        if config.version != 1 {
            return Err(IndexError::InvalidInput(format!(
                "unsupported .opensui/wiki.json version {}",
                config.version
            )));
        }
        let mut keys = HashSet::new();
        for page in &config.pages {
            if page.key.trim().is_empty()
                || page.title.trim().is_empty()
                || page.purpose.trim().is_empty()
            {
                return Err(IndexError::InvalidInput(
                    "wiki pages require non-empty key, title, and purpose".to_string(),
                ));
            }
            if !keys.insert(page.key.clone()) {
                return Err(IndexError::InvalidInput(format!(
                    "duplicate wiki page key {}",
                    page.key
                )));
            }
        }
        for page in &config.pages {
            if let Some(parent) = &page.parent {
                if parent == &page.key {
                    return Err(IndexError::InvalidInput(format!(
                        "wiki page {} cannot be its own parent",
                        page.key
                    )));
                }
                if !keys.contains(parent) {
                    return Err(IndexError::InvalidInput(format!(
                        "wiki page {} references missing parent {parent}",
                        page.key
                    )));
                }
            }
        }

        let parents: std::collections::HashMap<&str, Option<&str>> = config
            .pages
            .iter()
            .map(|page| (page.key.as_str(), page.parent.as_deref()))
            .collect();
        for key in parents.keys() {
            let mut seen = HashSet::new();
            let mut cursor = Some(*key);
            while let Some(current) = cursor {
                if !seen.insert(current) {
                    return Err(IndexError::InvalidInput(format!(
                        "wiki page parent cycle involving {current}"
                    )));
                }
                cursor = parents.get(current).copied().flatten();
            }
        }
        Ok(())
    }
}

/// Plans wiki page clusters. Explicit config pages take precedence; otherwise deterministic
/// directory/package clusters provide a zero-LLM baseline that later LLM writers can fill.
pub struct WikiPlanner;

impl WikiPlanner {
    pub fn plan(
        config: Option<&WikiConfig>,
        files: &[FileInventory],
    ) -> IndexResult<Vec<WikiPagePlan>> {
        if let Some(config) = config {
            if !config.pages.is_empty() {
                return Ok(config
                    .pages
                    .iter()
                    .map(|page| WikiPagePlan {
                        page_key: page.key.clone(),
                        title: page.title.clone(),
                        purpose: page.purpose.clone(),
                        parent_page_key: page.parent.clone(),
                        paths: page.paths.clone(),
                    })
                    .collect());
            }
        }

        let exclude_set = build_globset(config.map(|c| c.exclude.as_slice()).unwrap_or(&[]));
        let mut clusters: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for file in files {
            if file.is_generated || file.is_vendored || file.is_binary {
                continue;
            }
            if let Some(set) = &exclude_set {
                if set.is_match(&file.path) {
                    continue;
                }
            }
            let cluster = cluster_key(&file.path);
            clusters.entry(cluster).or_default().push(file.path.clone());
        }

        let mut plans = Vec::new();
        plans.push(WikiPagePlan {
            page_key: "architecture-overview".to_string(),
            title: "Architecture Overview".to_string(),
            purpose: "Explain the repository's module boundaries, data flow, and highest-importance symbols for new engineers.".to_string(),
            parent_page_key: None,
            paths: clusters.keys().cloned().collect(),
        });

        for (cluster, mut paths) in clusters {
            if paths.len() < 2 && cluster != "src" {
                continue;
            }
            paths.sort();
            paths.truncate(80);
            let key = format!("module-{}", slugify(&cluster));
            plans.push(WikiPagePlan {
                page_key: key,
                title: humanize_cluster(&cluster),
                purpose: format!("Document responsibilities, public APIs, invariants, and verification recipes for `{cluster}`."),
                parent_page_key: Some("architecture-overview".to_string()),
                paths,
            });
            if plans.len() >= 13 {
                break;
            }
        }
        Ok(plans)
    }
}

fn build_globset(patterns: &[String]) -> Option<globset::GlobSet> {
    let mut builder = GlobSetBuilder::new();
    let mut valid = 0usize;
    for pattern in patterns {
        if let Ok(glob) = Glob::new(pattern) {
            builder.add(glob);
            valid += 1;
        }
    }
    if valid == 0 {
        None
    } else {
        builder.build().ok()
    }
}

fn cluster_key(path: &str) -> String {
    let parts: Vec<&str> = path.split('/').collect();
    if parts.first() == Some(&"crates") && parts.len() >= 2 {
        format!("crates/{}", parts[1])
    } else if parts.first() == Some(&"apps") && parts.len() >= 2 {
        format!("apps/{}", parts[1])
    } else if parts.first() == Some(&"src") {
        "src".to_string()
    } else if parts.len() >= 2 {
        parts[0].to_string()
    } else {
        "root".to_string()
    }
}

fn slugify(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect::<String>()
        .trim_matches('-')
        .replace("--", "-")
}

fn humanize_cluster(value: &str) -> String {
    value
        .split(['/', '-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn loads_and_validates_explicit_wiki_steering_config() {
        let temp = tempfile::tempdir().unwrap();
        fs::create_dir_all(temp.path().join(".opensui")).unwrap();
        fs::write(
            temp.path().join(".opensui/wiki.json"),
            r#"{
              "version": 1,
              "effort": "medium",
              "repo_notes": ["Rust control plane"],
              "pages": [{
                "key": "architecture-overview",
                "title": "Architecture Overview",
                "purpose": "Explain planes",
                "parent": null,
                "paths": ["crates/**"]
              }],
              "exclude": ["target/**"]
            }"#,
        )
        .unwrap();
        let config = WikiSteeringConfig::load(temp.path()).unwrap().unwrap();
        assert_eq!(config.pages.len(), 1);
        let plans = WikiPlanner::plan(Some(&config), &[]).unwrap();
        assert_eq!(plans[0].page_key, "architecture-overview");
    }

    #[test]
    fn auto_clusters_crate_modules_without_llm() {
        let files = vec![
            FileInventory {
                path: "crates/opensui-db/src/lib.rs".into(),
                language: Some("rust".into()),
                size_bytes: 1,
                content_hash: "a".into(),
                is_generated: false,
                is_vendored: false,
                is_binary: false,
                package_path: None,
            },
            FileInventory {
                path: "crates/opensui-db/src/pool.rs".into(),
                language: Some("rust".into()),
                size_bytes: 1,
                content_hash: "b".into(),
                is_generated: false,
                is_vendored: false,
                is_binary: false,
                package_path: None,
            },
        ];
        let plans = WikiPlanner::plan(None, &files).unwrap();
        assert!(plans
            .iter()
            .any(|p| p.page_key == "module-crates-opensui-db"));
    }
}

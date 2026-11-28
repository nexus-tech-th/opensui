use std::collections::HashMap;
use std::path::{Path, PathBuf};

use regex::Regex;
use std::sync::OnceLock;
use walkdir::WalkDir;

use crate::error::IndexResult;
use crate::types::{Recipe, RecipeKind};

/// Automatic build/test/lint recipe detector. `.opensui/environment.yaml` is the highest-priority
/// user-curated source; all unverified commands remain candidates with explicit confidence.
#[derive(Debug, Default, Clone, Copy)]
pub struct RecipeDetector;

impl RecipeDetector {
    pub fn new() -> Self {
        Self
    }

    pub fn detect(&self, root: impl AsRef<Path>) -> IndexResult<Vec<Recipe>> {
        let root = root.as_ref();
        let mut recipes = Vec::new();
        recipes.extend(detect_environment_yaml(root)?);
        recipes.extend(detect_cargo(root)?);
        recipes.extend(detect_package_json(root)?);
        recipes.extend(detect_gradle(root)?);
        recipes.extend(detect_xcode(root)?);
        recipes.extend(detect_make_or_just(root)?);
        recipes.extend(detect_ci_workflows(root)?);
        Ok(dedupe_and_sort(recipes))
    }
}

fn detect_environment_yaml(root: &Path) -> IndexResult<Vec<Recipe>> {
    let path = root.join(".opensui/environment.yaml");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path)?;
    let yaml: serde_yaml::Value = serde_yaml::from_str(&text)?;
    let mut commands = Vec::new();
    collect_environment_commands(&yaml, &mut commands);
    Ok(commands
        .into_iter()
        .map(|(kind, label, command)| Recipe {
            kind,
            label: format!("environment:{label}"),
            command,
            working_dir: ".".to_string(),
            source_file: ".opensui/environment.yaml".to_string(),
            confidence: 0.98,
            required: true,
        })
        .collect())
}

fn collect_environment_commands(
    value: &serde_yaml::Value,
    out: &mut Vec<(RecipeKind, String, String)>,
) {
    match value {
        serde_yaml::Value::Mapping(map) => {
            for (key, child) in map {
                let Some(key) = key.as_str().map(str::to_ascii_lowercase) else {
                    continue;
                };
                let kind = match key.as_str() {
                    "initialize" => Some(RecipeKind::Initialize),
                    "maintenance" => Some(RecipeKind::Maintenance),
                    "knowledge" => Some(RecipeKind::Knowledge),
                    _ => None,
                };
                if let Some(kind) = kind {
                    extract_command_values(child, kind, &key, out);
                }
                collect_environment_commands(child, out);
            }
        }
        serde_yaml::Value::Sequence(items) => {
            for item in items {
                collect_environment_commands(item, out);
            }
        }
        _ => {}
    }
}

fn extract_command_values(
    value: &serde_yaml::Value,
    kind: RecipeKind,
    label: &str,
    out: &mut Vec<(RecipeKind, String, String)>,
) {
    match value {
        serde_yaml::Value::String(command) => {
            let command = command.trim();
            if !command.is_empty() {
                out.push((kind, label.to_string(), command.to_string()));
            }
        }
        serde_yaml::Value::Sequence(items) => {
            for (idx, item) in items.iter().enumerate() {
                extract_command_values(item, kind, &format!("{label}[{idx}]"), out);
            }
        }
        serde_yaml::Value::Mapping(map) => {
            let yaml_string = |key: &str| serde_yaml::Value::String(key.to_string());
            let entry_label = map
                .get(yaml_string("name"))
                .and_then(serde_yaml::Value::as_str)
                .unwrap_or(label);
            let mut found_explicit_command = false;
            for command_key in ["command", "run", "shell", "script"] {
                if let Some(child) = map.get(yaml_string(command_key)) {
                    found_explicit_command = true;
                    extract_command_values(child, kind, entry_label, out);
                }
            }
            for child_key in ["steps", "commands"] {
                if let Some(child) = map.get(yaml_string(child_key)) {
                    found_explicit_command = true;
                    extract_command_values(child, kind, entry_label, out);
                }
            }

            // Blueprint knowledge sections are commonly arbitrary key -> command maps:
            // knowledge:
            //   build: cargo build --workspace
            //   unit_test: cargo test --workspace
            if !found_explicit_command {
                for (key, child) in map {
                    let Some(key) = key.as_str() else {
                        continue;
                    };
                    if matches!(
                        key,
                        "name" | "description" | "when" | "working_dir" | "env" | "capabilities"
                    ) {
                        continue;
                    }
                    if matches!(
                        child,
                        serde_yaml::Value::String(_)
                            | serde_yaml::Value::Sequence(_)
                            | serde_yaml::Value::Mapping(_)
                    ) {
                        extract_command_values(child, kind, &format!("{label}.{key}"), out);
                    }
                }
            }
        }
        _ => {}
    }
}

fn detect_cargo(root: &Path) -> IndexResult<Vec<Recipe>> {
    let path = root.join("Cargo.toml");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path)?;
    let workspace = text.contains("[workspace]");
    let scope = if workspace { " --workspace" } else { "" };
    Ok(vec![
        recipe(
            RecipeKind::Typecheck,
            "cargo check",
            format!("cargo check{scope}"),
            "Cargo.toml",
            0.84,
            true,
        ),
        recipe(
            RecipeKind::Build,
            "cargo build",
            format!("cargo build{scope}"),
            "Cargo.toml",
            0.78,
            false,
        ),
        recipe(
            RecipeKind::Test,
            "cargo test",
            format!("cargo test{scope}"),
            "Cargo.toml",
            0.86,
            true,
        ),
        recipe(
            RecipeKind::Lint,
            "cargo clippy",
            format!("cargo clippy{scope} --all-targets -- -D warnings"),
            "Cargo.toml",
            0.82,
            true,
        ),
    ])
}

fn detect_package_json(root: &Path) -> IndexResult<Vec<Recipe>> {
    let path = root.join("package.json");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let json: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let scripts = json
        .get("scripts")
        .and_then(serde_json::Value::as_object)
        .cloned()
        .unwrap_or_default();
    let runner = detect_node_runner(root, &json);
    let mut out = Vec::new();
    for (name, _) in scripts {
        let kind = match name.as_str() {
            "build" => RecipeKind::Build,
            "test" | "test:unit" => RecipeKind::Test,
            "lint" => RecipeKind::Lint,
            "typecheck" | "type-check" | "check" => RecipeKind::Typecheck,
            "dev" | "start" => RecipeKind::RunDev,
            "e2e" | "test:e2e" => RecipeKind::E2e,
            _ => continue,
        };
        let command = if runner == "npm" && name == "test" {
            "npm test".to_string()
        } else {
            format!("{runner} run {name}")
        };
        out.push(recipe(
            kind,
            format!("package.json:{name}"),
            command,
            "package.json",
            0.78,
            matches!(
                kind,
                RecipeKind::Test | RecipeKind::Lint | RecipeKind::Typecheck
            ),
        ));
    }
    Ok(out)
}

fn detect_node_runner(root: &Path, json: &serde_json::Value) -> &'static str {
    if let Some(package_manager) = json.get("packageManager").and_then(|v| v.as_str()) {
        if package_manager.starts_with("pnpm") {
            return "pnpm";
        }
        if package_manager.starts_with("yarn") {
            return "yarn";
        }
        if package_manager.starts_with("bun") {
            return "bun";
        }
    }
    if root.join("pnpm-lock.yaml").is_file() {
        "pnpm"
    } else if root.join("yarn.lock").is_file() {
        "yarn"
    } else if root.join("bun.lockb").is_file() || root.join("bun.lock").is_file() {
        "bun"
    } else {
        "npm"
    }
}

fn detect_gradle(root: &Path) -> IndexResult<Vec<Recipe>> {
    let wrapper = root.join("gradlew");
    let has_gradle = wrapper.is_file()
        || root.join("build.gradle").is_file()
        || root.join("build.gradle.kts").is_file()
        || root.join("settings.gradle").is_file()
        || root.join("settings.gradle.kts").is_file();
    if !has_gradle {
        return Ok(Vec::new());
    }
    let command_prefix = if wrapper.is_file() {
        "./gradlew"
    } else {
        "gradle"
    };
    let mut build_text = String::new();
    for file in [
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle",
        "settings.gradle.kts",
    ] {
        if let Ok(text) = std::fs::read_to_string(root.join(file)) {
            build_text.push_str(&text);
        }
    }
    let android = build_text.contains("com.android")
        || root.join("app/build.gradle").is_file()
        || root.join("app/build.gradle.kts").is_file();
    let mut out = vec![
        recipe(
            RecipeKind::Build,
            "gradle build",
            format!("{command_prefix} build"),
            "build.gradle",
            0.72,
            false,
        ),
        recipe(
            RecipeKind::Test,
            "gradle test",
            format!("{command_prefix} test"),
            "build.gradle",
            0.76,
            true,
        ),
        recipe(
            RecipeKind::Lint,
            "gradle lint",
            format!("{command_prefix} lint"),
            "build.gradle",
            0.64,
            false,
        ),
    ];
    if android {
        out.push(recipe(
            RecipeKind::Build,
            "android compile debug kotlin",
            format!("{command_prefix} :app:compileDebugKotlin"),
            "build.gradle",
            0.78,
            false,
        ));
        out.push(recipe(
            RecipeKind::Android,
            "android assemble debug",
            format!("{command_prefix} :app:assembleDebug"),
            "build.gradle",
            0.76,
            false,
        ));
        out.push(recipe(
            RecipeKind::Test,
            "android unit tests",
            format!("{command_prefix} :app:testDebugUnitTest"),
            "build.gradle",
            0.8,
            true,
        ));
    }
    Ok(out)
}

fn detect_xcode(root: &Path) -> IndexResult<Vec<Recipe>> {
    let mut projects = Vec::new();
    for entry in WalkDir::new(root)
        .min_depth(1)
        .max_depth(3)
        .follow_links(false)
    {
        let entry = entry?;
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if name.ends_with(".xcworkspace") || name.ends_with(".xcodeproj") {
            projects.push(path.to_path_buf());
        }
    }
    projects.sort();
    projects.dedup();
    let Some(project) = projects.first() else {
        return Ok(Vec::new());
    };
    let scheme = project
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("App")
        .to_string();
    let source = project
        .strip_prefix(root)
        .unwrap_or(project)
        .to_string_lossy()
        .replace('\\', "/");
    Ok(vec![recipe(
        RecipeKind::Ios,
        "xcodebuild test",
        format!("xcodebuild -scheme '{scheme}' test"),
        &source,
        0.58,
        false,
    )])
}

fn detect_make_or_just(root: &Path) -> IndexResult<Vec<Recipe>> {
    let mut out = Vec::new();
    for (file, tool) in [
        ("Makefile", "make"),
        ("makefile", "make"),
        ("justfile", "just"),
        ("Justfile", "just"),
    ] {
        let path = root.join(file);
        if !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path)?;
        for captures in make_target_regex().captures_iter(&text) {
            let target = captures.get(1).expect("target").as_str();
            let kind = match target {
                "build" => RecipeKind::Build,
                "test" | "tests" => RecipeKind::Test,
                "lint" => RecipeKind::Lint,
                "check" | "typecheck" => RecipeKind::Typecheck,
                "verify" | "ci" => RecipeKind::Test,
                "dev" | "serve" => RecipeKind::RunDev,
                "e2e" => RecipeKind::E2e,
                _ => continue,
            };
            out.push(recipe(
                kind,
                format!("{tool}:{target}"),
                format!("{tool} {target}"),
                file,
                0.74,
                matches!(
                    kind,
                    RecipeKind::Test | RecipeKind::Lint | RecipeKind::Typecheck
                ),
            ));
        }
    }
    Ok(out)
}

fn detect_ci_workflows(root: &Path) -> IndexResult<Vec<Recipe>> {
    let workflows = root.join(".github/workflows");
    if !workflows.is_dir() {
        return Ok(Vec::new());
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(&workflows)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("yml" | "yaml")
            )
        })
        .collect();
    files.sort();
    let mut out = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file)?;
        let Ok(yaml) = serde_yaml::from_str::<serde_yaml::Value>(&text) else {
            continue;
        };
        let relative = file
            .strip_prefix(root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        if let Some(jobs) = yaml.get("jobs").and_then(|jobs| jobs.as_mapping()) {
            for (job_name, job) in jobs {
                let job_name = job_name.as_str().unwrap_or("job");
                if let Some(steps) = job.get("steps").and_then(|steps| steps.as_sequence()) {
                    for (step_idx, step) in steps.iter().enumerate() {
                        let Some(run) = step.get("run").and_then(|run| run.as_str()) else {
                            continue;
                        };
                        let command = run.trim();
                        if command.is_empty() {
                            continue;
                        }
                        let label = format!("ci:{job_name}[{step_idx}]");
                        out.push(recipe(
                            infer_recipe_kind(command),
                            label,
                            command.to_string(),
                            &relative,
                            0.68,
                            matches!(
                                infer_recipe_kind(command),
                                RecipeKind::Test | RecipeKind::Lint | RecipeKind::Typecheck
                            ),
                        ));
                    }
                }
            }
        }
    }
    Ok(out)
}

fn make_target_regex() -> &'static Regex {
    static TARGET_REGEX: OnceLock<Regex> = OnceLock::new();
    TARGET_REGEX
        .get_or_init(|| Regex::new(r"(?m)^([A-Za-z0-9_.-]+)\s*:(?:[^=]|$)").expect("target regex"))
}

fn infer_recipe_kind(command: &str) -> RecipeKind {
    let lower = command.to_lowercase();
    if lower.contains("clippy") || lower.contains("lint") || lower.contains("eslint") {
        RecipeKind::Lint
    } else if lower.contains("typecheck") || lower.contains("cargo check") || lower.contains("tsc")
    {
        RecipeKind::Typecheck
    } else if lower.contains("e2e") || lower.contains("playwright") {
        RecipeKind::E2e
    } else if lower.contains("test") || lower.contains("cargo nextest") {
        RecipeKind::Test
    } else if lower.contains("xcodebuild") {
        RecipeKind::Ios
    } else if lower.contains("gradlew") && lower.contains("android") {
        RecipeKind::Android
    } else {
        RecipeKind::Build
    }
}

fn recipe(
    kind: RecipeKind,
    label: impl Into<String>,
    command: impl Into<String>,
    source_file: &str,
    confidence: f64,
    required: bool,
) -> Recipe {
    Recipe {
        kind,
        label: label.into(),
        command: command.into(),
        working_dir: ".".to_string(),
        source_file: source_file.to_string(),
        confidence,
        required,
    }
}

fn dedupe_and_sort(recipes: Vec<Recipe>) -> Vec<Recipe> {
    let mut best: HashMap<(RecipeKind, String, String), Recipe> = HashMap::new();
    for recipe in recipes {
        let key = (
            recipe.kind,
            recipe.command.clone(),
            recipe.working_dir.clone(),
        );
        match best.get(&key) {
            Some(existing) if existing.confidence >= recipe.confidence => {}
            _ => {
                best.insert(key, recipe);
            }
        }
    }
    let mut out: Vec<_> = best.into_values().collect();
    out.sort_by(|a, b| {
        b.confidence
            .partial_cmp(&a.confidence)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.label.cmp(&b.label))
            .then_with(|| a.command.cmp(&b.command))
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn environment_yaml_has_highest_priority_and_ci_commands_are_detected() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join(".opensui")).unwrap();
        fs::create_dir_all(root.join(".github/workflows")).unwrap();
        fs::write(
            root.join(".opensui/environment.yaml"),
            "platforms:\n  linux:\n    initialize:\n      - name: Verify workspace\n        run: cargo test --workspace\n    knowledge:\n      build: cargo build --workspace\n      lint: cargo clippy --workspace --all-targets\n",
        )
        .unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]\nmembers=[]\n").unwrap();
        fs::write(
            root.join(".github/workflows/ci.yml"),
            "jobs:\n  rust:\n    steps:\n      - run: cargo test --all-features\n",
        )
        .unwrap();
        let recipes = RecipeDetector::new().detect(root).unwrap();
        assert_eq!(recipes[0].source_file, ".opensui/environment.yaml");
        assert!(recipes
            .iter()
            .any(|r| r.command == "cargo test --workspace"));
        assert!(recipes.iter().any(|r| {
            r.kind == RecipeKind::Knowledge
                && r.command == "cargo build --workspace"
                && r.label == "environment:knowledge.build"
        }));
        assert!(recipes
            .iter()
            .any(|r| r.source_file == ".github/workflows/ci.yml"));
        assert!(recipes.iter().any(|r| r.kind == RecipeKind::Lint));
    }

    #[test]
    fn detects_package_scripts_make_targets_and_gradle() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::write(root.join("package.json"), r#"{"packageManager":"pnpm@9","scripts":{"build":"vite build","test":"vitest","lint":"eslint ."}}"#).unwrap();
        fs::write(
            root.join("Makefile"),
            "test:\n\tcargo test\nlint:\n\tcargo clippy\n",
        )
        .unwrap();
        fs::write(root.join("gradlew"), "#!/bin/sh\n").unwrap();
        fs::write(
            root.join("build.gradle.kts"),
            "plugins { id(\"com.android.application\") }\n",
        )
        .unwrap();
        let recipes = RecipeDetector::new().detect(root).unwrap();
        assert!(recipes.iter().any(|r| r.command == "pnpm run build"));
        assert!(recipes.iter().any(|r| r.command == "make test"));
        assert!(recipes
            .iter()
            .any(|r| r.command.contains("compileDebugKotlin")));
        assert!(recipes
            .iter()
            .any(|r| r.command.contains("testDebugUnitTest")));
    }
}

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use chrono::Utc;
use opensui_vault::RedactionRegistry;
use regex::Regex;
use walkdir::WalkDir;

use crate::error::{KnowledgeError, KnowledgeResult};
use crate::redaction::ensure_no_secret_material;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryEntry {
    pub id: String,
    pub path: String,
    pub line_no: usize,
    pub entry_hash: String,
    pub body: String,
    pub provenance_source: Option<String>,
    pub added_at: Option<String>,
    pub raw_line: String,
}

impl MemoryEntry {
    pub fn normalized_body(&self) -> String {
        normalize_memory_body(&self.body)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryWriteResult {
    pub entry: MemoryEntry,
    /// Present when the write changed the drive and the drive's Git commit policy is enabled.
    pub commit_sha: Option<String>,
}

/// Git-backed Markdown memory drive compatible with the Agent Memory Repo layout.
/// `MEMORY.md` is the short entrypoint; detailed provenance-tagged bullets live under memory/**.
/// Accepted writes are committed with a deterministic local OpenSUI bot identity by default;
/// callers can opt out with `with_git_commits(false)` for purely local scratch drives.
#[derive(Debug, Clone)]
pub struct MemoryDrive {
    root: PathBuf,
    git_commits_enabled: bool,
}

impl MemoryDrive {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            git_commits_enabled: true,
        }
    }

    pub fn with_git_commits(mut self, enabled: bool) -> Self {
        self.git_commits_enabled = enabled;
        self
    }

    pub fn git_commits_enabled(&self) -> bool {
        self.git_commits_enabled
    }

    pub fn default_root() -> PathBuf {
        if let Ok(home) = std::env::var("HOME") {
            PathBuf::from(home).join(".opensui/cognition")
        } else if let Ok(home) = std::env::var("USERPROFILE") {
            PathBuf::from(home).join(".opensui/cognition")
        } else {
            PathBuf::from(".opensui/cognition")
        }
    }

    pub fn open_default() -> KnowledgeResult<Self> {
        let drive = Self::new(Self::default_root());
        drive.initialize()?;
        Ok(drive)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn initialize(&self) -> KnowledgeResult<()> {
        std::fs::create_dir_all(self.root.join("memory/repos"))?;
        std::fs::create_dir_all(self.root.join("memory/workflows"))?;
        std::fs::create_dir_all(self.root.join("directives/personal"))?;
        std::fs::create_dir_all(self.root.join("directives/org"))?;

        let entrypoint = self.root.join("MEMORY.md");
        if !entrypoint.exists() {
            std::fs::write(
                &entrypoint,
                "# Memory\n\n## Project indexes\n- Preferences: [[memory/preferences]]\n\n",
            )?;
        }
        let preferences = self.root.join("memory/preferences.md");
        if !preferences.exists() {
            std::fs::write(&preferences, "# Preferences\n\n")?;
        }
        self.ensure_git_repo()?;
        Ok(())
    }

    pub fn ensure_git_repo(&self) -> KnowledgeResult<()> {
        if self.root.join(".git").exists() {
            return Ok(());
        }
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["init", "--quiet"])
            .output()
            .map_err(|err| KnowledgeError::Git(format!("failed to execute git init: {err}")))?;
        if output.status.success() {
            Ok(())
        } else {
            Err(KnowledgeError::Git(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ))
        }
    }

    /// Append one short provenance-tagged bullet to a memory note. Secrets are rejected before write.
    /// This compatibility wrapper preserves the original return type; use `add_entry_result`
    /// when the caller needs the Git commit SHA created by the write.
    pub fn add_entry(
        &self,
        note_path: &str,
        body: &str,
        provenance_source: &str,
        redaction: &RedactionRegistry,
    ) -> KnowledgeResult<MemoryEntry> {
        Ok(self
            .add_entry_result(note_path, body, provenance_source, redaction)?
            .entry)
    }

    /// Append an accepted memory write and commit it when this drive's Git commit policy is enabled.
    /// Duplicate entries are idempotent and return `commit_sha: None` because no new Git object
    /// is needed. Commit messages are fixed OpenSUI strings and never contain memory content,
    /// paths, provenance ids, or secret material.
    pub fn add_entry_result(
        &self,
        note_path: &str,
        body: &str,
        provenance_source: &str,
        redaction: &RedactionRegistry,
    ) -> KnowledgeResult<MemoryWriteResult> {
        let (entry, changed) =
            self.add_entry_inner(note_path, body, provenance_source, redaction)?;
        let commit_sha = if changed && self.git_commits_enabled {
            self.commit_pending_write_for(note_path)?
        } else {
            None
        };
        Ok(MemoryWriteResult { entry, commit_sha })
    }

    fn add_entry_inner(
        &self,
        note_path: &str,
        body: &str,
        provenance_source: &str,
        redaction: &RedactionRegistry,
    ) -> KnowledgeResult<(MemoryEntry, bool)> {
        self.initialize()?;
        ensure_no_secret_material(body, redaction)?;
        ensure_no_secret_material(provenance_source, redaction)?;
        let clean_body = normalize_memory_body(body);
        if clean_body.is_empty() {
            return Err(KnowledgeError::Validation(
                "memory body must not be empty".to_string(),
            ));
        }

        let relative = normalize_note_path(note_path)?;
        let absolute = self.root.join(&relative);
        if let Some(parent) = absolute.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if !absolute.exists() {
            let title = relative
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("Memory")
                .replace(['-', '_'], " ");
            std::fs::write(&absolute, format!("# {title}\n\n"))?;
        }

        let existing = std::fs::read_to_string(&absolute)?;
        let normalized = normalize_memory_body(&clean_body);
        for entry in parse_memory_markdown(&relative.to_string_lossy(), &existing) {
            if entry.normalized_body() == normalized {
                return Ok((entry, false));
            }
        }

        let date = Utc::now().format("%Y-%m-%d");
        let line = format!(
            "- {} [source: {}; added: {}]\n",
            clean_body,
            provenance_source.trim(),
            date
        );
        let mut updated = existing;
        if !updated.ends_with('\n') {
            updated.push('\n');
        }
        updated.push_str(&line);
        std::fs::write(&absolute, &updated)?;
        let line_no = updated.lines().count();
        let mut parsed = parse_memory_markdown(&relative.to_string_lossy(), &updated)
            .into_iter()
            .find(|entry| entry.line_no == line_no)
            .ok_or_else(|| {
                KnowledgeError::Validation("failed to parse inserted memory entry".into())
            })?;
        parsed.raw_line = line.trim_end().to_string();
        Ok((parsed, true))
    }

    pub fn load_entries(&self) -> KnowledgeResult<Vec<MemoryEntry>> {
        self.initialize()?;
        let mut files = Vec::new();
        let entrypoint = self.root.join("MEMORY.md");
        if entrypoint.is_file() {
            files.push(entrypoint);
        }
        let memory_dir = self.root.join("memory");
        if memory_dir.is_dir() {
            for entry in WalkDir::new(&memory_dir).follow_links(false) {
                let entry = entry?;
                if entry.file_type().is_file()
                    && entry.path().extension().and_then(|ext| ext.to_str()) == Some("md")
                {
                    files.push(entry.path().to_path_buf());
                }
            }
        }
        files.sort();
        files.dedup();

        let mut entries = Vec::new();
        for file in files {
            let relative = file
                .strip_prefix(&self.root)
                .map_err(|_| KnowledgeError::InvalidPath(file.display().to_string()))?
                .to_string_lossy()
                .replace('\\', "/");
            let text = std::fs::read_to_string(&file)?;
            entries.extend(parse_memory_markdown(&relative, &text));
        }
        entries.sort_by(|a, b| (&a.path, a.line_no).cmp(&(&b.path, b.line_no)));
        Ok(entries)
    }

    pub fn read_note(&self, note_path: &str) -> KnowledgeResult<String> {
        let relative = normalize_note_path(note_path)?;
        Ok(std::fs::read_to_string(self.root.join(relative))?)
    }

    pub fn write_note(&self, note_path: &str, content: &str) -> KnowledgeResult<()> {
        let changed = self.write_note_inner(note_path, content)?;
        if changed && self.git_commits_enabled {
            self.commit_pending_write_for(note_path)?;
        }
        Ok(())
    }

    pub(crate) fn write_note_inner(&self, note_path: &str, content: &str) -> KnowledgeResult<bool> {
        let relative = normalize_note_path(note_path)?;
        let absolute = self.root.join(&relative);
        if let Some(parent) = absolute.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let unchanged = absolute
            .is_file()
            .then(|| std::fs::read_to_string(&absolute).ok())
            .flatten()
            .map(|existing| existing == content)
            .unwrap_or(false);
        if unchanged {
            return Ok(false);
        }
        std::fs::write(absolute, content)?;
        Ok(true)
    }

    /// Remove exact line numbers from a note while preserving all surrounding prose and ordering.
    pub fn remove_lines(&self, note_path: &str, line_numbers: &[usize]) -> KnowledgeResult<usize> {
        let removed = self.remove_lines_inner(note_path, line_numbers)?;
        if removed > 0 && self.git_commits_enabled {
            self.commit_pending_write_for(note_path)?;
        }
        Ok(removed)
    }

    pub(crate) fn remove_lines_inner(
        &self,
        note_path: &str,
        line_numbers: &[usize],
    ) -> KnowledgeResult<usize> {
        let relative = normalize_note_path(note_path)?;
        let absolute = self.root.join(&relative);
        let text = std::fs::read_to_string(&absolute)?;
        let remove: std::collections::HashSet<usize> = line_numbers.iter().copied().collect();
        let mut removed = 0usize;
        let mut out = String::with_capacity(text.len());
        for (idx, line) in text.split_inclusive('\n').enumerate() {
            if remove.contains(&(idx + 1)) {
                removed += 1;
            } else {
                out.push_str(line);
            }
        }
        std::fs::write(&absolute, out)?;
        Ok(removed)
    }

    /// Commit any pending memory-drive changes with a fixed secret-free message. Returns `None`
    /// when the index is already clean. The author and committer are deterministic local OpenSUI
    /// bot identities independent of the host user's Git configuration.
    pub fn commit_pending(&self) -> KnowledgeResult<Option<String>> {
        self.commit_pending_fixed("memory: update cognition entries", &[])
    }

    pub(crate) fn commit_pending_write_for(
        &self,
        note_path: &str,
    ) -> KnowledgeResult<Option<String>> {
        let path = normalize_note_path(note_path)?
            .to_string_lossy()
            .replace('\\', "/");
        self.commit_pending_fixed("memory: update cognition entries", &[path])
    }

    pub(crate) fn commit_pending_consolidation_for(
        &self,
        note_paths: &[String],
    ) -> KnowledgeResult<Option<String>> {
        self.commit_pending_fixed("memory: consolidate cognition entries", note_paths)
    }

    fn commit_pending_fixed(
        &self,
        message: &'static str,
        expected_paths: &[String],
    ) -> KnowledgeResult<Option<String>> {
        self.initialize()?;
        let mut expected: Vec<String> = expected_paths.to_vec();
        expected.sort();
        expected.dedup();
        for path in &expected {
            normalize_note_path(path)?;
        }
        for baseline in ["MEMORY.md", "memory/preferences.md"] {
            if self.root.join(baseline).is_file()
                && !self
                    .run_git(["ls-files", "--error-unmatch", baseline])
                    .map(|output| output.status.success())
                    .unwrap_or(false)
                && !expected.iter().any(|path| path == baseline)
            {
                expected.push(baseline.to_string());
            }
        }
        expected.sort();
        expected.dedup();

        let already_staged = self.run_git(["diff", "--cached", "--name-only", "-z"])?;
        if !already_staged.status.success() {
            return Err(git_failure("diff", already_staged.status.code()));
        }
        let staged_text = String::from_utf8_lossy(&already_staged.stdout);
        let pre_staged: Vec<&str> = staged_text
            .split('\0')
            .filter(|path| !path.is_empty())
            .collect();
        if pre_staged
            .iter()
            .any(|path| !expected.iter().any(|expected| expected == path))
        {
            return Err(KnowledgeError::Git(
                "refusing memory commit because unrelated paths are already staged".to_string(),
            ));
        }

        let registry = RedactionRegistry::new();
        for relative in &expected {
            let absolute = self.root.join(relative);
            if absolute.is_file() {
                ensure_no_secret_material(&std::fs::read_to_string(&absolute)?, &registry)?;
            }
        }

        let mut add_args = vec!["add", "--"];
        add_args.extend(expected.iter().map(String::as_str));
        let add = self.run_git(add_args)?;
        if !add.status.success() {
            return Err(git_failure("add", add.status.code()));
        }

        let names = self.run_git(["diff", "--cached", "--name-only", "-z"])?;
        if !names.status.success() {
            return Err(git_failure("diff", names.status.code()));
        }
        let names_text = String::from_utf8_lossy(&names.stdout);
        let mut staged: Vec<String> = names_text
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(str::to_string)
            .collect();
        staged.sort();
        if staged != expected {
            return Err(KnowledgeError::Git(format!(
                "refusing memory commit because staged paths differ from expected memory notes (staged: {})",
                staged.join(", ")
            )));
        }

        let diff = self.run_git(["diff", "--cached", "--quiet"])?;
        match diff.status.code() {
            Some(0) => return Ok(None),
            Some(1) => {}
            code => return Err(git_failure("diff", code)),
        }
        let commit = self.run_git(["commit", "--no-gpg-sign", "-m", message])?;
        if !commit.status.success() {
            return Err(git_failure("commit", commit.status.code()));
        }
        let rev = self.run_git(["rev-parse", "HEAD"])?;
        if !rev.status.success() {
            return Err(git_failure("rev-parse", rev.status.code()));
        }
        let sha = String::from_utf8_lossy(&rev.stdout).trim().to_string();
        if sha.is_empty() {
            Err(KnowledgeError::Git(
                "git rev-parse returned an empty commit sha".to_string(),
            ))
        } else {
            Ok(Some(sha))
        }
    }

    fn run_git<I, S>(&self, args: I) -> KnowledgeResult<std::process::Output>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<std::ffi::OsStr>,
    {
        Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(args)
            .env("GIT_AUTHOR_NAME", "OpenSUI Cognition Bot")
            .env("GIT_AUTHOR_EMAIL", "opensui-cognition@localhost")
            .env("GIT_COMMITTER_NAME", "OpenSUI Cognition Bot")
            .env("GIT_COMMITTER_EMAIL", "opensui-cognition@localhost")
            .output()
            .map_err(|err| KnowledgeError::Git(format!("failed to execute git: {err}")))
    }

    pub fn git_status_short(&self) -> KnowledgeResult<String> {
        self.initialize()?;
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["status", "--short"])
            .output()
            .map_err(|err| KnowledgeError::Git(format!("failed to execute git status: {err}")))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).to_string())
        } else {
            Err(KnowledgeError::Git(
                String::from_utf8_lossy(&output.stderr).trim().to_string(),
            ))
        }
    }
}

fn git_failure(action: &str, code: Option<i32>) -> KnowledgeError {
    KnowledgeError::Git(format!(
        "git {action} failed with exit status {}",
        code.map(|code| code.to_string())
            .unwrap_or_else(|| "unknown".to_string())
    ))
}

pub fn parse_memory_markdown(path: &str, text: &str) -> Vec<MemoryEntry> {
    text.lines()
        .enumerate()
        .filter_map(|(idx, line)| parse_memory_line(path, idx + 1, line))
        .collect()
}

fn parse_memory_line(path: &str, line_no: usize, line: &str) -> Option<MemoryEntry> {
    let trimmed = line.trim_end();
    let bullet = trimmed.strip_prefix("- ")?.trim();
    if bullet.is_empty()
        || bullet.starts_with('[') && bullet.ends_with(']') && !bullet.contains("[source:")
    {
        return None;
    }
    // MEMORY.md index links are navigation, not reusable memory facts.
    if path == "MEMORY.md" && bullet.contains("[[") && bullet.ends_with("]]") {
        return None;
    }

    let (body, source, added) = split_provenance(bullet);
    let normalized = normalize_memory_body(&body);
    if normalized.is_empty() {
        return None;
    }
    let entry_hash = blake3::hash(normalized.as_bytes()).to_hex().to_string();
    Some(MemoryEntry {
        id: format!("mem_{entry_hash}"),
        path: path.to_string(),
        line_no,
        entry_hash,
        body,
        provenance_source: source,
        added_at: added,
        raw_line: trimmed.to_string(),
    })
}

fn split_provenance(bullet: &str) -> (String, Option<String>, Option<String>) {
    static PROVENANCE: OnceLock<Regex> = OnceLock::new();
    let regex = PROVENANCE.get_or_init(|| {
        Regex::new(r"\[source:\s*([^;\]]+?)\s*(?:;\s*added:\s*([^\]]+?)\s*)?\]\s*$").expect("regex")
    });
    if let Some(captures) = regex.captures(bullet) {
        let full = captures.get(0).expect("full match");
        let body = bullet[..full.start()].trim().to_string();
        let source = captures.get(1).map(|m| m.as_str().trim().to_string());
        let added = captures.get(2).map(|m| m.as_str().trim().to_string());
        (body, source, added)
    } else {
        (bullet.trim().to_string(), None, None)
    }
}

pub fn normalize_memory_body(body: &str) -> String {
    body.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

pub fn normalize_note_path(note_path: &str) -> KnowledgeResult<PathBuf> {
    let mut candidate = note_path.trim().replace('\\', "/");
    if candidate.is_empty() {
        return Err(KnowledgeError::InvalidPath("empty memory note path".into()));
    }
    if candidate == "MEMORY.md" || candidate.ends_with("/MEMORY.md") {
        return Ok(PathBuf::from("MEMORY.md"));
    }
    if candidate.starts_with("memory/") {
        // Already canonical.
    } else {
        candidate = format!("memory/{candidate}");
    }
    if !candidate.ends_with(".md") {
        candidate.push_str(".md");
    }
    let path = PathBuf::from(&candidate);
    if path.is_absolute() {
        return Err(KnowledgeError::InvalidPath(candidate));
    }
    for component in path.components() {
        if matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err(KnowledgeError::InvalidPath(candidate));
        }
    }
    Ok(path)
}

/// Group entries by note for deterministic rewrite/report operations.
pub fn entries_by_path(entries: &[MemoryEntry]) -> BTreeMap<String, Vec<MemoryEntry>> {
    let mut out: BTreeMap<String, Vec<MemoryEntry>> = BTreeMap::new();
    for entry in entries {
        out.entry(entry.path.clone())
            .or_default()
            .push(entry.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_provenance_bullets_and_rejects_vault_secrets() {
        let temp = tempfile::tempdir().expect("tempdir");
        let drive = MemoryDrive::new(temp.path());
        drive.initialize().expect("init");
        assert!(temp.path().join(".git").exists());

        let registry = RedactionRegistry::new();
        assert!(drive.load_entries().expect("initial entries").is_empty());
        let entry = drive
            .add_entry(
                "repos/example",
                "Use additive migrations only.",
                "thr_test",
                &registry,
            )
            .expect("entry");
        assert_eq!(entry.path, "memory/repos/example.md");
        assert!(entry.provenance_source.as_deref() == Some("thr_test"));
        let note = drive.read_note("repos/example").expect("note");
        assert!(note.contains("[source: thr_test; added:"));

        registry.register_secret("canary-secret-value");
        assert!(drive
            .add_entry(
                "repos/example",
                "never use canary-secret-value",
                "thr_test",
                &registry
            )
            .is_err());
    }

    #[test]
    fn prevents_memory_path_traversal() {
        assert!(normalize_note_path("../outside").is_err());
        assert_eq!(
            normalize_note_path("repos/example").unwrap(),
            PathBuf::from("memory/repos/example.md")
        );
    }
    #[test]
    fn unrelated_untracked_secret_is_never_staged_or_committed() {
        let tmp = tempfile::tempdir().unwrap();
        let drive = MemoryDrive::new(tmp.path());
        drive.initialize().unwrap();
        std::fs::write(tmp.path().join("unrelated.env"), "TOKEN=must-not-enter-git").unwrap();
        let registry = RedactionRegistry::new();
        drive
            .add_entry("memory/test.md", "safe lesson", "test", &registry)
            .unwrap();
        let status = drive.git_status_short().unwrap();
        assert!(status.contains("?? unrelated.env"));
        let head = Command::new("git")
            .arg("-C")
            .arg(tmp.path())
            .args(["show", "--name-only", "--format=", "HEAD"])
            .output()
            .unwrap();
        let committed = String::from_utf8_lossy(&head.stdout);
        assert!(committed.contains("memory/test.md"));
        assert!(!committed.contains("unrelated.env"));
    }
}

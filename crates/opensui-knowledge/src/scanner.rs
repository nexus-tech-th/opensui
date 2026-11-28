use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use walkdir::WalkDir;

use crate::directive::{parse_skill_markdown, DirectiveDocument};
use crate::error::KnowledgeResult;

/// Cross-vendor scan roots in descending precedence. `.agents` is the canonical OpenSUI location;
/// the others are compatibility inputs only. Equal content hashes dedupe, different content never merges.
pub const SKILL_SCAN_ROOTS: [(&str, u8); 10] = [
    (".agents/skills", 0),
    (".devin/skills", 10),
    (".github/skills", 20),
    (".claude/skills", 30),
    (".cognition/skills", 40),
    (".windsurf/skills", 50),
    (".cursor/skills", 60),
    (".codex/skills", 70),
    (".codeium/skills", 80),
    (".kiro/skills", 90),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanOccurrenceState {
    Canonical,
    Duplicate,
    ConflictCanonical,
    ConflictShadowed,
}

impl ScanOccurrenceState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Canonical => "NONE",
            Self::Duplicate => "DUPLICATE",
            Self::ConflictCanonical => "CONFLICT_CANONICAL",
            Self::ConflictShadowed => "CONFLICT_SHADOWED",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScannedDirective {
    pub document: DirectiveDocument,
    pub source_path: PathBuf,
    pub vendor_root: String,
    pub priority: u8,
    pub state: ScanOccurrenceState,
    pub canonical_source_path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectiveConflict {
    pub name: String,
    pub canonical_source_path: PathBuf,
    pub canonical_content_hash: String,
    pub conflicting_sources: Vec<ConflictingDirectiveSource>,
    pub resolution_policy: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictingDirectiveSource {
    pub source_path: PathBuf,
    pub content_hash: String,
    pub vendor_root: String,
    pub priority: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillScanError {
    pub source_path: PathBuf,
    pub message: String,
}

#[derive(Debug, Default, Clone)]
pub struct SkillScanReport {
    pub directives: Vec<ScannedDirective>,
    pub conflicts: Vec<DirectiveConflict>,
    pub errors: Vec<SkillScanError>,
    pub duplicate_count: usize,
}

impl SkillScanReport {
    pub fn canonical_directives(&self) -> impl Iterator<Item = &ScannedDirective> {
        self.directives.iter().filter(|directive| {
            matches!(
                directive.state,
                ScanOccurrenceState::Canonical | ScanOccurrenceState::ConflictCanonical
            )
        })
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SkillScanner;

impl SkillScanner {
    pub fn new() -> Self {
        Self
    }

    /// Scan all ten vendor-compatible skill roots under `root` in deterministic precedence order.
    pub fn scan(&self, root: impl AsRef<Path>) -> KnowledgeResult<SkillScanReport> {
        let root = root.as_ref();
        let mut occurrences = Vec::new();
        let mut errors = Vec::new();

        for (relative_root, priority) in SKILL_SCAN_ROOTS {
            let scan_root = root.join(relative_root);
            if !scan_root.is_dir() {
                continue;
            }
            let mut files = Vec::new();
            for entry in WalkDir::new(&scan_root).follow_links(false) {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(err) => {
                        errors.push(SkillScanError {
                            source_path: scan_root.clone(),
                            message: format!("walk error: {err}"),
                        });
                        continue;
                    }
                };
                if entry.file_type().is_file() && entry.file_name() == "SKILL.md" {
                    files.push(entry.path().to_path_buf());
                }
            }
            files.sort();

            for path in files {
                match std::fs::read_to_string(&path) {
                    Ok(text) => match parse_skill_markdown(&path.display().to_string(), &text) {
                        Ok(document) => occurrences.push(ScannedDirective {
                            document,
                            source_path: path.clone(),
                            vendor_root: relative_root.to_string(),
                            priority,
                            state: ScanOccurrenceState::Canonical,
                            canonical_source_path: None,
                        }),
                        Err(err) => errors.push(SkillScanError {
                            source_path: path,
                            message: err.to_string(),
                        }),
                    },
                    Err(err) => errors.push(SkillScanError {
                        source_path: path,
                        message: format!("read error: {err}"),
                    }),
                }
            }
        }

        Ok(resolve_precedence(occurrences, errors))
    }
}

fn resolve_precedence(
    mut occurrences: Vec<ScannedDirective>,
    errors: Vec<SkillScanError>,
) -> SkillScanReport {
    occurrences.sort_by(|a, b| {
        (&a.document.name, a.priority, &a.source_path).cmp(&(
            &b.document.name,
            b.priority,
            &b.source_path,
        ))
    });

    let mut by_name: BTreeMap<String, Vec<ScannedDirective>> = BTreeMap::new();
    for occurrence in occurrences {
        by_name
            .entry(occurrence.document.name.clone())
            .or_default()
            .push(occurrence);
    }

    let mut directives = Vec::new();
    let mut conflicts = Vec::new();
    let mut duplicate_count = 0usize;

    for (name, mut group) in by_name {
        group.sort_by(|a, b| (a.priority, &a.source_path).cmp(&(b.priority, &b.source_path)));
        let Some(canonical) = group.first().cloned() else {
            continue;
        };
        let canonical_path = canonical.source_path.clone();
        let mut conflicting_sources = Vec::new();

        for occurrence in &mut group {
            occurrence.canonical_source_path = Some(canonical_path.clone());
            if occurrence.source_path == canonical_path {
                occurrence.state = ScanOccurrenceState::Canonical;
                continue;
            }

            if occurrence.document.content_hash == canonical.document.content_hash {
                occurrence.state = ScanOccurrenceState::Duplicate;
                duplicate_count += 1;
            } else {
                occurrence.state = ScanOccurrenceState::ConflictShadowed;
                conflicting_sources.push(ConflictingDirectiveSource {
                    source_path: occurrence.source_path.clone(),
                    content_hash: occurrence.document.content_hash.clone(),
                    vendor_root: occurrence.vendor_root.clone(),
                    priority: occurrence.priority,
                });
            }
        }

        if !conflicting_sources.is_empty() {
            if let Some(first) = group.first_mut() {
                first.state = ScanOccurrenceState::ConflictCanonical;
            }
            conflicts.push(DirectiveConflict {
                name,
                canonical_source_path: canonical.source_path.clone(),
                canonical_content_hash: canonical.document.content_hash.clone(),
                conflicting_sources,
                resolution_policy: "HIGHEST_PRIORITY_SOURCE".to_string(),
            });
        }
        directives.extend(group);
    }

    directives.sort_by(|a, b| {
        (&a.document.name, a.priority, &a.source_path).cmp(&(
            &b.document.name,
            b.priority,
            &b.source_path,
        ))
    });
    conflicts.sort_by(|a, b| a.name.cmp(&b.name));

    SkillScanReport {
        directives,
        conflicts,
        errors,
        duplicate_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn skill(name: &str, body: &str) -> String {
        format!(
            "---\nname: {name}\ndescription: test skill\nopensui:\n  directive_kind: KNOWLEDGE\n---\n\n{body}\n"
        )
    }

    #[test]
    fn dedupes_identical_hashes_and_marks_conflicting_content_explicitly() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path();
        let agents = root.join(".agents/skills/review");
        let claude_same = root.join(".claude/skills/review");
        let codex_conflict = root.join(".codex/skills/review");
        fs::create_dir_all(&agents).unwrap();
        fs::create_dir_all(&claude_same).unwrap();
        fs::create_dir_all(&codex_conflict).unwrap();
        let canonical = skill("review", "canonical body");
        fs::write(agents.join("SKILL.md"), &canonical).unwrap();
        fs::write(claude_same.join("SKILL.md"), &canonical).unwrap();
        fs::write(
            codex_conflict.join("SKILL.md"),
            skill("review", "different body"),
        )
        .unwrap();

        let report = SkillScanner::new().scan(root).expect("scan");
        assert_eq!(report.duplicate_count, 1);
        assert_eq!(report.conflicts.len(), 1);
        assert_eq!(report.conflicts[0].name, "review");
        assert!(report.conflicts[0]
            .canonical_source_path
            .ends_with(".agents/skills/review/SKILL.md"));
        assert_eq!(report.conflicts[0].conflicting_sources.len(), 1);
        assert!(report
            .directives
            .iter()
            .any(|d| d.state == ScanOccurrenceState::ConflictShadowed));
        assert_eq!(report.canonical_directives().count(), 1);
    }
}

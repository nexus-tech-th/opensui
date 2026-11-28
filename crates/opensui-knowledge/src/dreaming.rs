use std::collections::{BTreeMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use opensui_vault::RedactionRegistry;

use crate::error::KnowledgeResult;
use crate::memory::{MemoryDrive, MemoryEntry};

#[derive(Debug, Clone)]
pub struct DuplicateGroup {
    pub canonical_entry: MemoryEntry,
    pub duplicate_entries: Vec<MemoryEntry>,
    pub similarity: f64,
}

#[derive(Debug, Clone)]
pub struct DreamingReport {
    pub total_entries: usize,
    pub duplicate_groups: Vec<DuplicateGroup>,
    pub stale_entries: Vec<MemoryEntry>,
    pub removed_duplicate_count: usize,
    pub diff_report_md: String,
}

/// Deterministic nightly cognition maintenance (`COGNITION_MAINTENANCE`): dedupe overlapping
/// memory bullets, flag stale entries, and produce a reviewable Markdown diff report.
pub struct DreamingConsolidator {
    similarity_threshold: f64,
    stale_after_days: i64,
}

impl Default for DreamingConsolidator {
    fn default() -> Self {
        Self {
            similarity_threshold: 0.86,
            stale_after_days: 90,
        }
    }
}

impl DreamingConsolidator {
    pub fn new(similarity_threshold: f64, stale_after_days: i64) -> Self {
        Self {
            similarity_threshold: similarity_threshold.clamp(0.5, 1.0),
            stale_after_days,
        }
    }

    pub fn analyze(&self, entries: &[MemoryEntry]) -> DreamingReport {
        let duplicate_groups = find_duplicate_groups(entries, self.similarity_threshold);
        let stale_entries = entries
            .iter()
            .filter(|entry| is_stale(entry, self.stale_after_days))
            .cloned()
            .collect::<Vec<_>>();
        let removed_duplicate_count = duplicate_groups
            .iter()
            .map(|group| group.duplicate_entries.len())
            .sum();
        let diff_report_md =
            render_diff_report(&duplicate_groups, &stale_entries, removed_duplicate_count);
        DreamingReport {
            total_entries: entries.len(),
            duplicate_groups,
            stale_entries,
            removed_duplicate_count,
            diff_report_md,
        }
    }

    /// Consolidate the drive on disk. Duplicates are removed; stale entries are retained but
    /// explicitly flagged in the report so a human or org policy can deprecate them reviewably.
    pub fn consolidate_drive(
        &self,
        drive: &MemoryDrive,
        _redaction: &RedactionRegistry,
    ) -> KnowledgeResult<DreamingReport> {
        let entries = drive.load_entries()?;
        let report = self.analyze(&entries);
        let mut removals: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut seen_lines = HashSet::new();
        for group in &report.duplicate_groups {
            for duplicate in &group.duplicate_entries {
                if seen_lines.insert((duplicate.path.clone(), duplicate.line_no)) {
                    removals
                        .entry(duplicate.path.clone())
                        .or_default()
                        .push(duplicate.line_no);
                }
            }
        }
        for (path, lines) in removals {
            drive.remove_lines(&path, &lines)?;
        }
        Ok(report)
    }
}

fn find_duplicate_groups(entries: &[MemoryEntry], threshold: f64) -> Vec<DuplicateGroup> {
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| (&a.path, a.line_no).cmp(&(&b.path, b.line_no)));
    let mut consumed = HashSet::new();
    let mut groups = Vec::new();

    for (idx, candidate) in sorted.iter().enumerate() {
        let key = (candidate.path.clone(), candidate.line_no);
        if consumed.contains(&key) {
            continue;
        }
        let mut duplicates = Vec::new();
        let mut max_similarity: f64 = 1.0;
        for other in sorted.iter().skip(idx + 1) {
            let other_key = (other.path.clone(), other.line_no);
            if consumed.contains(&other_key) {
                continue;
            }
            let similarity =
                memory_similarity(&candidate.normalized_body(), &other.normalized_body());
            if similarity >= threshold {
                max_similarity = max_similarity.max(similarity);
                consumed.insert(other_key);
                duplicates.push(other.clone());
            }
        }
        if !duplicates.is_empty() {
            groups.push(DuplicateGroup {
                canonical_entry: candidate.clone(),
                duplicate_entries: duplicates,
                similarity: max_similarity,
            });
        }
    }
    groups
}

fn memory_similarity(a: &str, b: &str) -> f64 {
    if a == b {
        return 1.0;
    }
    let a_tokens = token_set(a);
    let b_tokens = token_set(b);
    if a_tokens.is_empty() || b_tokens.is_empty() {
        return 0.0;
    }
    let intersection = a_tokens.intersection(&b_tokens).count() as f64;
    let union = a_tokens.union(&b_tokens).count() as f64;
    intersection / union
}

fn token_set(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(|part| part.to_lowercase())
        .collect()
}

fn is_stale(entry: &MemoryEntry, stale_after_days: i64) -> bool {
    let Some(added) = entry.added_at.as_deref() else {
        return false;
    };
    let added_dt = NaiveDate::parse_from_str(added, "%Y-%m-%d")
        .map(|date| {
            date.and_hms_opt(0, 0, 0)
                .map(|dt| DateTime::<Utc>::from_naive_utc_and_offset(dt, Utc))
        })
        .ok()
        .flatten()
        .or_else(|| {
            DateTime::parse_from_rfc3339(added)
                .map(|dt| dt.with_timezone(&Utc))
                .ok()
        });
    let Some(added_dt) = added_dt else {
        return false;
    };
    (Utc::now() - added_dt).num_days() >= stale_after_days
}

fn render_diff_report(
    duplicate_groups: &[DuplicateGroup],
    stale_entries: &[MemoryEntry],
    removed_duplicate_count: usize,
) -> String {
    let mut out = String::from("# Dreaming Consolidation Report\n\n");
    out.push_str(&format!(
        "- duplicate bullets removed: {removed_duplicate_count}\n"
    ));
    out.push_str(&format!(
        "- stale bullets flagged: {}\n\n",
        stale_entries.len()
    ));

    if duplicate_groups.is_empty() && stale_entries.is_empty() {
        out.push_str("No consolidation changes required.\n");
        return out;
    }

    out.push_str("```diff\n");
    for group in duplicate_groups {
        out.push_str(&format!(
            "  canonical: {}:{} {}\n",
            group.canonical_entry.path, group.canonical_entry.line_no, group.canonical_entry.body
        ));
        for duplicate in &group.duplicate_entries {
            out.push_str(&format!(
                "- duplicate: {}:{} {}\n",
                duplicate.path, duplicate.line_no, duplicate.body
            ));
        }
    }
    for stale in stale_entries {
        out.push_str(&format!(
            "! stale: {}:{} {}\n",
            stale.path, stale.line_no, stale.body
        ));
    }
    out.push_str("```\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupes_overlapping_bullets_and_reports_stale_entries() {
        let temp = tempfile::tempdir().expect("tempdir");
        let drive = MemoryDrive::new(temp.path());
        drive.initialize().unwrap();
        drive.write_note(
            "repos/example",
            "# Example\n\n- Use additive migrations only. [source: thr_a; added: 2026-11-28]\n- Use additive migrations only. [source: thr_b; added: 2026-11-28]\n- Old lesson. [source: thr_old; added: 2020-01-01]\n",
        )
        .unwrap();
        let registry = RedactionRegistry::new();
        let report = DreamingConsolidator::default()
            .consolidate_drive(&drive, &registry)
            .unwrap();
        assert_eq!(report.removed_duplicate_count, 1);
        assert_eq!(report.stale_entries.len(), 1);
        assert!(report.diff_report_md.contains("- duplicate:"));
        assert!(report.diff_report_md.contains("! stale:"));
        let remaining = drive.load_entries().unwrap();
        assert_eq!(
            remaining
                .iter()
                .filter(|e| e.body.contains("additive"))
                .count(),
            1
        );
    }

    #[test]
    fn entries_group_by_path() {
        let entries = crate::memory::parse_memory_markdown(
            "memory/a.md",
            "- One. [source: a; added: 2026-01-01]\n",
        );
        let grouped = crate::entries_by_path(&entries);
        assert_eq!(grouped.len(), 1);
    }
}

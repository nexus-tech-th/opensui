use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, NaiveDate, Utc};
use opensui_vault::RedactionRegistry;

use crate::error::KnowledgeResult;
use crate::memory::{MemoryDrive, MemoryEntry};

const MAX_NORMALIZED_BODY_CHARS: usize = 1024;
const MAX_BUCKET_SIZE: usize = 64;
const MAX_BUCKET_KEYS_PER_ENTRY: usize = 8;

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
    /// Git commit created for the consolidation when the memory drive commit policy is enabled.
    pub git_commit_sha: Option<String>,
    /// Number of bounded normalized-body/token fingerprint buckets used while deduplicating.
    pub bucket_count: usize,
    /// Number of candidate pair comparisons performed. The bucketing caps this linearly in input size.
    pub compared_pair_count: usize,
}

struct DuplicateScan {
    groups: Vec<DuplicateGroup>,
    bucket_count: usize,
    compared_pair_count: usize,
}

/// Deterministic nightly cognition maintenance (`COGNITION_MAINTENANCE`): dedupe overlapping
/// memory bullets, flag stale entries, and produce a reviewable Markdown diff report. Similarity
/// detection uses normalized-body/token hash buckets with hard bucket and body-size caps, so the
/// algorithm remains linear rather than quadratic on large memory drives.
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
        let duplicate_scan = find_duplicate_groups(entries, self.similarity_threshold);
        let stale_entries = entries
            .iter()
            .filter(|entry| is_stale(entry, self.stale_after_days))
            .cloned()
            .collect::<Vec<_>>();
        let removed_duplicate_count = duplicate_scan
            .groups
            .iter()
            .map(|group| group.duplicate_entries.len())
            .sum();
        let diff_report_md = render_diff_report(
            &duplicate_scan.groups,
            &stale_entries,
            removed_duplicate_count,
        );
        DreamingReport {
            total_entries: entries.len(),
            duplicate_groups: duplicate_scan.groups,
            stale_entries,
            removed_duplicate_count,
            diff_report_md,
            git_commit_sha: None,
            bucket_count: duplicate_scan.bucket_count,
            compared_pair_count: duplicate_scan.compared_pair_count,
        }
    }

    /// Consolidate the drive on disk. Duplicates are removed in one batch; when Git commits are
    /// enabled, the resulting consolidation is committed once with a fixed secret-free message.
    /// Stale entries are retained but explicitly flagged for review.
    pub fn consolidate_drive(
        &self,
        drive: &MemoryDrive,
        _redaction: &RedactionRegistry,
    ) -> KnowledgeResult<DreamingReport> {
        let entries = drive.load_entries()?;
        let mut report = self.analyze(&entries);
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
        let mut actually_removed = 0usize;
        let mut mutated_paths = Vec::new();
        for (path, lines) in removals {
            actually_removed += drive.remove_lines_inner(&path, &lines)?;
            mutated_paths.push(path);
        }
        report.removed_duplicate_count = actually_removed;
        if actually_removed > 0 && drive.git_commits_enabled() {
            report.git_commit_sha = drive.commit_pending_consolidation_for(&mutated_paths)?;
        }
        Ok(report)
    }
}

fn find_duplicate_groups(entries: &[MemoryEntry], threshold: f64) -> DuplicateScan {
    let mut sorted = entries.to_vec();
    sorted.sort_by(|a, b| (&a.path, a.line_no).cmp(&(&b.path, b.line_no)));

    let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, entry) in sorted.iter().enumerate() {
        for key in bucket_keys(&normalized_comparison_body(entry)) {
            let bucket = buckets.entry(key).or_default();
            if bucket.len() < MAX_BUCKET_SIZE {
                bucket.push(idx);
            }
        }
    }

    let mut compared_pairs = HashSet::new();
    let mut adjacency: Vec<HashSet<usize>> = (0..sorted.len()).map(|_| HashSet::new()).collect();
    for indices in buckets.values() {
        for left_pos in 0..indices.len() {
            for right_pos in (left_pos + 1)..indices.len() {
                let left = indices[left_pos];
                let right = indices[right_pos];
                if !compared_pairs.insert((left, right)) {
                    continue;
                }
                let similarity = memory_similarity(
                    &normalized_comparison_body(&sorted[left]),
                    &normalized_comparison_body(&sorted[right]),
                );
                if similarity >= threshold {
                    adjacency[left].insert(right);
                    adjacency[right].insert(left);
                }
            }
        }
    }

    let mut consumed = HashSet::new();
    let mut groups = Vec::new();
    for (idx, candidate) in sorted.iter().enumerate() {
        let key = (candidate.path.clone(), candidate.line_no);
        if consumed.contains(&key) {
            continue;
        }
        let mut duplicate_indices = adjacency[idx]
            .iter()
            .copied()
            .filter(|other_idx| {
                let other = &sorted[*other_idx];
                !consumed.contains(&(other.path.clone(), other.line_no))
            })
            .collect::<Vec<_>>();
        duplicate_indices.sort_unstable();
        if duplicate_indices.is_empty() {
            continue;
        }

        let mut max_similarity: f64 = 1.0;
        let mut duplicates = Vec::new();
        for other_idx in duplicate_indices {
            let other = sorted[other_idx].clone();
            max_similarity = max_similarity.max(memory_similarity(
                &normalized_comparison_body(candidate),
                &normalized_comparison_body(&other),
            ));
            consumed.insert((other.path.clone(), other.line_no));
            duplicates.push(other);
        }
        groups.push(DuplicateGroup {
            canonical_entry: candidate.clone(),
            duplicate_entries: duplicates,
            similarity: max_similarity,
        });
    }

    DuplicateScan {
        groups,
        bucket_count: buckets.len(),
        compared_pair_count: compared_pairs.len(),
    }
}

fn normalized_comparison_body(entry: &MemoryEntry) -> String {
    let normalized = entry.normalized_body().to_lowercase();
    if normalized.chars().count() <= MAX_NORMALIZED_BODY_CHARS {
        return normalized;
    }
    let mut end = normalized.len().min(MAX_NORMALIZED_BODY_CHARS * 4);
    while end > 0 && !normalized.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = normalized[..end]
        .chars()
        .take(MAX_NORMALIZED_BODY_CHARS)
        .collect::<String>();
    out.make_ascii_lowercase();
    out
}

fn bucket_keys(normalized: &str) -> Vec<String> {
    let mut keys = vec![format!(
        "exact:{}",
        blake3::hash(normalized.as_bytes()).to_hex()
    )];
    let mut tokens = token_set(normalized).into_iter().collect::<Vec<_>>();
    tokens.sort();
    tokens.dedup();
    if tokens.len() < 3 {
        if !tokens.is_empty() {
            keys.push(format!("tokens:{}", tokens.join(" ")));
        }
    } else {
        for window in tokens.windows(3).take(MAX_BUCKET_KEYS_PER_ENTRY - 1) {
            keys.push(format!("token-window:{}", window.join(" ")));
        }
    }
    keys.truncate(MAX_BUCKET_KEYS_PER_ENTRY);
    keys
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
    fn bounded_dedupe_stays_capped_on_large_input() {
        let mut entries = Vec::new();
        for idx in 0..300 {
            let body = format!("unique lesson number {idx} with distinct operational details");
            entries.extend(crate::memory::parse_memory_markdown(
                "memory/large.md",
                &format!("- {body} [source: t; added: 2026-01-01]\n"),
            ));
        }
        entries.extend(crate::memory::parse_memory_markdown(
            "memory/large.md",
            "- exact duplicate lesson [source: a; added: 2026-01-01]\n- exact duplicate lesson [source: b; added: 2026-01-01]\n",
        ));
        let report = DreamingConsolidator::default().analyze(&entries);
        assert!(report.compared_pair_count <= entries.len() * 512);
        assert!(report
            .duplicate_groups
            .iter()
            .any(|group| group.canonical_entry.body == "exact duplicate lesson"));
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

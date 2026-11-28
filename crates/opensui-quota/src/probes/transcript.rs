use std::cmp::Ordering;
use std::collections::{BTreeMap, BinaryHeap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Utc};
use serde_json::json;

use crate::pricing::TokenUsage;
use crate::types::{QuotaUnit, QuotaWindow, QuotaWindowKind};

use super::util;

pub const DEFAULT_MAX_FILES: usize = 32;
pub const DEFAULT_MAX_BYTES_PER_FILE: u64 = 1024 * 1024;
pub const DEFAULT_MAX_FILE_AGE_DAYS: i64 = 14;
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 8 * 1024 * 1024;
const MAX_DIRECTORY_ENTRIES: usize = 100_000;
const MAX_DIRECTORY_DEPTH: usize = 8;

/// Safety bounds for local transcript scans. Transcript directories can be very
/// large on a real workstation; probes must remain bounded and must never stream
/// unbounded user content into memory or SQLite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TranscriptScanBounds {
    pub max_files: usize,
    pub max_bytes_per_file: u64,
    pub max_file_age_days: i64,
    pub max_total_bytes: u64,
}

impl Default for TranscriptScanBounds {
    fn default() -> Self {
        Self {
            max_files: DEFAULT_MAX_FILES,
            max_bytes_per_file: DEFAULT_MAX_BYTES_PER_FILE,
            max_file_age_days: DEFAULT_MAX_FILE_AGE_DAYS,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
        }
    }
}

impl TranscriptScanBounds {
    pub fn from_environment(environment: &BTreeMap<String, String>) -> Self {
        let mut bounds = Self::default();
        if let Some(value) = util::env_value(
            environment,
            &[
                "OPENSUI_TRANSCRIPT_SCAN_MAX_FILES",
                "TRANSCRIPT_SCAN_MAX_FILES",
            ],
        ) {
            if let Ok(parsed) = value.parse::<usize>() {
                bounds.max_files = parsed.clamp(1, 256);
            }
        }
        if let Some(value) = util::env_value(
            environment,
            &[
                "OPENSUI_TRANSCRIPT_SCAN_MAX_BYTES_PER_FILE",
                "TRANSCRIPT_SCAN_MAX_BYTES_PER_FILE",
            ],
        ) {
            if let Ok(parsed) = value.parse::<u64>() {
                bounds.max_bytes_per_file = parsed.clamp(16 * 1024, 16 * 1024 * 1024);
            }
        }
        if let Some(value) = util::env_value(
            environment,
            &[
                "OPENSUI_TRANSCRIPT_SCAN_MAX_FILE_AGE_DAYS",
                "TRANSCRIPT_SCAN_MAX_FILE_AGE_DAYS",
            ],
        ) {
            if let Ok(parsed) = value.parse::<i64>() {
                bounds.max_file_age_days = parsed.clamp(1, 90);
            }
        }
        bounds
    }
}

#[derive(Debug, Clone)]
pub struct RecentJsonlFile {
    pub path: PathBuf,
    pub modified_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default)]
pub struct JsonlFileLines {
    pub lines: Vec<String>,
    /// Exact bytes read from the file before UTF-8 lossy conversion and before
    /// discarding a leading partial line. Scanners charge this against total caps.
    pub bytes_read: usize,
    pub truncated_to_tail: bool,
}

impl RecentJsonlFile {
    pub fn read_tail_lines(&self, max_bytes: u64) -> std::io::Result<JsonlFileLines> {
        read_tail_lines_detailed(&self.path, max_bytes)
    }
}

/// Recursively discover recent `.jsonl` files, returning the newest bounded set
/// plus the number of candidate files skipped by age, depth, type, or scan cap.
pub fn recent_jsonl_files(
    root: &Path,
    bounds: TranscriptScanBounds,
    now: DateTime<Utc>,
) -> (Vec<RecentJsonlFile>, usize) {
    if !root.is_dir() {
        return (Vec::new(), 0);
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    struct HeapCandidate {
        path: PathBuf,
        modified_at: Option<DateTime<Utc>>,
    }
    impl Ord for HeapCandidate {
        fn cmp(&self, other: &Self) -> Ordering {
            // Invert ordering so the greatest heap element is the oldest candidate;
            // pop() therefore discards the oldest while the heap retains the newest max_files.
            other
                .modified_at
                .cmp(&self.modified_at)
                .then_with(|| other.path.cmp(&self.path))
        }
    }
    impl PartialOrd for HeapCandidate {
        fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
            Some(self.cmp(other))
        }
    }

    let mut candidates = BinaryHeap::new();
    let mut skipped = 0usize;
    let mut examined_entries = 0usize;
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((directory, depth)) = stack.pop() {
        if depth > MAX_DIRECTORY_DEPTH {
            skipped += 1;
            continue;
        }
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        for entry in entries {
            examined_entries += 1;
            if examined_entries > MAX_DIRECTORY_ENTRIES {
                skipped += 1;
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            if file_type.is_symlink() {
                skipped += 1;
                continue;
            }
            if file_type.is_dir() {
                stack.push((path, depth + 1));
                continue;
            }
            if !file_type.is_file()
                || path.extension().and_then(|ext| ext.to_str()) != Some("jsonl")
            {
                continue;
            }
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            let modified_at = metadata.modified().ok().map(DateTime::<Utc>::from);
            if let Some(modified) = modified_at {
                let age_seconds = (now - modified).num_seconds();
                if age_seconds > bounds.max_file_age_days * 86_400 {
                    skipped += 1;
                    continue;
                }
            }
            candidates.push(HeapCandidate { path, modified_at });
            if candidates.len() > bounds.max_files {
                candidates.pop();
                skipped += 1;
            }
        }
    }
    let mut candidates: Vec<RecentJsonlFile> = candidates
        .into_iter()
        .map(|candidate| RecentJsonlFile {
            path: candidate.path,
            modified_at: candidate.modified_at,
        })
        .collect();
    candidates.sort_by(|left, right| {
        right
            .modified_at
            .cmp(&left.modified_at)
            .then_with(|| left.path.cmp(&right.path))
    });
    (candidates, skipped)
}

/// Read at most `max_bytes` from the tail of a JSONL file. The returned byte count
/// is the exact number of bytes read before UTF-8 lossy conversion and before any
/// leading partial line is discarded.
pub fn read_tail_lines(path: &Path, max_bytes: u64) -> std::io::Result<(Vec<String>, usize)> {
    let detailed = read_tail_lines_detailed(path, max_bytes)?;
    Ok((detailed.lines, detailed.bytes_read))
}

pub fn read_tail_lines_detailed(path: &Path, max_bytes: u64) -> std::io::Result<JsonlFileLines> {
    let metadata = std::fs::metadata(path)?;
    let length = metadata.len();
    let mut file = File::open(path)?;
    let truncated = length > max_bytes;
    if truncated {
        file.seek(SeekFrom::Start(length - max_bytes))?;
    }
    let bytes_to_read = max_bytes.min(length);
    let mut bytes = Vec::with_capacity(bytes_to_read as usize);
    file.take(bytes_to_read).read_to_end(&mut bytes)?;
    let bytes_read = bytes.len();
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if truncated && !lines.is_empty() {
        lines.remove(0);
    }
    Ok(JsonlFileLines {
        lines,
        bytes_read,
        truncated_to_tail: truncated,
    })
}

pub fn expand_user_path(value: &str, environment: &BTreeMap<String, String>) -> PathBuf {
    if let Some(rest) = value.strip_prefix("~/") {
        if let Some(home) = util::env_value(environment, &["HOME", "USERPROFILE"]) {
            return Path::new(&home).join(rest);
        }
    }
    PathBuf::from(value)
}

pub fn add_usage_window_totals(
    session_usage: &mut TokenUsage,
    weekly_usage: &mut TokenUsage,
    usage: &TokenUsage,
    occurred_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) {
    let Some(occurred_at) = occurred_at else {
        return;
    };
    let age_seconds = (now - occurred_at).num_seconds();
    if !(0..=7 * 86_400).contains(&age_seconds) {
        return;
    }
    weekly_usage.add_assign(usage);
    if age_seconds <= 5 * 3_600 {
        session_usage.add_assign(usage);
    }
}

pub fn token_usage_window(
    id: &str,
    label: &str,
    duration_mins: u32,
    usage: &TokenUsage,
) -> Option<QuotaWindow> {
    let total = usage.total_billable_tokens();
    if total <= 0 {
        return None;
    }
    Some(QuotaWindow {
        id: id.into(),
        kind: QuotaWindowKind::from_duration_mins(Some(duration_mins)),
        label: label.into(),
        // A transcript proves token volume, not the subscriber's undisclosed plan
        // allowance. Percent remains zero unless an actual rate-limit window was found.
        used_percent: 0.0,
        resets_at: None,
        window_duration_mins: Some(duration_mins),
        model_ids: None,
        provider_ids: None,
        unit: QuotaUnit::Tokens,
        used_amount: Some(total as f64),
        limit_amount: None,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn scan_diagnostics(
    scanned_files: usize,
    skipped_files: usize,
    malformed_records: usize,
    usage_records: usize,
    duplicate_usage_records: usize,
    latest_evidence_at: Option<DateTime<Utc>>,
    bounds: TranscriptScanBounds,
    extra: serde_json::Value,
) -> serde_json::Value {
    json!({
        "scanned_files": scanned_files,
        "skipped_files": skipped_files,
        "malformed_records": malformed_records,
        "usage_records": usage_records,
        "duplicate_usage_records": duplicate_usage_records,
        "latest_evidence_at": latest_evidence_at,
        "scan_bounds": {
            "max_files": bounds.max_files,
            "max_bytes_per_file": bounds.max_bytes_per_file,
            "max_file_age_days": bounds.max_file_age_days,
            "max_total_bytes": bounds.max_total_bytes,
        },
        "details": extra,
    })
}

pub fn latest_datetime(
    left: Option<DateTime<Utc>>,
    right: Option<DateTime<Utc>>,
) -> Option<DateTime<Utc>> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (Some(left), None) => Some(left),
        (None, Some(right)) => Some(right),
        (None, None) => None,
    }
}

pub fn staleness_seconds(now: DateTime<Utc>, latest_evidence_at: Option<DateTime<Utc>>) -> u64 {
    latest_evidence_at
        .map(|latest| (now - latest).num_seconds().max(0) as u64)
        .unwrap_or(0)
}

pub fn system_time_to_datetime(value: SystemTime) -> DateTime<Utc> {
    DateTime::<Utc>::from(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_tail_read_uses_take_limit_even_as_file_grows() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("usage.jsonl");
        std::fs::write(&path, "1\n2\n3\n4\n").unwrap();
        let mut file = File::create(&path).unwrap();
        use std::io::Write;
        writeln!(file, "grown-after-open").unwrap();
        let (lines, bytes_read) = read_tail_lines(&path, 4).unwrap();
        assert_eq!(bytes_read, 4);
        assert!(lines.concat().len() <= 4);
        let detailed = read_tail_lines_detailed(&path, 4).unwrap();
        assert!(detailed.truncated_to_tail);
        assert_eq!(detailed.bytes_read, 4);
    }

    #[test]
    fn recent_file_scan_keeps_newest_bounded_heap() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for ix in 0..8 {
            std::fs::write(
                root.join(format!("f{ix}.jsonl")),
                "{}
",
            )
            .unwrap();
        }
        let bounds = TranscriptScanBounds {
            max_files: 3,
            ..TranscriptScanBounds::default()
        };
        let (files, skipped) = recent_jsonl_files(root, bounds, Utc::now());
        assert_eq!(files.len(), 3);
        assert!(skipped >= 5);
    }
}

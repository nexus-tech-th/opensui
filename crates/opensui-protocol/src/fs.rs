use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BrowseDirRequest {
    /// Absolute path, "~" or "~/sub/dir" ("~\\sub" on Windows). Absent or blank = daemon user's home.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub path: Option<String>,
    #[serde(default)]
    #[ts(optional, as = "Option<_>")]
    pub show_hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BrowseDirResponse {
    /// Canonical absolute path that was listed.
    pub path: String,
    /// Same path with the home prefix shown as "~" (display only).
    pub display_path: String,
    /// Canonical parent directory; None at a filesystem root.
    pub parent: Option<String>,
    /// Daemon user's home directory (canonical) when known.
    pub home: Option<String>,
    /// ["/"] on Unix; existing drive roots such as "C:\\" on Windows.
    pub roots: Vec<String>,
    /// Best-effort hostname of the daemon machine; "" when unknown.
    pub host_label: String,
    /// `path` itself is a git work-tree root (.git dir or .git file).
    pub is_git_repo: bool,
    /// Current branch of `path` when it is a repo; None if detached.
    pub git_branch: Option<String>,
    /// Sub-directories only, sorted case-insensitively by name.
    pub entries: Vec<DirEntryInfo>,
    /// More than 2000 sub-directories; only the first 2000 returned.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DirEntryInfo {
    pub name: String,
    /// Listed path joined with `name` (not symlink-resolved).
    pub path: String,
    pub is_git_repo: bool,
    pub git_branch: Option<String>,
    pub is_symlink: bool,
    /// Dot-name on Unix (plus the hidden attribute on Windows).
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DiscoverProjectsResponse {
    pub host_label: String,
    /// Display paths ("~", ...) that were scanned.
    pub roots_scanned: Vec<String>,
    pub candidates: Vec<ProjectCandidate>,
    /// A time or size budget stopped the scan early.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectCandidate {
    /// Folder name.
    pub name: String,
    /// Canonical absolute path.
    pub path: String,
    /// Canonical path with the home prefix shown as "~".
    pub display_path: String,
    pub git_branch: Option<String>,
    /// Newest mtime of .git/HEAD, index, FETCH_HEAD, logs/HEAD.
    pub last_activity_at: Option<DateTime<Utc>>,
    /// A non-archived project already uses this folder.
    pub existing_project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MakeDirRequest {
    pub parent: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MakeDirResponse {
    /// Canonical path of the new folder.
    pub path: String,
}

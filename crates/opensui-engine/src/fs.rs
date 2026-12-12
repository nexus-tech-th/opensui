use std::collections::VecDeque;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use opensui_protocol::{
    BrowseDirRequest, BrowseDirResponse, DirEntryInfo, DiscoverProjectsResponse, MakeDirRequest,
    MakeDirResponse, ProjectCandidate,
};

use crate::error::{CodedEngineError, EngineError, EngineResult};
use crate::orchestrator::OrchestratorEngine;

const BROWSE_ENTRY_CAP: usize = 2_000;
const BROWSE_TIMEOUT: Duration = Duration::from_secs(5);
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(6);
const MKDIR_TIMEOUT: Duration = Duration::from_secs(5);
const PROJECT_PATH_TIMEOUT: Duration = Duration::from_secs(5);
const FS_GATE_WAIT: Duration = Duration::from_secs(2);
const FS_BUSY_MESSAGE: &str =
    "The daemon is still busy with an earlier folder scan. Try again in a moment.";
const INVALID_TEXT_PATH_MESSAGE: &str =
    "OpenSUI can't use this folder because its path isn't valid text.";
const DISCOVER_MAX_DEPTH: usize = 4;
const GIT_FILE_READ_LIMIT: u64 = 8 * 1024;
const HEAD_READ_LIMIT: u64 = 4 * 1024;
const GIT_CONFIG_READ_LIMIT: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DiscoverBudgets {
    pub wall_time: Duration,
    pub max_dirs_visited: usize,
    pub max_candidates: usize,
}

impl Default for DiscoverBudgets {
    fn default() -> Self {
        Self {
            wall_time: Duration::from_secs(3),
            max_dirs_visited: 25_000,
            max_candidates: 300,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ExistingProjectPath {
    pub id: String,
    pub path: String,
}

#[derive(Debug, Clone)]
pub(crate) struct GitWorktreeInfo {
    pub(crate) git_dir: PathBuf,
    pub(crate) branch: Option<String>,
}

fn coded(code: &'static str, message: impl Into<String>) -> EngineError {
    EngineError::Coded(CodedEngineError::new(code, message))
}

fn invalid_path(message: impl Into<String>) -> EngineError {
    coded("invalid_path", message)
}

fn folder_not_found() -> EngineError {
    coded(
        "folder_not_found",
        "That folder doesn't exist on this computer.",
    )
}

fn permission_denied() -> EngineError {
    coded(
        "permission_denied",
        "OpenSUI can't open that folder (permission denied).",
    )
}

fn io_path_error(err: &std::io::Error) -> EngineError {
    match err.kind() {
        std::io::ErrorKind::NotFound => folder_not_found(),
        std::io::ErrorKind::PermissionDenied => permission_denied(),
        _ => invalid_path("Enter an absolute folder path on this computer."),
    }
}

fn project_io_error(err: &std::io::Error) -> EngineError {
    match err.kind() {
        std::io::ErrorKind::PermissionDenied => coded(
            "folder_not_found",
            "OpenSUI can't open that folder (permission denied).",
        ),
        _ => folder_not_found(),
    }
}

fn process_home_dir() -> Option<PathBuf> {
    fn nonempty(value: Option<std::ffi::OsString>) -> Option<std::ffi::OsString> {
        value.filter(|value| !value.as_os_str().is_empty())
    }

    if let Some(home) = nonempty(std::env::var_os("HOME")) {
        return Some(PathBuf::from(home));
    }
    if let Some(home) = nonempty(std::env::var_os("USERPROFILE")) {
        return Some(PathBuf::from(home));
    }
    let drive = nonempty(std::env::var_os("HOMEDRIVE"));
    let path = nonempty(std::env::var_os("HOMEPATH"));
    if let (Some(drive), Some(path)) = (drive, path) {
        let mut home = PathBuf::from(drive);
        home.push(path);
        return Some(home);
    }
    None
}

pub(crate) fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix("\\\\?\\") {
            let bytes = rest.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                return PathBuf::from(rest);
            }
        }
        path
    }
    #[cfg(not(windows))]
    {
        path
    }
}

fn canonicalize_path(path: &Path) -> Result<PathBuf, EngineError> {
    fs::canonicalize(path)
        .map(strip_verbatim_prefix)
        .map_err(|err| io_path_error(&err))
}

fn canonicalize_existing(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok().map(strip_verbatim_prefix)
}

pub(crate) fn absolute_lexical(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

pub(crate) fn canonical_or_lexical(path: &Path) -> PathBuf {
    canonicalize_existing(path).unwrap_or_else(|| absolute_lexical(path))
}

pub(crate) fn paths_equal(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn path_within(path: &Path, root: &Path) -> bool {
    paths_equal(path, root) || path.starts_with(root)
}

fn display_path(path: &Path, home: Option<&Path>) -> Option<String> {
    if let Some(home) = home {
        if paths_equal(path, home) {
            return Some("~".to_string());
        }
        if let Ok(rest) = path.strip_prefix(home) {
            let rest = rest.to_str()?;
            let normalized_rest = if cfg!(windows) {
                rest.replace('\\', "/")
            } else {
                rest.to_string()
            };
            return Some(format!("~/{normalized_rest}"));
        }
    }
    path.to_str().map(str::to_string)
}

fn utf8_path_string(path: &Path) -> Option<String> {
    path.to_str().map(str::to_string)
}

fn host_label() -> String {
    for key in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim();
            if !value.is_empty() {
                return value.to_string();
            }
        }
    }
    #[cfg(unix)]
    {
        if let Ok(raw) = fs::read_to_string("/etc/hostname") {
            if let Some(value) = raw.lines().next().map(str::trim).filter(|v| !v.is_empty()) {
                return value.to_string();
            }
        }
    }
    String::new()
}

fn filesystem_roots() -> Vec<String> {
    #[cfg(windows)]
    {
        return (b'A'..=b'Z')
            .map(|letter| format!("{}:\\", letter as char))
            .filter(|root| Path::new(root).is_dir())
            .collect();
    }
    #[cfg(not(windows))]
    {
        vec!["/".to_string()]
    }
}

fn expand_user_path(
    raw: &str,
    home: Option<&Path>,
    blank_means_home: bool,
) -> Result<PathBuf, EngineError> {
    if raw.contains('\0') {
        return Err(invalid_path("Folder paths can't contain NUL bytes."));
    }
    if raw.trim().is_empty() {
        if blank_means_home {
            return home.map(Path::to_path_buf).ok_or_else(|| {
                invalid_path("OpenSUI can't determine this computer's home folder.")
            });
        }
        return Err(invalid_path(
            "Enter an absolute folder path on this computer.",
        ));
    }

    let expanded = if raw == "~" {
        home.map(Path::to_path_buf)
            .ok_or_else(|| invalid_path("OpenSUI can't determine this computer's home folder."))?
    } else if raw.starts_with('~') {
        let unix_rest = raw.strip_prefix("~/");
        let windows_rest = if cfg!(windows) {
            raw.strip_prefix("~\\")
        } else {
            None
        };
        let Some(rest) = unix_rest.or(windows_rest) else {
            return Err(invalid_path(
                "Only \"~\" or \"~/folder\" home paths are supported.",
            ));
        };
        if rest.starts_with('/') || rest.starts_with('\\') || Path::new(rest).is_absolute() {
            return Err(invalid_path(
                "Only \"~\" or \"~/folder\" home paths are supported.",
            ));
        }
        #[cfg(windows)]
        if rest.as_bytes().len() >= 2 && rest.as_bytes()[1] == b':' {
            return Err(invalid_path(
                "Only \"~\" or \"~/folder\" home paths are supported.",
            ));
        }
        let home = home
            .ok_or_else(|| invalid_path("OpenSUI can't determine this computer's home folder."))?;
        if rest.is_empty() {
            home.to_path_buf()
        } else {
            home.join(rest)
        }
    } else {
        PathBuf::from(raw)
    };

    if !expanded.is_absolute() {
        return Err(invalid_path(
            "Enter an absolute folder path on this computer.",
        ));
    }
    Ok(expanded)
}

fn read_limited_string(path: &Path, limit: u64) -> Option<String> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options.open(path).ok()?;
    // fstat the opened handle rather than trusting path metadata from before the open.
    if !file.metadata().ok()?.file_type().is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn parse_gitdir_file(contents: &str) -> Option<&str> {
    contents.lines().find_map(|line| {
        line.trim_start()
            .strip_prefix("gitdir:")
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

fn read_git_branch(git_dir: &Path) -> Option<String> {
    let head = read_limited_string(&git_dir.join("HEAD"), HEAD_READ_LIMIT)?;
    let first = head.lines().next()?.trim();
    let reference = first.strip_prefix("ref:")?.trim();
    let branch = reference.strip_prefix("refs/heads/")?.trim();
    // Reftable repositories keep `ref: refs/heads/.invalid` in HEAD as a placeholder.
    if branch.is_empty() || branch == ".invalid" {
        None
    } else {
        Some(branch.to_string())
    }
}

/// Git's integer syntax for config values: an optional sign, a decimal, `0x` hex or leading-zero
/// octal number, and an optional `k`, `m` or `g` unit suffix.
fn parse_git_int(value: &str) -> Option<i64> {
    let (number, factor) = match value.char_indices().last()? {
        (index, 'k' | 'K') => (&value[..index], 1024_i64),
        (index, 'm' | 'M') => (&value[..index], 1024 * 1024),
        (index, 'g' | 'G') => (&value[..index], 1024 * 1024 * 1024),
        _ => (value, 1),
    };
    let (negative, digits) = match number.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, number.strip_prefix('+').unwrap_or(number)),
    };
    let parsed = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        i64::from_str_radix(hex, 16).ok()?
    } else if digits.len() > 1 && digits.starts_with('0') {
        i64::from_str_radix(&digits[1..], 8).ok()?
    } else {
        digits.parse::<i64>().ok()?
    };
    let signed = if negative { -parsed } else { parsed };
    // Git reads boolean numbers as a C int: anything outside 32 bits is a bad value, not "true".
    let scaled = signed.checked_mul(factor)?;
    i32::try_from(scaled).ok().map(i64::from)
}

/// Whether a git directory's `config` sets `core.bare`. A bare repository has no work tree,
/// even when its directory happens to be named `.git`. Git booleans: a bare key is true,
/// an empty value is false, and the last assignment wins.
fn git_dir_is_bare(git_dir: &Path) -> bool {
    let Some(config) = read_limited_string(&git_dir.join("config"), GIT_CONFIG_READ_LIMIT) else {
        return false;
    };
    let mut in_core = false;
    let mut bare = false;
    for raw_line in config.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[') {
            let name = header.split(']').next().unwrap_or_default().trim();
            in_core = name.eq_ignore_ascii_case("core");
            continue;
        }
        if !in_core {
            continue;
        }
        let (key, value) = match line.split_once('=') {
            Some((key, value)) => (key.trim(), Some(value)),
            None => (line, None),
        };
        if !key.eq_ignore_ascii_case("bare") {
            continue;
        }
        bare = match value {
            None => true,
            Some(value) => {
                let value = value
                    .split(['#', ';'])
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .trim_matches('"')
                    .to_ascii_lowercase();
                matches!(value.as_str(), "true" | "yes" | "on")
                    || parse_git_int(&value).is_some_and(|number| number != 0)
            }
        };
    }
    bare
}

fn git_worktree_info(dir: &Path) -> Option<GitWorktreeInfo> {
    let dotgit = dir.join(".git");
    let metadata = fs::metadata(&dotgit).ok()?;
    if metadata.is_dir() {
        if git_dir_is_bare(&dotgit) {
            return None;
        }
        return Some(GitWorktreeInfo {
            branch: read_git_branch(&dotgit),
            git_dir: dotgit,
        });
    }
    if metadata.is_file() {
        let contents = read_limited_string(&dotgit, GIT_FILE_READ_LIMIT)?;
        let raw_gitdir = parse_gitdir_file(&contents)?;
        let raw_path = PathBuf::from(raw_gitdir);
        let git_dir = if raw_path.is_absolute() {
            raw_path
        } else {
            dir.join(raw_path)
        };
        if !fs::metadata(&git_dir).is_ok_and(|metadata| metadata.is_dir()) {
            return None;
        }
        return Some(GitWorktreeInfo {
            branch: read_git_branch(&git_dir),
            git_dir,
        });
    }
    None
}

/// Whether `dir` is itself a git directory: a bare repository (`project.git`) or a work tree's
/// `.git`. This is the structural part of git's own check: `HEAD` plus `objects/` and `refs/`.
fn is_git_directory(dir: &Path) -> bool {
    fs::symlink_metadata(dir.join("HEAD")).is_ok()
        && fs::metadata(dir.join("objects")).is_ok_and(|metadata| metadata.is_dir())
        && fs::metadata(dir.join("refs")).is_ok_and(|metadata| metadata.is_dir())
}

/// The work tree containing `dir`, found the way `git rev-parse --is-inside-work-tree` discovers
/// it, without running git. `validate-dir` asks git itself first and uses this only when git is
/// missing, busy, hung or unsafe to run; browse and discovery use the marker check directly.
/// This walk is the structural approximation: Walking up from `dir`, the nearest `.git` marker decides (a bare one means no work tree).
/// A directory that is itself a git directory (a bare repository, or the `.git` of a work tree)
/// means `dir` is inside repository data, not a work tree. Unlike git, a malformed `.git`
/// directory still stops the walk, so a folder is never attributed to an unrelated parent
/// repository.
pub(crate) fn nearest_git_worktree_info(dir: &Path) -> Option<GitWorktreeInfo> {
    for ancestor in dir.ancestors() {
        if let Ok(metadata) = fs::metadata(ancestor.join(".git")) {
            if metadata.is_dir() || metadata.is_file() {
                return git_worktree_info(ancestor);
            }
        }
        if is_git_directory(ancestor) {
            return None;
        }
    }
    None
}

/// Whether `path` is a FIFO, device or socket: opening or reading it can block forever, so
/// tools such as `git` must not be pointed at a repository whose HEAD is one.
pub(crate) fn is_special_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        // Follow symlinks: git opens the target, so a link to a FIFO blocks just the same.
        fs::metadata(path).is_ok_and(|metadata| {
            let kind = metadata.file_type();
            kind.is_fifo() || kind.is_char_device() || kind.is_block_device() || kind.is_socket()
        })
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

/// Whether running git against this git directory could block on a special file: HEAD itself,
/// or the ref a textual HEAD points to (in the git directory or its common directory).
pub(crate) fn git_head_may_block(git_dir: &Path) -> bool {
    let head = git_dir.join("HEAD");
    if is_special_file(&head) {
        return true;
    }
    let Some(contents) = read_limited_string(&head, HEAD_READ_LIMIT) else {
        return false;
    };
    let Some(reference) = contents
        .lines()
        .next()
        .and_then(|line| line.trim().strip_prefix("ref:"))
        .map(str::trim)
        .filter(|reference| !reference.is_empty() && !reference.contains(".."))
    else {
        return false;
    };
    let mut candidates = vec![git_dir.join(reference)];
    if let Some(common) = read_limited_string(&git_dir.join("commondir"), GIT_FILE_READ_LIMIT) {
        let common = common.trim();
        if !common.is_empty() {
            let common = Path::new(common);
            let common = if common.is_absolute() {
                common.to_path_buf()
            } else {
                git_dir.join(common)
            };
            candidates.push(common.join(reference));
        }
    }
    candidates
        .iter()
        .any(|candidate| is_special_file(candidate))
}

fn git_last_activity(git_dir: &Path) -> Option<DateTime<Utc>> {
    let mut newest: Option<std::time::SystemTime> = None;
    for relative in ["HEAD", "index", "FETCH_HEAD", "logs/HEAD"] {
        let Ok(metadata) = fs::metadata(git_dir.join(relative)) else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        if newest.is_none_or(|current| modified > current) {
            newest = Some(modified);
        }
    }
    newest.map(DateTime::<Utc>::from)
}

#[cfg(windows)]
fn windows_hidden(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
}

fn browse_dir_with_home(
    req: BrowseDirRequest,
    home: Option<&Path>,
) -> EngineResult<BrowseDirResponse> {
    let raw_path = req.path.as_deref().unwrap_or("");
    let expanded = expand_user_path(raw_path, home, true)?;
    let canonical = canonicalize_path(&expanded)?;
    if utf8_path_string(&canonical).is_none() {
        return Err(invalid_path(INVALID_TEXT_PATH_MESSAGE));
    }
    let metadata = fs::metadata(&canonical).map_err(|err| io_path_error(&err))?;
    if !metadata.is_dir() {
        return Err(coded(
            "not_a_directory",
            "That path is a file, not a folder.",
        ));
    }

    let canonical_home = home.and_then(canonicalize_existing);
    let mut entries = Vec::new();
    let read_dir = fs::read_dir(&canonical).map_err(|err| io_path_error(&err))?;
    for entry in read_dir {
        let Ok(entry) = entry else {
            continue;
        };
        let entry_path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let is_symlink = file_type.is_symlink();
        let is_dir = if is_symlink {
            fs::metadata(&entry_path)
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false)
        } else {
            file_type.is_dir()
        };
        if !is_dir {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(entry_path_text) = utf8_path_string(&entry_path) else {
            continue;
        };
        #[cfg(windows)]
        let hidden = {
            let mut hidden = name.starts_with('.');
            if let Ok(metadata) = entry.metadata() {
                hidden = hidden || windows_hidden(&metadata);
            }
            hidden
        };
        #[cfg(not(windows))]
        let hidden = name.starts_with('.');
        if hidden && !req.show_hidden {
            continue;
        }
        let git = git_worktree_info(&entry_path);
        entries.push(DirEntryInfo {
            name,
            path: entry_path_text,
            is_git_repo: git.is_some(),
            git_branch: git.as_ref().and_then(|info| info.branch.clone()),
            is_symlink,
            hidden,
        });
    }
    entries.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
    let truncated = entries.len() > BROWSE_ENTRY_CAP;
    entries.truncate(BROWSE_ENTRY_CAP);

    let git = git_worktree_info(&canonical);
    let Some(path) = utf8_path_string(&canonical) else {
        return Err(invalid_path(INVALID_TEXT_PATH_MESSAGE));
    };
    let Some(display_path) = display_path(&canonical, canonical_home.as_deref()) else {
        return Err(invalid_path(INVALID_TEXT_PATH_MESSAGE));
    };
    Ok(BrowseDirResponse {
        path,
        display_path,
        parent: canonical.parent().and_then(utf8_path_string),
        home: canonical_home.as_deref().and_then(utf8_path_string),
        roots: filesystem_roots(),
        host_label: host_label(),
        is_git_repo: git.is_some(),
        git_branch: git.as_ref().and_then(|info| info.branch.clone()),
        entries,
        truncated,
    })
}

fn discovery_skip_name(name: &str) -> bool {
    if name.starts_with('.')
        || matches!(
            name,
            "node_modules"
                | "target"
                | "vendor"
                | "dist"
                | "build"
                | "out"
                | "__pycache__"
                | "venv"
                | "Pods"
                | "DerivedData"
                | "snap"
                | "go"
        )
    {
        return true;
    }
    #[cfg(windows)]
    if name.eq_ignore_ascii_case("AppData") {
        return true;
    }
    #[cfg(target_os = "macos")]
    if matches!(
        name,
        "Library"
            | "Applications"
            | "Pictures"
            | "Movies"
            | "Music"
            | "Public"
            | "Desktop"
            | "Documents"
            | "Downloads"
    ) {
        return true;
    }
    false
}

fn project_candidate(
    dir: &Path,
    git: &GitWorktreeInfo,
    home: &Path,
    existing: &[(String, PathBuf)],
) -> Option<ProjectCandidate> {
    let canonical = canonicalize_existing(dir)?;
    let name = canonical
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .or_else(|| utf8_path_string(&canonical))?;
    let path = utf8_path_string(&canonical)?;
    let display_path = display_path(&canonical, Some(home))?;
    let existing_project_id = existing.iter().find_map(|(id, path)| {
        if paths_equal(&canonical, path) {
            Some(id.clone())
        } else {
            None
        }
    });
    Some(ProjectCandidate {
        name,
        path,
        display_path,
        git_branch: git.branch.clone(),
        last_activity_at: git_last_activity(&git.git_dir),
        existing_project_id,
    })
}

#[derive(Debug)]
#[allow(dead_code)]
struct DiscoveryScanOutcome {
    response: DiscoverProjectsResponse,
    peak_scheduled_dirs: usize,
    visited_dirs: usize,
}

fn discover_projects_scan(
    home: Option<&Path>,
    data_dir: Option<&Path>,
    existing_project_paths: &[ExistingProjectPath],
    budgets: DiscoverBudgets,
) -> DiscoveryScanOutcome {
    let host_label = host_label();
    let empty = |roots_scanned: Vec<String>, truncated: bool| DiscoveryScanOutcome {
        response: DiscoverProjectsResponse {
            host_label: host_label.clone(),
            roots_scanned,
            candidates: Vec::new(),
            truncated,
        },
        peak_scheduled_dirs: 0,
        visited_dirs: 0,
    };
    let Some(home) = home else {
        return empty(Vec::new(), false);
    };
    let Some(home) = canonicalize_existing(home) else {
        return empty(Vec::new(), false);
    };
    if !home.is_dir() || home.to_str().is_none() {
        return empty(Vec::new(), false);
    }

    let data_root = data_dir.map(canonical_or_lexical);
    let existing: Vec<(String, PathBuf)> = existing_project_paths
        .iter()
        .map(|project| {
            (
                project.id.clone(),
                canonical_or_lexical(Path::new(&project.path)),
            )
        })
        .collect();
    let started = Instant::now();
    let mut visited = 0usize;
    let mut truncated = false;
    let mut candidates = Vec::new();
    let mut queue = VecDeque::from([(home.clone(), 0usize)]);
    let mut peak_scheduled_dirs = 1usize;

    'scan: while let Some((dir, depth)) = queue.pop_front() {
        if started.elapsed() >= budgets.wall_time
            || budgets.max_dirs_visited == 0
            || candidates.len() >= budgets.max_candidates
        {
            truncated = true;
            break;
        }
        if depth > DISCOVER_MAX_DEPTH {
            continue;
        }
        if let Some(data_root) = data_root.as_deref() {
            if path_within(&dir, data_root) {
                continue;
            }
        }
        visited += 1;

        if let Some(git) = git_worktree_info(&dir) {
            if let Some(candidate) = project_candidate(&dir, &git, &home, &existing) {
                candidates.push(candidate);
            }
            if candidates.len() >= budgets.max_candidates {
                truncated = true;
                break;
            }
            continue;
        }
        if depth >= DISCOVER_MAX_DEPTH {
            continue;
        }
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read_dir {
            if started.elapsed() >= budgets.wall_time {
                truncated = true;
                break 'scan;
            }
            let Ok(entry) = entry else {
                continue;
            };
            let Ok(name) = entry.file_name().into_string() else {
                // Protocol paths are UTF-8; non-representable entries are skipped rather than lossy.
                continue;
            };
            if discovery_skip_name(&name) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() || !file_type.is_dir() {
                continue;
            }
            let child = entry.path();
            if let Some(data_root) = data_root.as_deref() {
                if path_within(&child, data_root) {
                    continue;
                }
            }
            let child_depth = depth + 1;
            if child_depth <= DISCOVER_MAX_DEPTH {
                let scheduled_after_push = visited + queue.len() + 1;
                if scheduled_after_push > budgets.max_dirs_visited {
                    truncated = true;
                    break 'scan;
                }
                queue.push_back((child, child_depth));
                peak_scheduled_dirs = peak_scheduled_dirs.max(scheduled_after_push);
            }
        }
    }

    candidates.sort_by(|a, b| {
        b.last_activity_at
            .cmp(&a.last_activity_at)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
    let root_display = display_path(&home, Some(&home)).unwrap_or_else(|| "~".to_string());
    DiscoveryScanOutcome {
        response: DiscoverProjectsResponse {
            host_label,
            roots_scanned: vec![root_display],
            candidates,
            truncated,
        },
        peak_scheduled_dirs,
        visited_dirs: visited,
    }
}

fn discover_projects_in_home(
    home: Option<&Path>,
    data_dir: Option<&Path>,
    existing_project_paths: &[ExistingProjectPath],
    budgets: DiscoverBudgets,
) -> DiscoverProjectsResponse {
    discover_projects_scan(home, data_dir, existing_project_paths, budgets).response
}

fn validate_new_dir_name(name: &str) -> Result<&str, EngineError> {
    let trimmed = name.trim();
    let invalid = || {
        coded(
            "invalid_name",
            "Enter a folder name without path separators or special characters.",
        )
    };
    if trimmed.is_empty() || trimmed.len() > 255 || trimmed == "." || trimmed == ".." {
        return Err(invalid());
    }
    if trimmed.chars().any(|ch| {
        ch.is_control() || matches!(ch, '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*')
    }) {
        return Err(invalid());
    }
    Ok(trimmed)
}

fn is_filesystem_root(path: &Path) -> bool {
    path.parent().is_none()
}

fn protection_message(path: &Path, data_dir: Option<&Path>) -> Option<&'static str> {
    if is_filesystem_root(path) {
        return Some("A filesystem root can't be a project.");
    }
    if let Some(data_dir) = data_dir {
        let data_root = canonical_or_lexical(data_dir);
        if path_within(path, &data_root) {
            return Some("OpenSUI's own data folder can't be a project.");
        }
    }
    None
}

fn make_dir_with_home(
    req: MakeDirRequest,
    home: Option<&Path>,
    data_dir: Option<&Path>,
) -> EngineResult<MakeDirResponse> {
    let name = validate_new_dir_name(&req.name)?.to_string();
    let expanded_parent = expand_user_path(&req.parent, home, false)?;
    let parent = canonicalize_path(&expanded_parent)?;
    if utf8_path_string(&parent).is_none() {
        return Err(invalid_path(INVALID_TEXT_PATH_MESSAGE));
    }
    let metadata = fs::metadata(&parent).map_err(|err| io_path_error(&err))?;
    if !metadata.is_dir() {
        return Err(invalid_path("Choose an existing folder as the parent."));
    }
    if let Some(message) = protection_message(&parent, data_dir) {
        return Err(coded("protected_path", message));
    }

    let target = parent.join(name);
    fs::create_dir(&target).map_err(|err| match err.kind() {
        std::io::ErrorKind::AlreadyExists => {
            coded("already_exists", "A folder with that name already exists.")
        }
        std::io::ErrorKind::NotFound => folder_not_found(),
        std::io::ErrorKind::PermissionDenied => permission_denied(),
        _ => invalid_path("Enter an absolute folder path on this computer."),
    })?;
    let canonical = canonicalize_path(&target)?;
    let Some(path) = utf8_path_string(&canonical) else {
        return Err(invalid_path(INVALID_TEXT_PATH_MESSAGE));
    };
    Ok(MakeDirResponse { path })
}

pub(crate) fn validate_project_repo_path_blocking(
    raw: &str,
    data_dir: Option<&Path>,
) -> Result<String, EngineError> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(invalid_path(
            "Enter an absolute folder path on this computer.",
        ));
    }
    let path = PathBuf::from(raw);
    if !path.is_absolute() {
        return Err(invalid_path(
            "Enter an absolute folder path on this computer.",
        ));
    }
    let canonical = fs::canonicalize(&path)
        .map(strip_verbatim_prefix)
        .map_err(|err| project_io_error(&err))?;
    let metadata = fs::metadata(&canonical).map_err(|err| project_io_error(&err))?;
    if !metadata.is_dir() {
        return Err(coded(
            "not_a_directory",
            "That path is a file, not a folder.",
        ));
    }
    if let Some(message) = protection_message(&canonical, data_dir) {
        return Err(coded("protected_path", message));
    }
    utf8_path_string(&canonical).ok_or_else(|| invalid_path(INVALID_TEXT_PATH_MESSAGE))
}

pub(crate) async fn acquire_fs_io_permit(
    gate: &Arc<tokio::sync::Semaphore>,
) -> EngineResult<tokio::sync::OwnedSemaphorePermit> {
    match tokio::time::timeout(FS_GATE_WAIT, gate.clone().acquire_owned()).await {
        Ok(Ok(permit)) => Ok(permit),
        Ok(Err(_)) => Err(EngineError::InvalidState(
            "filesystem I/O gate is closed".into(),
        )),
        Err(_) => Err(coded("timeout", FS_BUSY_MESSAGE)),
    }
}

pub(crate) async fn run_gated_fs<T, F>(
    gate: Arc<tokio::sync::Semaphore>,
    timeout_duration: Duration,
    timeout_message: &'static str,
    work: F,
) -> EngineResult<T>
where
    T: Send + 'static,
    F: FnOnce() -> EngineResult<T> + Send + 'static,
{
    let permit = acquire_fs_io_permit(&gate).await?;
    let task = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    });
    match tokio::time::timeout(timeout_duration, task).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(EngineError::InvalidState("filesystem worker failed".into())),
        Err(_) => Err(coded("timeout", timeout_message)),
    }
}

pub(crate) async fn normalize_project_repo_path(
    input: Option<String>,
    data_dir: Option<PathBuf>,
    gate: Arc<tokio::sync::Semaphore>,
    blank_means_absent: bool,
) -> EngineResult<Option<String>> {
    let Some(raw) = input else {
        return Ok(None);
    };
    if raw.trim().is_empty() {
        if blank_means_absent {
            return Ok(None);
        }
        return Err(invalid_path(
            "Enter an absolute folder path on this computer.",
        ));
    }
    let canonical = run_gated_fs(
        gate,
        PROJECT_PATH_TIMEOUT,
        "OpenSUI couldn't validate that folder in time.",
        move || validate_project_repo_path_blocking(&raw, data_dir.as_deref()),
    )
    .await?;
    Ok(Some(canonical))
}

impl OrchestratorEngine {
    pub async fn browse_directory(&self, req: BrowseDirRequest) -> EngineResult<BrowseDirResponse> {
        let home = process_home_dir();
        run_gated_fs(
            self.fs_io_gate.clone(),
            BROWSE_TIMEOUT,
            "OpenSUI couldn't list that folder in time.",
            move || browse_dir_with_home(req, home.as_deref()),
        )
        .await
    }

    pub async fn discover_projects(&self) -> EngineResult<DiscoverProjectsResponse> {
        self.discover_projects_with_budgets(DiscoverBudgets::default())
            .await
    }

    pub(crate) async fn discover_projects_with_budgets(
        &self,
        budgets: DiscoverBudgets,
    ) -> EngineResult<DiscoverProjectsResponse> {
        let existing_project_paths = self
            .db()
            .list_projects()
            .await?
            .into_iter()
            .filter_map(|project| {
                project.repo_path.map(|path| ExistingProjectPath {
                    id: project.id,
                    path,
                })
            })
            .collect::<Vec<_>>();
        let home = process_home_dir();
        let data_dir = self.opensui_data_dir();
        run_gated_fs(
            self.fs_io_gate.clone(),
            DISCOVER_TIMEOUT,
            "OpenSUI couldn't scan for projects in time.",
            move || {
                Ok(discover_projects_in_home(
                    home.as_deref(),
                    data_dir.as_deref(),
                    &existing_project_paths,
                    budgets,
                ))
            },
        )
        .await
    }

    pub async fn make_directory(&self, req: MakeDirRequest) -> EngineResult<MakeDirResponse> {
        let home = process_home_dir();
        let data_dir = self.opensui_data_dir();
        run_gated_fs(
            self.fs_io_gate.clone(),
            MKDIR_TIMEOUT,
            "OpenSUI couldn't create that folder in time.",
            move || make_dir_with_home(req, home.as_deref(), data_dir.as_deref()),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_git_repo(path: &Path, head: &str) {
        let git = path.join(".git");
        fs::create_dir_all(&git).unwrap();
        fs::write(git.join("HEAD"), head).unwrap();
    }

    /// A minimal but structurally real git directory: HEAD, objects/ and refs/.
    fn write_real_git_dir(git_dir: &Path, bare: bool) {
        fs::create_dir_all(git_dir.join("objects")).unwrap();
        fs::create_dir_all(git_dir.join("refs/heads")).unwrap();
        fs::write(git_dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(
            git_dir.join("config"),
            format!("[core]\n\trepositoryformatversion = 0\n\tbare = {bare}\n"),
        )
        .unwrap();
    }

    #[test]
    fn bare_git_dirs_and_paths_inside_git_dirs_are_not_work_trees() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let branch = |dir: &Path| nearest_git_worktree_info(dir).and_then(|info| info.branch);

        // A bare repository stored as `<container>/.git` (for example `git clone --bare url .git`).
        let container = root.join("container");
        write_real_git_dir(&container.join(".git"), true);
        fs::create_dir_all(container.join("docs")).unwrap();
        assert!(git_worktree_info(&container).is_none());
        assert!(nearest_git_worktree_info(&container).is_none());
        assert!(nearest_git_worktree_info(&container.join("docs")).is_none());
        assert!(nearest_git_worktree_info(&container.join(".git/objects")).is_none());

        // An ordinary repository: its work tree counts, its git directory does not.
        let repo = root.join("repo");
        write_real_git_dir(&repo.join(".git"), false);
        fs::create_dir_all(repo.join("src")).unwrap();
        assert_eq!(branch(&repo.join("src")), Some("main".to_string()));
        assert!(nearest_git_worktree_info(&repo.join(".git")).is_none());
        assert!(nearest_git_worktree_info(&repo.join(".git/objects")).is_none());

        // A bare repository not named `.git`, nested inside another work tree.
        let nested_bare = repo.join("vendor/mirror.git");
        write_real_git_dir(&nested_bare, true);
        assert!(nearest_git_worktree_info(&nested_bare).is_none());
        assert!(nearest_git_worktree_info(&nested_bare.join("refs/heads")).is_none());

        // A checkout whose own root folder is named `.git` is still a work tree.
        let odd_root = root.join("odd/.git");
        write_real_git_dir(&odd_root.join(".git"), false);
        fs::create_dir_all(odd_root.join("src")).unwrap();
        assert_eq!(branch(&odd_root.join("src")), Some("main".to_string()));

        // A plain folder that merely happens to be called `.git` inside a work tree.
        let plain = repo.join("src/.git/notes");
        fs::create_dir_all(&plain).unwrap();
        assert!(nearest_git_worktree_info(&plain).is_some());
    }

    #[test]
    fn git_integers_use_a_32_bit_range_like_git_booleans() {
        assert_eq!(parse_git_int("2147483647"), Some(2_147_483_647));
        assert_eq!(parse_git_int("-2147483648"), Some(-2_147_483_648));
        assert_eq!(parse_git_int("2147483648"), None);
        assert_eq!(parse_git_int("2097152k"), None);
        assert_eq!(parse_git_int("2g"), None);
        assert_eq!(parse_git_int("1k"), Some(1024));
        assert_eq!(parse_git_int("-0"), Some(0));
        assert_eq!(parse_git_int("0x"), None);
        assert_eq!(parse_git_int(""), None);
        assert_eq!(parse_git_int(&"9".repeat(4096)), None);
    }

    #[cfg(unix)]
    #[test]
    fn git_head_may_block_follows_symlinks_and_the_ref_head_points_to() {
        let temp = tempfile::tempdir().unwrap();
        let mkfifo = |path: &Path| {
            assert!(std::process::Command::new("mkfifo")
                .arg(path)
                .status()
                .unwrap()
                .success());
        };

        // HEAD is a symlink to a FIFO.
        let linked = temp.path().join("linked/.git");
        fs::create_dir_all(&linked).unwrap();
        mkfifo(&temp.path().join("fifo-target"));
        std::os::unix::fs::symlink(temp.path().join("fifo-target"), linked.join("HEAD")).unwrap();
        assert!(git_head_may_block(&linked));

        // HEAD is text, but the branch ref it names is a FIFO.
        let textual = temp.path().join("textual/.git");
        fs::create_dir_all(textual.join("refs/heads")).unwrap();
        fs::write(textual.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        mkfifo(&textual.join("refs/heads/main"));
        assert!(git_head_may_block(&textual));

        // An ordinary repository is safe to hand to git.
        let plain = temp.path().join("plain/.git");
        fs::create_dir_all(plain.join("refs/heads")).unwrap();
        fs::write(plain.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(plain.join("refs/heads/main"), "0".repeat(40)).unwrap();
        assert!(!git_head_may_block(&plain));
    }

    #[test]
    fn reftable_placeholder_and_missing_gitfile_targets_are_not_branches_or_repos() {
        let temp = tempfile::tempdir().unwrap();
        let reftable = temp.path().join("reftable");
        write_git_repo(&reftable, "ref: refs/heads/.invalid\n");
        assert_eq!(
            git_worktree_info(&reftable).map(|info| info.branch),
            Some(None)
        );

        let orphan = temp.path().join("orphan");
        fs::create_dir_all(&orphan).unwrap();
        fs::write(orphan.join(".git"), "gitdir: ../missing-git-dir\n").unwrap();
        assert!(git_worktree_info(&orphan).is_none());
    }

    #[test]
    fn git_bare_flag_follows_git_boolean_rules() {
        let temp = tempfile::tempdir().unwrap();
        let cases = [
            ("[core]\n\tbare\n", true),
            ("[core]\n\tbare =\n", false),
            ("[core]\n\tBare = Yes ; comment\n", true),
            ("[core]\n\tbare = true\n\tbare = false\n", false),
            ("[remote \"origin\"]\n\tbare = true\n", false),
            ("[CORE]\n\tbare = on\n", true),
            ("[core]\n\tbare = 2\n", true),
            ("[core]\n\tbare = 0\n", false),
            ("[core]\n\tbare = 0x1\n", true),
            ("[core]\n\tbare = \"0x1\"\n", true),
            ("[core]\n\tbare = 1k\n", true),
            ("[core]\n\tbare = 00\n", false),
            ("[core]\n\tbare = 0x0\n", false),
            ("[core]\n\tbare = maybe\n", false),
        ];
        for (index, (config, expected)) in cases.iter().enumerate() {
            let git_dir = temp.path().join(format!("case-{index}"));
            fs::create_dir_all(&git_dir).unwrap();
            fs::write(git_dir.join("config"), config).unwrap();
            assert_eq!(git_dir_is_bare(&git_dir), *expected, "config {config:?}");
        }
        assert!(!git_dir_is_bare(&temp.path().join("missing")));
    }

    fn coded_code(err: &EngineError) -> &'static str {
        match err {
            EngineError::Coded(coded) => coded.code,
            other => panic!("expected coded error, got {other:?}"),
        }
    }

    fn browse_request(path: Option<String>, show_hidden: bool) -> BrowseDirRequest {
        BrowseDirRequest { path, show_hidden }
    }

    fn filesystem_root_path() -> PathBuf {
        #[cfg(windows)]
        {
            let current = std::env::current_dir().unwrap();
            let mut root = PathBuf::new();
            for component in current.components() {
                root.push(component.as_os_str());
                if matches!(component, std::path::Component::RootDir) {
                    break;
                }
            }
            assert!(root.is_absolute());
            root
        }
        #[cfg(not(windows))]
        {
            PathBuf::from("/")
        }
    }

    fn missing_absolute_path(relative: &str) -> String {
        filesystem_root_path()
            .join(relative)
            .to_string_lossy()
            .into_owned()
    }

    /// Canonicalize exactly the way production paths are reported: on Windows
    /// `std::fs::canonicalize` returns verbatim `\\?\`-prefixed paths while
    /// engine responses go through `strip_verbatim_prefix`.
    fn canonical_text(path: &Path) -> String {
        strip_verbatim_prefix(fs::canonicalize(path).unwrap())
            .to_string_lossy()
            .into_owned()
    }

    #[test]
    fn browse_expands_home_and_lists_directories_only_sorted() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(home.join("zulu")).unwrap();
        fs::create_dir_all(home.join("Alpha")).unwrap();
        fs::create_dir_all(home.join("middle")).unwrap();
        fs::write(home.join("file.txt"), "not a directory").unwrap();

        let response =
            browse_dir_with_home(browse_request(Some("~".into()), false), Some(&home)).unwrap();
        assert_eq!(response.path, canonical_text(&home));
        assert_eq!(response.display_path, "~");
        assert_eq!(
            response
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Alpha", "middle", "zulu"]
        );
        assert!(!response.truncated);
        #[cfg(windows)]
        assert!(
            !response.roots.is_empty()
                && response
                    .roots
                    .iter()
                    .all(|root| root.ends_with(":\\") || root.starts_with("\\\\"))
        );
        #[cfg(not(windows))]
        assert_eq!(response.roots, vec!["/".to_string()]);
    }

    #[test]
    fn browse_rejects_invalid_missing_and_file_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let file = home.join("file.txt");
        fs::write(&file, "x").unwrap();

        for path in ["relative/path", "~other", "~/\\escape"] {
            let err = browse_dir_with_home(browse_request(Some(path.into()), false), Some(&home))
                .unwrap_err();
            assert_eq!(coded_code(&err), "invalid_path", "{path}");
        }
        let err = browse_dir_with_home(
            browse_request(
                Some(missing_absolute_path("definitely/missing/opensui")),
                false,
            ),
            Some(&home),
        )
        .unwrap_err();
        assert_eq!(coded_code(&err), "folder_not_found");
        let err = browse_dir_with_home(
            browse_request(Some(file.to_string_lossy().to_string()), false),
            Some(&home),
        )
        .unwrap_err();
        assert_eq!(coded_code(&err), "not_a_directory");
        let err = browse_dir_with_home(
            browse_request(Some(format!("{}\0x", home.display())), false),
            Some(&home),
        )
        .unwrap_err();
        assert_eq!(coded_code(&err), "invalid_path");
    }

    #[cfg(unix)]
    #[test]
    fn browse_reports_permission_denied_for_unreadable_directory() {
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let locked = tmp.path().join("locked");
        fs::create_dir_all(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let err = browse_dir_with_home(
            browse_request(Some(locked.to_string_lossy().to_string()), false),
            Some(tmp.path()),
        )
        .unwrap_err();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(coded_code(&err), "permission_denied");
    }

    #[cfg(unix)]
    #[test]
    fn browse_filters_hidden_marks_symlinks_and_reads_git_metadata() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let root = home.join("browseroot");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(root.join("visible")).unwrap();
        fs::create_dir_all(root.join(".hidden")).unwrap();
        fs::create_dir_all(root.join("target-dir")).unwrap();
        symlink(root.join("target-dir"), root.join("linked")).unwrap();
        write_git_repo(&root.join("visible"), "ref: refs/heads/feature/browse\n");

        let response = browse_dir_with_home(
            browse_request(Some(root.to_string_lossy().to_string()), false),
            Some(&home),
        )
        .unwrap();
        assert!(!response.entries.iter().any(|entry| entry.name == ".hidden"));
        let linked = response
            .entries
            .iter()
            .find(|entry| entry.name == "linked")
            .unwrap();
        assert!(linked.is_symlink);
        assert!(linked.path.ends_with("linked"));
        let visible = response
            .entries
            .iter()
            .find(|entry| entry.name == "visible")
            .unwrap();
        assert!(visible.is_git_repo);
        assert_eq!(visible.git_branch.as_deref(), Some("feature/browse"));

        let response = browse_dir_with_home(
            browse_request(Some(root.to_string_lossy().to_string()), true),
            Some(&home),
        )
        .unwrap();
        let hidden = response
            .entries
            .iter()
            .find(|entry| entry.name == ".hidden")
            .unwrap();
        assert!(hidden.hidden);
    }

    #[test]
    fn browse_reads_git_dir_relative_gitfile_and_detached_head() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();

        let repo = home.join("repo");
        write_git_repo(&repo, "ref: refs/heads/main\n");
        let response = browse_dir_with_home(
            browse_request(Some(repo.to_string_lossy().to_string()), false),
            Some(&home),
        )
        .unwrap();
        assert!(response.is_git_repo);
        assert_eq!(response.git_branch.as_deref(), Some("main"));

        let linked_repo = home.join("linked-repo");
        fs::create_dir_all(&linked_repo).unwrap();
        let actual_git = home.join("actual-git");
        fs::create_dir_all(&actual_git).unwrap();
        fs::write(actual_git.join("HEAD"), "ref: refs/heads/worktree\n").unwrap();
        fs::write(linked_repo.join(".git"), "gitdir: ../actual-git\n").unwrap();
        let response = browse_dir_with_home(
            browse_request(Some(linked_repo.to_string_lossy().to_string()), false),
            Some(&home),
        )
        .unwrap();
        assert!(response.is_git_repo);
        assert_eq!(response.git_branch.as_deref(), Some("worktree"));

        let detached = home.join("detached");
        write_git_repo(&detached, "0123456789abcdef0123456789abcdef01234567\n");
        let response = browse_dir_with_home(
            browse_request(Some(detached.to_string_lossy().to_string()), false),
            Some(&home),
        )
        .unwrap();
        assert!(response.is_git_repo);
        assert_eq!(response.git_branch, None);
    }

    #[test]
    fn browse_caps_entries_at_two_thousand_after_case_insensitive_sort() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        for index in 0..2_005 {
            fs::create_dir(home.join(format!("dir_{index:05}"))).unwrap();
        }
        let response =
            browse_dir_with_home(browse_request(Some("~".into()), false), Some(&home)).unwrap();
        assert!(response.truncated);
        assert_eq!(response.entries.len(), 2_000);
        assert_eq!(response.entries[0].name, "dir_00000");
        assert_eq!(response.entries[1_999].name, "dir_01999");
    }

    fn mkdir_request(parent: &Path, name: &str) -> MakeDirRequest {
        MakeDirRequest {
            parent: parent.to_string_lossy().to_string(),
            name: name.to_string(),
        }
    }

    #[test]
    fn mkdir_creates_exactly_one_directory_and_trims_name() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let parent = home.join("parent");
        fs::create_dir_all(&parent).unwrap();
        let response =
            make_dir_with_home(mkdir_request(&parent, "  child  "), Some(&home), None).unwrap();
        assert!(parent.join("child").is_dir());
        assert_eq!(response.path, canonical_text(&parent.join("child")));
        let err =
            make_dir_with_home(mkdir_request(&parent, "child"), Some(&home), None).unwrap_err();
        assert_eq!(coded_code(&err), "already_exists");
    }

    #[test]
    fn mkdir_rejects_every_invalid_name_class() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let mut names = vec![
            "".to_string(),
            "   ".to_string(),
            ".".to_string(),
            "..".to_string(),
            "a/b".to_string(),
            "a\\b".to_string(),
            "a\0b".to_string(),
            "line\nfeed".to_string(),
            "x".repeat(256),
        ];
        for ch in ['<', '>', ':', '"', '|', '?', '*'] {
            names.push(format!("a{ch}b"));
        }
        for name in names {
            let err =
                make_dir_with_home(mkdir_request(&home, &name), Some(&home), None).unwrap_err();
            assert_eq!(coded_code(&err), "invalid_name", "{name:?}");
        }
    }

    #[test]
    fn mkdir_rejects_missing_file_and_protected_parents() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let missing = home.join("missing");
        let err =
            make_dir_with_home(mkdir_request(&missing, "child"), Some(&home), None).unwrap_err();
        assert_eq!(coded_code(&err), "folder_not_found");

        let file = home.join("file");
        fs::write(&file, "x").unwrap();
        let err = make_dir_with_home(mkdir_request(&file, "child"), Some(&home), None).unwrap_err();
        assert_eq!(coded_code(&err), "invalid_path");

        let err = make_dir_with_home(
            mkdir_request(&filesystem_root_path(), "opensui-root-test"),
            Some(&home),
            None,
        )
        .unwrap_err();
        assert_eq!(coded_code(&err), "protected_path");

        let data = home.join("daemon-data");
        fs::create_dir_all(&data).unwrap();
        let err = make_dir_with_home(mkdir_request(&data, "child"), Some(&home), Some(&data))
            .unwrap_err();
        assert_eq!(coded_code(&err), "protected_path");
    }

    #[test]
    fn discover_finds_repos_at_depths_one_through_four_only() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let depth1 = home.join("repo1");
        let depth2 = home.join("a/repo2");
        let depth3 = home.join("a/b/repo3");
        let depth4 = home.join("a/b/c/repo4");
        let depth5 = home.join("a/b/c/d/repo5");
        for path in [&depth1, &depth2, &depth3, &depth4, &depth5] {
            write_git_repo(path, "ref: refs/heads/main\n");
        }

        let response =
            discover_projects_in_home(Some(&home), None, &[], DiscoverBudgets::default());
        let paths = response
            .candidates
            .iter()
            .map(|candidate| candidate.path.clone())
            .collect::<Vec<_>>();
        for expected in [&depth1, &depth2, &depth3, &depth4] {
            let canonical = canonical_text(expected);
            assert!(
                paths.contains(&canonical),
                "missing {canonical} in {paths:?}"
            );
        }
        let depth5 = canonical_text(&depth5);
        assert!(!paths.contains(&depth5));
        assert!(!response.truncated);
        assert_eq!(response.roots_scanned, vec!["~".to_string()]);
    }

    #[cfg(unix)]
    #[test]
    fn discover_honours_skip_lists_nested_repos_data_dir_and_symlinks() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let outer = home.join("outer");
        write_git_repo(&outer, "ref: refs/heads/main\n");
        write_git_repo(&outer.join("inner"), "ref: refs/heads/inner\n");
        write_git_repo(
            &home.join("node_modules/skipped"),
            "ref: refs/heads/skipped\n",
        );
        write_git_repo(&home.join("target/skipped"), "ref: refs/heads/skipped\n");
        write_git_repo(&home.join(".hidden/skipped"), "ref: refs/heads/skipped\n");
        let data = home.join("daemon-data");
        write_git_repo(&data.join("inside"), "ref: refs/heads/skipped\n");
        symlink(home.join("outer"), home.join("symlinked")).unwrap();
        symlink(home.join("loop-b"), home.join("loop-a")).unwrap();
        symlink(home.join("loop-a"), home.join("loop-b")).unwrap();

        let response =
            discover_projects_in_home(Some(&home), Some(&data), &[], DiscoverBudgets::default());
        let paths = response
            .candidates
            .iter()
            .map(|candidate| candidate.path.clone())
            .collect::<Vec<_>>();
        assert_eq!(paths.len(), 1, "{paths:?}");
        assert_eq!(paths[0], canonical_text(&outer));
    }

    #[test]
    fn discover_marks_existing_projects_budget_truncation_and_sort_order() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let older = home.join("older");
        let newer = home.join("newer");
        let no_activity = home.join("no-activity");
        for path in [&older, &newer, &no_activity] {
            write_git_repo(path, "ref: refs/heads/main\n");
        }
        std::thread::sleep(Duration::from_millis(15));
        fs::write(older.join(".git/index"), "old").unwrap();
        std::thread::sleep(Duration::from_millis(15));
        fs::write(newer.join(".git/index"), "new").unwrap();
        fs::remove_file(no_activity.join(".git/HEAD")).unwrap();

        let newer_canonical = canonical_text(&newer);
        let response = discover_projects_in_home(
            Some(&home),
            None,
            &[ExistingProjectPath {
                id: "prj_existing".into(),
                path: newer_canonical.clone(),
            }],
            DiscoverBudgets::default(),
        );
        assert_eq!(response.candidates.len(), 3);
        assert_eq!(response.candidates[0].path, newer_canonical);
        assert_eq!(
            response.candidates[0].existing_project_id.as_deref(),
            Some("prj_existing")
        );
        assert_eq!(response.candidates[1].name, "older");
        assert_eq!(response.candidates[2].name, "no-activity");
        assert!(response.candidates[2].last_activity_at.is_none());

        let truncated = discover_projects_in_home(
            Some(&home),
            None,
            &[],
            DiscoverBudgets {
                max_candidates: 1,
                ..DiscoverBudgets::default()
            },
        );
        assert!(truncated.truncated);
        assert_eq!(truncated.candidates.len(), 1);

        let visited_truncated = discover_projects_in_home(
            Some(&home),
            None,
            &[],
            DiscoverBudgets {
                max_dirs_visited: 1,
                ..DiscoverBudgets::default()
            },
        );
        assert!(visited_truncated.truncated);
    }

    #[test]
    fn browse_and_mkdir_preserve_nonblank_whitespace_exactly() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let exact = home.join("exact");
        // Win32 directory APIs strip trailing ASCII spaces (`"exact "`) unless using
        // verbatim Win32 paths, while internal whitespace is preserved literally.
        let space_name = if cfg!(windows) {
            "exact  space"
        } else {
            "exact "
        };
        let exact_space = home.join(space_name);
        fs::create_dir_all(exact.join("inside-normal")).unwrap();
        fs::create_dir_all(exact_space.join("inside-space")).unwrap();

        let response = browse_dir_with_home(
            browse_request(Some(exact_space.to_string_lossy().to_string()), false),
            Some(&home),
        )
        .unwrap();
        assert_eq!(response.display_path, format!("~/{space_name}"));
        assert_eq!(
            response
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["inside-space"]
        );

        let leading = format!(" {}", home.display());
        let err =
            browse_dir_with_home(browse_request(Some(leading), false), Some(&home)).unwrap_err();
        assert_eq!(coded_code(&err), "invalid_path");

        let response = make_dir_with_home(
            mkdir_request(&exact_space, "created-in-exact-space"),
            Some(&home),
            None,
        )
        .unwrap();
        assert!(exact_space.join("created-in-exact-space").is_dir());
        assert_eq!(
            response.path,
            canonical_text(&exact_space.join("created-in-exact-space"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn fifo_git_head_is_repo_without_branch_and_reads_stay_prompt() {
        use std::os::unix::ffi::OsStrExt;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let repo = home.join("fifo-repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let fifo = repo.join(".git/HEAD");
        let fifo_c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);

        let started = Instant::now();
        for _ in 0..20 {
            let response = browse_dir_with_home(
                browse_request(Some(repo.to_string_lossy().to_string()), false),
                Some(&home),
            )
            .unwrap();
            assert!(response.is_git_repo);
            assert_eq!(response.git_branch, None);
        }
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "20 FIFO browses took {:?}",
            started.elapsed()
        );

        let started = Instant::now();
        for _ in 0..20 {
            let response =
                discover_projects_in_home(Some(&home), None, &[], DiscoverBudgets::default());
            let candidate = response
                .candidates
                .iter()
                .find(|candidate| candidate.name == "fifo-repo")
                .unwrap();
            assert_eq!(candidate.git_branch, None);
        }
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "20 FIFO discoveries took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn discover_large_single_directory_enforces_inner_budgets_and_bounded_queue() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let wide = home.join("wide");
        fs::create_dir_all(&wide).unwrap();
        for index in 0..5_000 {
            fs::create_dir(wide.join(format!("child-{index:05}"))).unwrap();
        }

        let started = Instant::now();
        let outcome = discover_projects_scan(
            Some(&home),
            None,
            &[],
            DiscoverBudgets {
                wall_time: Duration::from_millis(1),
                max_dirs_visited: 25,
                max_candidates: 300,
            },
        );
        assert!(outcome.response.truncated);
        assert!(
            outcome.peak_scheduled_dirs <= 25,
            "peak scheduled dirs {}",
            outcome.peak_scheduled_dirs
        );
        assert!(outcome.visited_dirs <= 25);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "large scan took {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_entries_are_skipped_and_canonical_outputs_are_rejected() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let bad_name = OsString::from_vec(b"bad-\xff".to_vec());
        let bad_path = home.join(&bad_name);
        write_git_repo(&bad_path, "ref: refs/heads/nonutf8\n");
        fs::create_dir_all(home.join("visible")).unwrap();

        let response =
            browse_dir_with_home(browse_request(Some("~".into()), false), Some(&home)).unwrap();
        assert_eq!(
            response
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["visible"]
        );
        let response =
            discover_projects_in_home(Some(&home), None, &[], DiscoverBudgets::default());
        assert!(response.candidates.is_empty());

        let alias = home.join("alias-to-nonutf8");
        symlink(&bad_path, &alias).unwrap();
        let err = validate_project_repo_path_blocking(&alias.to_string_lossy(), None).unwrap_err();
        assert_eq!(coded_code(&err), "invalid_path");
        assert!(err.to_string().contains("isn't valid text"));

        let err =
            make_dir_with_home(mkdir_request(&alias, "child"), Some(&home), None).unwrap_err();
        assert_eq!(coded_code(&err), "invalid_path");
    }
}

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const MAX_SSH_CONFIG_BYTES: u64 = 1024 * 1024;
const MAX_INCLUDE_DEPTH: usize = 4;
const PROBE_OUTPUT_LIMIT_BYTES: usize = 32 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const INSTALL_TIMEOUT_BINARY: Duration = Duration::from_secs(180);
const INSTALL_TIMEOUT_SOURCE: Duration = Duration::from_secs(600);
const INSTALL_TAIL_MAX_LINES: usize = 200;
const INSTALL_TAIL_MAX_BYTES: usize = 64 * 1024;
const INSTALL_LINE_MAX_BYTES: usize = 8 * 1024;
const MAX_EMITTED_LOG_LINES: usize = 400;
const MAX_TOTAL_LOG_BYTES: usize = 2 * 1024 * 1024;
const INSTALL_LOG_TRUNCATED_LINE: &str =
    "[opensui] live log stream truncated after 400 lines; showing final tail on completion";
const TUNNEL_STOP_GRACE: Duration = Duration::from_millis(700);
const TUNNEL_STARTUP_TIMEOUT: Duration = Duration::from_secs(8);
const TUNNEL_STARTUP_POLL_INTERVAL: Duration = Duration::from_millis(50);
const TUNNEL_HEALTH_PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const TUNNEL_HEALTH_RESPONSE_LIMIT_BYTES: u64 = 8 * 1024;
const TUNNEL_STDERR_CAPTURE_LIMIT_BYTES: usize = 8 * 1024;
const TUNNEL_STDERR_JOIN_GRACE: Duration = Duration::from_millis(250);
const INSTALL_READER_SHUTDOWN_GRACE: Duration = Duration::from_secs(2);
const BOUNDED_READER_JOIN_GRACE: Duration = Duration::from_millis(250);
const REMOTE_TOKEN_PROBE_TIMEOUT: Duration = Duration::from_secs(12);
const REMOTE_TOKEN_OUTPUT_LIMIT_BYTES: usize = 4 * 1024;
const MIN_REMOTE_DAEMON_TOKEN_BYTES: usize = 32;
const MAX_REMOTE_DAEMON_TOKEN_BYTES: usize = 256;
const DEFAULT_REMOTE_PORT: u16 = 4310;
const OPENSUI_INSTALL_URL: &str =
    "https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh";
const OPENSUI_VERSIONED_INSTALL_URL_PREFIX: &str =
    "https://raw.githubusercontent.com/nexus-tech-th/opensui/";
const OPENSUI_INSTALL_URL_SUFFIX: &str = "/scripts/install.sh";

pub const REMOTE_PROBE_SCRIPT: &str = r#"#!/bin/sh
os=$(uname -s 2>/dev/null || printf 'unknown')
arch=$(uname -m 2>/dev/null || printf 'unknown')

systemd=no
if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
    systemd=yes
fi

bin=no
version=
if command -v opensui >/dev/null 2>&1; then
    bin=yes
    version=$(opensui --version 2>/dev/null | sed -n '1p')
fi

healthy=no
health_body=
if command -v curl >/dev/null 2>&1; then
    health_body=$(curl -fsS --max-time 2 http://127.0.0.1:4310/health 2>/dev/null || printf '')
elif command -v wget >/dev/null 2>&1; then
    health_body=$(wget -qO- --timeout=2 http://127.0.0.1:4310/health 2>/dev/null || printf '')
fi
case $health_body in
    *'"status":"ok"'*|*'"status": "ok"'*) healthy=yes ;;
esac

printf 'OPENSUI_PROBE_OS=%s\n' "$os"
printf 'OPENSUI_PROBE_ARCH=%s\n' "$arch"
printf 'OPENSUI_PROBE_SYSTEMD=%s\n' "$systemd"
printf 'OPENSUI_PROBE_BIN=%s\n' "$bin"
printf 'OPENSUI_PROBE_VERSION=%s\n' "$version"
printf 'OPENSUI_PROBE_DAEMON_HEALTHY=%s\n' "$healthy"
"#;

pub const REMOTE_DAEMON_TOKEN_PROBE_SCRIPT: &str = r#"#!/bin/sh
if [ -z "${HOME:-}" ]; then
    exit 71
fi
tok=${HOME%/}/.opensui/daemon.token
[ ! -L "$tok" ] || exit 72
[ -f "$tok" ] || exit 73
mode=
if command -v stat >/dev/null 2>&1; then
    mode=$(stat -c '%a' "$tok" 2>/dev/null || stat -f '%Lp' "$tok" 2>/dev/null || printf '')
fi
if [ -n "$mode" ]; then
    case $mode in
        *00) ;;
        *) exit 74 ;;
    esac
else
    listing=$(ls -ld "$tok" 2>/dev/null) || exit 75
    case $listing in
        ????------*) ;;
        *) exit 76 ;;
    esac
fi
cat "$tok" 2>/dev/null
"#;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHostEntry {
    pub alias: String,
    pub hostname: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub proxy_jump: Option<String>,
    pub source_file: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshHostProbeResult {
    pub target: String,
    pub reachable: bool,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub has_systemd: bool,
    pub opensui_installed: bool,
    pub opensui_version: Option<String>,
    pub daemon_running: bool,
    pub recommended_mode: String,
    pub error: Option<String>,
    pub hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshInstallRequest {
    pub target: String,
    pub install_service: bool,
    pub version: Option<String>,
    pub from_source: bool,
    pub dry_run: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshInstallResult {
    pub target: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub service_enabled: bool,
    pub log_lines: Vec<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshTunnelInfo {
    pub target: String,
    pub local_port: u16,
    pub remote_port: u16,
    pub local_url: String,
    pub pid: u32,
    pub active: bool,
}

pub fn validate_ssh_target(target: &str) -> Result<(), String> {
    if target.is_empty() {
        return Err("SSH target must not be empty".to_owned());
    }
    if target.len() > 253 {
        return Err("SSH target must not exceed 253 bytes".to_owned());
    }
    if target.starts_with('-') {
        return Err(
            "SSH target must not start with '-' because that can become an ssh option".to_owned(),
        );
    }
    if !target.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'.' | b'_' | b':' | b'@' | b'[' | b']' | b'-')
    }) {
        return Err(
            "SSH target may only contain ASCII letters, digits, '.', '_', ':', '@', '[', ']', and '-'"
                .to_owned(),
        );
    }
    Ok(())
}

pub fn validate_release_version(version: &str) -> Result<(), String> {
    let without_prefix = version
        .strip_prefix('v')
        .ok_or_else(|| "release version must start with 'v'".to_owned())?;
    let (core, prerelease) = match without_prefix.split_once('-') {
        Some((core, prerelease)) => (core, Some(prerelease)),
        None => (without_prefix, None),
    };

    let core_parts: Vec<&str> = core.split('.').collect();
    if core_parts.len() != 3
        || !core_parts
            .iter()
            .all(|part| is_semver_numeric_identifier(part))
    {
        return Err("release version must use v<major>.<minor>.<patch>".to_owned());
    }

    if let Some(prerelease) = prerelease {
        if prerelease.is_empty() {
            return Err("release version prerelease must not be empty".to_owned());
        }
        for identifier in prerelease.split('.') {
            if identifier.is_empty()
                || !identifier
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            {
                return Err(
                    "release version prerelease may only contain dot-separated ASCII alphanumeric identifiers and '-'"
                        .to_owned(),
                );
            }
            if identifier.bytes().all(|byte| byte.is_ascii_digit())
                && !is_semver_numeric_identifier(identifier)
            {
                return Err(
                    "numeric prerelease identifiers must not contain leading zeroes".to_owned(),
                );
            }
        }
    }

    Ok(())
}

fn is_semver_numeric_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| byte.is_ascii_digit())
        && (value == "0" || !value.starts_with('0'))
}

pub fn list_ssh_hosts() -> Result<Vec<SshHostEntry>, String> {
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
        .ok_or_else(|| {
            "could not determine the user home directory for SSH discovery".to_owned()
        })?;
    Ok(discover_ssh_hosts_from_dir(
        &PathBuf::from(home).join(".ssh"),
    ))
}

pub fn discover_ssh_hosts_from_dir(ssh_dir: &Path) -> Vec<SshHostEntry> {
    let ssh_root = absolute_lexical_path(ssh_dir);
    let main_config = ssh_root.join("config");
    if !main_config.is_file() {
        return Vec::new();
    }

    let mut lines = Vec::new();
    let mut visiting = HashSet::new();
    let mut visited = HashSet::new();
    collect_config_lines(
        &main_config,
        &ssh_root,
        0,
        &mut visiting,
        &mut visited,
        &mut lines,
    );
    interpret_config_lines(&lines)
}

#[derive(Debug)]
struct ParsedConfigLine {
    keyword: String,
    args: Vec<String>,
    source_file: PathBuf,
}

fn collect_config_lines(
    path: &Path,
    ssh_root: &Path,
    depth: usize,
    visiting: &mut HashSet<PathBuf>,
    visited: &mut HashSet<PathBuf>,
    output: &mut Vec<ParsedConfigLine>,
) {
    let normalized = absolute_lexical_path(path);
    if visited.contains(&normalized) || !visiting.insert(normalized.clone()) {
        return;
    }

    let metadata = match fs::metadata(&normalized) {
        Ok(metadata) => metadata,
        Err(_) => {
            visiting.remove(&normalized);
            return;
        }
    };
    if !metadata.is_file() || metadata.len() > MAX_SSH_CONFIG_BYTES {
        visiting.remove(&normalized);
        return;
    }
    let content = match fs::read_to_string(&normalized) {
        Ok(content) => content,
        Err(_) => {
            visiting.remove(&normalized);
            return;
        }
    };

    for raw_line in content.lines() {
        let Some((keyword, args)) = parse_config_directive(raw_line) else {
            continue;
        };
        if keyword == "include" {
            if depth < MAX_INCLUDE_DEPTH {
                for include_token in args {
                    for include_path in resolve_include_paths(&include_token, ssh_root) {
                        if include_path_has_symlink_component(ssh_root, &include_path) {
                            continue;
                        }
                        collect_config_lines(
                            &include_path,
                            ssh_root,
                            depth + 1,
                            visiting,
                            visited,
                            output,
                        );
                    }
                }
            }
        } else {
            output.push(ParsedConfigLine {
                keyword,
                args,
                source_file: normalized.clone(),
            });
        }
    }

    visited.insert(normalized.clone());
    visiting.remove(&normalized);
}

fn parse_config_directive(line: &str) -> Option<(String, Vec<String>)> {
    let uncommented = strip_config_comment(line);
    let trimmed = uncommented.trim();
    if trimmed.is_empty() {
        return None;
    }

    let key_end = trimmed
        .find(|character: char| character == '=' || character.is_whitespace())
        .unwrap_or(trimmed.len());
    let keyword = trimmed[..key_end].to_ascii_lowercase();
    if keyword.is_empty() {
        return None;
    }

    let mut rest = &trimmed[key_end..];
    if rest.starts_with('=') {
        rest = &rest[1..];
    } else {
        rest = rest.trim_start();
        if rest.starts_with('=') {
            rest = &rest[1..];
        }
    }
    Some((keyword, split_config_words(rest.trim())))
}

fn strip_config_comment(line: &str) -> String {
    let mut output = String::with_capacity(line.len());
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escaped = false;

    for character in line.chars() {
        if escaped {
            output.push(character);
            escaped = false;
            continue;
        }
        if character == '\\' && !in_single_quote {
            output.push(character);
            escaped = true;
            continue;
        }
        if in_single_quote {
            if character == '\'' {
                in_single_quote = false;
            }
            output.push(character);
            continue;
        }
        if in_double_quote {
            if character == '"' {
                in_double_quote = false;
            }
            output.push(character);
            continue;
        }
        if character == '#' {
            break;
        }
        if character == '\'' {
            in_single_quote = true;
        } else if character == '"' {
            in_double_quote = true;
        }
        output.push(character);
    }
    output
}

fn split_config_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut token_started = false;
    let mut in_single_quote = false;
    let mut in_double_quote = false;
    let mut escaped = false;

    for character in input.chars() {
        if escaped {
            current.push(character);
            token_started = true;
            escaped = false;
            continue;
        }
        if in_single_quote {
            if character == '\'' {
                in_single_quote = false;
            } else {
                current.push(character);
            }
            token_started = true;
            continue;
        }
        if in_double_quote {
            if character == '"' {
                in_double_quote = false;
            } else if character == '\\' {
                escaped = true;
            } else {
                current.push(character);
            }
            token_started = true;
            continue;
        }
        if character == '\'' {
            in_single_quote = true;
            token_started = true;
        } else if character == '"' {
            in_double_quote = true;
            token_started = true;
        } else if character == '\\' {
            escaped = true;
            token_started = true;
        } else if character.is_whitespace() {
            if token_started {
                words.push(std::mem::take(&mut current));
                token_started = false;
            }
        } else {
            current.push(character);
            token_started = true;
        }
    }

    if escaped {
        current.push('\\');
    }
    if token_started {
        words.push(current);
    }
    words
}

fn absolute_lexical_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    normalize_path_lexically(&absolute)
}

fn normalize_path_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

fn resolve_include_paths(include_token: &str, ssh_root: &Path) -> Vec<PathBuf> {
    let Some(candidate) = include_token_to_path(include_token, ssh_root) else {
        return Vec::new();
    };
    if !candidate.starts_with(ssh_root) {
        return Vec::new();
    }

    let Ok(relative) = candidate.strip_prefix(ssh_root) else {
        return Vec::new();
    };
    let has_wildcard = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy()),
            _ => None,
        })
        .any(|part| part.contains('*') || part.contains('?'));
    if !has_wildcard {
        return vec![candidate];
    }

    let components: Vec<OsString> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_os_string()),
            _ => None,
        })
        .collect();
    let mut expanded = Vec::new();
    expand_include_components(ssh_root, ssh_root, &components, &mut expanded);
    expanded.sort();
    expanded
}

fn include_token_to_path(include_token: &str, ssh_root: &Path) -> Option<PathBuf> {
    if include_token.is_empty() || include_token.contains('\0') {
        return None;
    }

    let (path, components_to_check): (PathBuf, Option<PathBuf>) = if include_token == "~" {
        let home = ssh_root.parent()?.to_path_buf();
        (home, None)
    } else if let Some(rest) = include_token.strip_prefix("~/") {
        let home = ssh_root.parent()?.to_path_buf();
        let rest_path = PathBuf::from(rest);
        (home.join(&rest_path), Some(rest_path))
    } else {
        let raw = PathBuf::from(include_token);
        let path = if raw.is_absolute() {
            raw.clone()
        } else {
            ssh_root.join(&raw)
        };
        (path, Some(raw))
    };

    if let Some(components_path) = components_to_check {
        if components_path
            .components()
            .any(|component| matches!(component, Component::ParentDir))
        {
            return None;
        }
    }
    Some(normalize_path_lexically(&path))
}

fn expand_include_components(
    ssh_root: &Path,
    current: &Path,
    components: &[OsString],
    output: &mut Vec<PathBuf>,
) {
    let Some((component, remaining)) = components.split_first() else {
        if current.is_file() {
            output.push(current.to_path_buf());
        }
        return;
    };

    let component_text = component.to_string_lossy();
    if !component_text.contains('*') && !component_text.contains('?') {
        let next = current.join(component);
        if !include_path_has_symlink_component(ssh_root, &next) {
            expand_include_components(ssh_root, &next, remaining, output);
        }
        return;
    }

    let Ok(entries) = fs::read_dir(current) else {
        return;
    };
    let mut matches = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .map(|file_name| wildcard_match(&component_text, &file_name.to_string_lossy()))
                .unwrap_or(false)
        })
        .collect::<Vec<_>>();
    matches.sort();
    for path in matches {
        if include_path_has_symlink_component(ssh_root, &path) {
            continue;
        }
        expand_include_components(ssh_root, &path, remaining, output);
    }
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern = pattern.as_bytes();
    let text = text.as_bytes();
    let (mut pattern_index, mut text_index) = (0, 0);
    let mut star_index = None;
    let mut star_text_index = 0;

    while text_index < text.len() {
        if pattern_index < pattern.len()
            && (pattern[pattern_index] == b'?' || pattern[pattern_index] == text[text_index])
        {
            pattern_index += 1;
            text_index += 1;
        } else if pattern_index < pattern.len() && pattern[pattern_index] == b'*' {
            star_index = Some(pattern_index);
            pattern_index += 1;
            star_text_index = text_index;
        } else if let Some(star) = star_index {
            pattern_index = star + 1;
            star_text_index += 1;
            text_index = star_text_index;
        } else {
            return false;
        }
    }

    while pattern_index < pattern.len() && pattern[pattern_index] == b'*' {
        pattern_index += 1;
    }
    pattern_index == pattern.len()
}

fn include_path_has_symlink_component(ssh_root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(ssh_root) else {
        return true;
    };
    let mut current = ssh_root.to_path_buf();
    for component in relative.components() {
        current.push(component.as_os_str());
        let Ok(metadata) = fs::symlink_metadata(&current) else {
            return false;
        };
        if metadata.file_type().is_symlink() {
            return true;
        }
    }
    false
}

#[derive(Clone, Debug, Default)]
struct SshConfigValues {
    hostname: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    identity_file: Option<String>,
    proxy_jump: Option<String>,
}

impl SshConfigValues {
    fn set_from_directive(&mut self, keyword: &str, args: &[String]) {
        let Some(value) = args.first() else {
            return;
        };
        match keyword {
            "hostname" if self.hostname.is_none() => {
                self.hostname = Some(value.clone());
            }
            "user" if self.user.is_none() => {
                self.user = Some(value.clone());
            }
            "port" if self.port.is_none() => {
                self.port = value.parse::<u16>().ok().filter(|port| *port != 0);
            }
            "identityfile" if self.identity_file.is_none() => {
                self.identity_file = Some(value.clone());
            }
            "proxyjump" if self.proxy_jump.is_none() => {
                self.proxy_jump = Some(value.clone());
            }
            _ => {}
        }
    }

    fn merge_missing(&mut self, fallback: &SshConfigValues) {
        if self.hostname.is_none() {
            self.hostname = fallback.hostname.clone();
        }
        if self.user.is_none() {
            self.user = fallback.user.clone();
        }
        if self.port.is_none() {
            self.port = fallback.port;
        }
        if self.identity_file.is_none() {
            self.identity_file = fallback.identity_file.clone();
        }
        if self.proxy_jump.is_none() {
            self.proxy_jump = fallback.proxy_jump.clone();
        }
    }
}

struct HostBlock {
    patterns: Vec<String>,
    values: SshConfigValues,
    source_file: PathBuf,
}

fn host_pattern_matches(pattern: &str, host: &str) -> bool {
    wildcard_match(&pattern.to_ascii_lowercase(), &host.to_ascii_lowercase())
}

fn host_block_matches(patterns: &[String], host: &str) -> bool {
    let mut matched_positive = false;
    for pattern in patterns {
        if let Some(negative_pattern) = pattern.strip_prefix('!') {
            if host_pattern_matches(negative_pattern, host) {
                return false;
            }
        } else if host_pattern_matches(pattern, host) {
            matched_positive = true;
        }
    }
    matched_positive
}

fn interpret_config_lines(lines: &[ParsedConfigLine]) -> Vec<SshHostEntry> {
    let mut blocks = Vec::new();
    let mut initial_values = SshConfigValues::default();
    let mut current_block: Option<HostBlock> = None;
    let mut in_match_block = false;

    for line in lines {
        if line.keyword == "host" {
            if let Some(block) = current_block.take() {
                blocks.push(block);
            }
            in_match_block = false;
            current_block = Some(HostBlock {
                patterns: line.args.clone(),
                values: SshConfigValues::default(),
                source_file: line.source_file.clone(),
            });
            continue;
        }
        if line.keyword == "match" {
            if let Some(block) = current_block.take() {
                blocks.push(block);
            }
            in_match_block = true;
            continue;
        }
        if in_match_block {
            continue;
        }

        if let Some(block) = current_block.as_mut() {
            block.values.set_from_directive(&line.keyword, &line.args);
        } else {
            initial_values.set_from_directive(&line.keyword, &line.args);
        }
    }
    if let Some(block) = current_block.take() {
        blocks.push(block);
    }

    let mut seen_aliases = HashSet::new();
    let mut entries = Vec::new();
    for block in &blocks {
        for pattern in &block.patterns {
            if pattern.contains('*')
                || pattern.contains('?')
                || pattern.starts_with('!')
                || !seen_aliases.insert(pattern.clone())
            {
                continue;
            }
            let explicit_hostname = block.values.hostname.clone();
            let mut values = initial_values.clone();
            for candidate_block in &blocks {
                if host_block_matches(&candidate_block.patterns, pattern) {
                    values.merge_missing(&candidate_block.values);
                }
            }
            entries.push(SshHostEntry {
                alias: pattern.clone(),
                hostname: explicit_hostname.unwrap_or_else(|| pattern.clone()),
                user: values.user,
                port: values.port,
                identity_file: values.identity_file,
                proxy_jump: values.proxy_jump,
                source_file: block.source_file.clone(),
            });
        }
    }
    entries
}

pub fn probe_ssh_host(target: &str) -> SshHostProbeResult {
    probe_ssh_host_with_ssh_binary(target, Path::new("ssh"))
}

pub fn probe_ssh_host_with_ssh_binary(target: &str, ssh_binary: &Path) -> SshHostProbeResult {
    if let Err(error) = validate_ssh_target(target) {
        return probe_failure_result(
            target,
            error,
            Some(
                "Use an SSH alias from ~/.ssh/config or a user@host value; options and shell syntax are not accepted."
                    .to_owned(),
            ),
        );
    }

    let mut command = Command::new(ssh_binary);
    command
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("ConnectTimeout=8")
        .arg("-o")
        .arg("StrictHostKeyChecking=yes")
        .arg("--")
        .arg(target)
        .arg(REMOTE_PROBE_SCRIPT)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = match run_command_bounded(&mut command, PROBE_TIMEOUT, PROBE_OUTPUT_LIMIT_BYTES) {
        Ok(output) => output,
        Err(error) => {
            return probe_failure_result(
                target,
                format!("failed to launch ssh: {error}"),
                Some(
                    "Install OpenSSH and ensure the `ssh` executable is available on PATH."
                        .to_owned(),
                ),
            );
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let values = parse_probe_key_values(&stdout);
    let has_probe_identity =
        values.contains_key("OPENSUI_PROBE_OS") || values.contains_key("OPENSUI_PROBE_ARCH");
    let exited_successfully = output
        .status
        .as_ref()
        .map(ExitStatus::success)
        .unwrap_or(false);
    let reachable = exited_successfully && has_probe_identity;

    let opensui_version = values
        .get("OPENSUI_PROBE_VERSION")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned);
    let opensui_installed = values
        .get("OPENSUI_PROBE_BIN")
        .map(|value| probe_output_truthy(value))
        .unwrap_or(false);
    let has_systemd = values
        .get("OPENSUI_PROBE_SYSTEMD")
        .map(|value| probe_output_truthy(value))
        .unwrap_or(false);
    let daemon_running = values
        .get("OPENSUI_PROBE_DAEMON_HEALTHY")
        .map(|value| probe_output_truthy(value))
        .unwrap_or(false);

    let error = if output.timed_out {
        Some("SSH probe timed out after 15 seconds".to_owned())
    } else if reachable {
        None
    } else {
        let stderr_summary = first_nonempty_line(&stderr);
        Some(stderr_summary.unwrap_or_else(|| {
            format!(
                "SSH probe failed{}",
                output
                    .status
                    .as_ref()
                    .and_then(|status| status.code())
                    .map(|code| format!(" with exit code {code}"))
                    .unwrap_or_default()
            )
        }))
    };
    let hint = if reachable {
        None
    } else {
        Some(probe_hint_for_failure(target, &stderr, output.timed_out))
    };

    SshHostProbeResult {
        target: target.to_owned(),
        reachable,
        os: values.get("OPENSUI_PROBE_OS").cloned(),
        arch: values.get("OPENSUI_PROBE_ARCH").cloned(),
        has_systemd,
        opensui_installed,
        opensui_version,
        daemon_running,
        recommended_mode: recommended_mode(
            reachable,
            opensui_installed,
            daemon_running,
            has_systemd,
        )
        .to_owned(),
        error,
        hint,
    }
}

fn probe_failure_result(target: &str, error: String, hint: Option<String>) -> SshHostProbeResult {
    SshHostProbeResult {
        target: target.to_owned(),
        reachable: false,
        os: None,
        arch: None,
        has_systemd: false,
        opensui_installed: false,
        opensui_version: None,
        daemon_running: false,
        recommended_mode: "unreachable".to_owned(),
        error: Some(error),
        hint,
    }
}

fn parse_probe_key_values(stdout: &str) -> HashMap<String, String> {
    stdout
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect()
}

fn probe_output_truthy(value: &str) -> bool {
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "" | "0" | "no" | "false" | "off" | "unknown"
    )
}

fn first_nonempty_line(output: &str) -> Option<String> {
    output
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(240).collect())
}

fn probe_hint_for_failure(target: &str, stderr: &str, timed_out: bool) -> String {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("permission denied") || lower.contains("publickey") {
        format!(
            "Authentication failed for `{target}`. Add your public key with `ssh-copy-id {target}`, configure IdentityFile in ~/.ssh/config, or unlock the key in your SSH agent."
        )
    } else if lower.contains("host key verification failed") {
        format!(
            "Host key is not yet in ~/.ssh/known_hosts. Verify the server's fingerprint once in a terminal with `ssh {target}` before probing, installing, or opening a tunnel. If the host key changed unexpectedly, do not trust it until you verify it with the server operator."
        )
    } else if lower.contains("could not resolve hostname")
        || lower.contains("name or service not known")
    {
        format!(
            "`{target}` could not be resolved. Check the HostName in ~/.ssh/config, DNS, Tailscale, or your VPN connection."
        )
    } else if timed_out
        || lower.contains("timed out")
        || lower.contains("no route to host")
        || lower.contains("connection refused")
    {
        format!(
            "`{target}` is unreachable. Confirm the host is powered on, the network/VPN is connected, and TCP port 22 is reachable."
        )
    } else {
        format!(
            "Test the connection in a terminal with `ssh -o BatchMode=yes {target} true`, fix the reported SSH error, then retry."
        )
    }
}

fn recommended_mode(
    reachable: bool,
    opensui_installed: bool,
    daemon_running: bool,
    has_systemd: bool,
) -> &'static str {
    if !reachable {
        "unreachable"
    } else if !opensui_installed {
        "install"
    } else if daemon_running {
        "connect"
    } else if has_systemd {
        "repair-service"
    } else {
        "inspect-daemon"
    }
}

struct BoundedCommandOutput {
    status: Option<ExitStatus>,
    timed_out: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

#[cfg(unix)]
fn is_executable_file_busy(error: &io::Error) -> bool {
    error.raw_os_error() == Some(libc::ETXTBSY)
}

#[cfg(not(unix))]
fn is_executable_file_busy(_error: &io::Error) -> bool {
    false
}

fn spawn_command_with_executable_busy_retry(command: &mut Command) -> io::Result<Child> {
    for attempt in 0..=20 {
        match command.spawn() {
            Err(error) if is_executable_file_busy(&error) && attempt < 20 => {
                thread::sleep(Duration::from_millis(2));
            }
            result => return result,
        }
    }
    unreachable!("the retry loop always returns after the final spawn attempt")
}

fn run_command_bounded(
    command: &mut Command,
    timeout: Duration,
    output_limit: usize,
) -> io::Result<BoundedCommandOutput> {
    configure_isolated_process_group(command);
    let mut child = spawn_command_with_executable_busy_retry(command)?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = stdout.map(|pipe| spawn_bounded_reader(pipe, output_limit));
    let stderr_reader = stderr.map(|pipe| spawn_bounded_reader(pipe, output_limit));

    let (status, timed_out) = wait_child_with_timeout(&mut child, timeout)?;
    if !timed_out {
        signal_child_process_group_kill(&child);
    }
    let stdout = stdout_reader
        .map(|reader| finish_bounded_reader(reader, BOUNDED_READER_JOIN_GRACE))
        .unwrap_or_default();
    let stderr = stderr_reader
        .map(|reader| finish_bounded_reader(reader, BOUNDED_READER_JOIN_GRACE))
        .unwrap_or_default();
    Ok(BoundedCommandOutput {
        status,
        timed_out,
        stdout,
        stderr,
    })
}

struct BoundedReaderCapture {
    buffer: Arc<Mutex<Vec<u8>>>,
    done_rx: mpsc::Receiver<()>,
}

fn spawn_bounded_reader<R>(mut reader: R, limit: usize) -> BoundedReaderCapture
where
    R: Read + Send + 'static,
{
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let shared = Arc::clone(&buffer);
    let (done_tx, done_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut chunk = [0_u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => {
                    let mut retained = shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let remaining = limit.saturating_sub(retained.len());
                    if remaining > 0 {
                        retained.extend_from_slice(&chunk[..read.min(remaining)]);
                    }
                }
                Err(_) => break,
            }
        }
        zeroize_bytes(&mut chunk);
        let _ = done_tx.send(());
    });
    BoundedReaderCapture { buffer, done_rx }
}

fn finish_bounded_reader(capture: BoundedReaderCapture, grace: Duration) -> Vec<u8> {
    let _ = capture.done_rx.recv_timeout(grace);
    let mut retained = capture
        .buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let output = retained.clone();
    zeroize_bytes(retained.as_mut_slice());
    output
}

fn wait_child_with_timeout(
    child: &mut Child,
    timeout: Duration,
) -> io::Result<(Option<ExitStatus>, bool)> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok((Some(status), false));
        }
        if started.elapsed() >= timeout {
            signal_child_process_group_kill(child);
            let _ = child.kill();
            let status = child.wait()?;
            return Ok((Some(status), true));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

struct ZeroizingToken(String);

impl ZeroizingToken {
    fn as_str(&self) -> &str {
        &self.0
    }
}

impl Drop for ZeroizingToken {
    fn drop(&mut self) {
        zeroize_string(&mut self.0);
    }
}

fn zeroize_string(value: &mut String) {
    unsafe {
        zeroize_bytes(value.as_mut_vec());
    }
}

fn zeroize_bytes(bytes: &mut [u8]) {
    for byte in bytes.iter_mut() {
        unsafe {
            std::ptr::write_volatile(byte, 0);
        }
    }
    std::hint::black_box(bytes.as_ptr());
}

fn fetch_remote_daemon_token(target: &str, ssh_binary: &Path) -> Result<ZeroizingToken, String> {
    let mut command = Command::new(ssh_binary);
    command
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("StrictHostKeyChecking=yes")
        .arg("-o")
        .arg("ConnectTimeout=10")
        .arg("--")
        .arg(target)
        .arg(REMOTE_DAEMON_TOKEN_PROBE_SCRIPT)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = run_command_bounded(
        &mut command,
        REMOTE_TOKEN_PROBE_TIMEOUT,
        REMOTE_TOKEN_OUTPUT_LIMIT_BYTES,
    )
    .map_err(|_| "failed to launch ssh while reading the remote OpenSUI daemon token".to_owned())?;
    if output.timed_out {
        return Err(
            "timed out while reading the remote OpenSUI daemon token over authenticated SSH"
                .to_owned(),
        );
    }
    let exit_code = output.status.and_then(|status| status.code());
    if exit_code != Some(0) {
        let detail = exit_code
            .map(|code| format!(" (remote probe exit code {code})"))
            .unwrap_or_default();
        return Err(format!(
            "the remote OpenSUI daemon token could not be read securely{detail}; ensure OpenSUI is installed on the remote host and ~/.opensui/daemon.token is a regular owner-only file"
        ));
    }
    parse_remote_daemon_token(output.stdout)
}

fn parse_remote_daemon_token(stdout: Vec<u8>) -> Result<ZeroizingToken, String> {
    let mut raw = match String::from_utf8(stdout) {
        Ok(raw) => raw,
        Err(error) => {
            let mut bytes = error.into_bytes();
            zeroize_bytes(&mut bytes);
            return Err(invalid_remote_daemon_token_error());
        }
    };
    let trimmed = raw.trim();
    let valid = (MIN_REMOTE_DAEMON_TOKEN_BYTES..=MAX_REMOTE_DAEMON_TOKEN_BYTES)
        .contains(&trimmed.len())
        && trimmed.bytes().all(|byte| byte.is_ascii_graphic());
    if !valid {
        zeroize_string(&mut raw);
        return Err(invalid_remote_daemon_token_error());
    }

    let token = ZeroizingToken(trimmed.to_owned());
    zeroize_string(&mut raw);
    Ok(token)
}

fn invalid_remote_daemon_token_error() -> String {
    "the remote OpenSUI daemon token is missing, empty, or malformed; run `opensui init` on the remote host to repair it"
        .to_owned()
}

pub fn install_opensui_over_ssh<F>(
    request: &SshInstallRequest,
    on_log: F,
) -> Result<SshInstallResult, String>
where
    F: FnMut(&str, &str),
{
    let timeout = if request.from_source {
        INSTALL_TIMEOUT_SOURCE
    } else {
        INSTALL_TIMEOUT_BINARY
    };
    install_opensui_over_ssh_internal(request, Path::new("ssh"), timeout, on_log)
}

pub fn install_opensui_over_ssh_with_ssh_binary<F>(
    request: &SshInstallRequest,
    ssh_binary: &Path,
    on_log: F,
) -> Result<SshInstallResult, String>
where
    F: FnMut(&str, &str),
{
    let timeout = if request.from_source {
        INSTALL_TIMEOUT_SOURCE
    } else {
        INSTALL_TIMEOUT_BINARY
    };
    install_opensui_over_ssh_internal(request, ssh_binary, timeout, on_log)
}

fn install_opensui_over_ssh_internal<F>(
    request: &SshInstallRequest,
    ssh_binary: &Path,
    timeout: Duration,
    mut on_log: F,
) -> Result<SshInstallResult, String>
where
    F: FnMut(&str, &str),
{
    validate_ssh_target(&request.target)?;
    if let Some(version) = request.version.as_deref() {
        validate_release_version(version)?;
    }

    let remote_script = build_remote_install_script(request);
    let mut command = Command::new(ssh_binary);
    command
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("ConnectTimeout=15")
        .arg("-o")
        .arg("StrictHostKeyChecking=yes")
        .arg("--")
        .arg(&request.target)
        .arg(remote_script)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let outcome = run_installer_command(&mut command, timeout, &mut on_log)?;
    let exit_code = outcome.status.and_then(|status| status.code());
    let success = !outcome.timed_out
        && outcome
            .status
            .map(|status| status.success())
            .unwrap_or(false);
    let error = if outcome.timed_out {
        Some(format!(
            "remote OpenSUI installation timed out after {} seconds",
            timeout.as_secs()
        ))
    } else if success {
        None
    } else {
        Some(match exit_code {
            Some(code) => format!("remote OpenSUI installer exited with code {code}"),
            None => "remote OpenSUI installer terminated without an exit code".to_owned(),
        })
    };

    Ok(SshInstallResult {
        target: request.target.clone(),
        success,
        exit_code,
        service_enabled: success && request.install_service && !request.dry_run,
        log_lines: outcome.tail.lines,
        error,
    })
}

fn opensui_install_url(version: Option<&str>) -> String {
    match version {
        Some(version) => {
            format!("{OPENSUI_VERSIONED_INSTALL_URL_PREFIX}{version}{OPENSUI_INSTALL_URL_SUFFIX}")
        }
        None => OPENSUI_INSTALL_URL.to_owned(),
    }
}

fn build_remote_install_script(request: &SshInstallRequest) -> String {
    let mut args = vec!["--mode", "server", "--yes"];
    args.push(if request.install_service {
        "--service"
    } else {
        "--no-service"
    });
    if let Some(version) = request.version.as_deref() {
        args.push("--version");
        args.push(version);
    }
    if request.from_source {
        args.push("--from-source");
    }
    if request.dry_run {
        args.push("--dry-run");
    }
    let install_args = args.join(" ");
    let install_url = opensui_install_url(request.version.as_deref());

    format!(
        r#"set -u
url='{install_url}'
tmp="$(mktemp)" || exit $?
trap 'rm -f "$tmp"' EXIT
if command -v curl >/dev/null 2>&1; then
    curl -fsSL --proto '=https' --tlsv1.2 "$url" -o "$tmp" || exit $?
elif command -v wget >/dev/null 2>&1; then
    wget --https-only -qO "$tmp" "$url" || exit $?
else
    echo 'OpenSUI install requires curl or wget on the remote host' >&2
    exit 127
fi
[ -s "$tmp" ] || {{ echo 'OpenSUI installer download was empty' >&2; exit 1; }}
sh "$tmp" {install_args}
exit $?
"#
    )
}

struct InstallRunOutcome {
    status: Option<ExitStatus>,
    timed_out: bool,
    tail: TailLog,
}

struct StreamLine {
    stream: &'static str,
    line: String,
}

#[derive(Default)]
struct InstallLogEmissionBudget {
    emitted_lines: usize,
    emitted_bytes: usize,
    truncation_emitted: bool,
}

impl InstallLogEmissionBudget {
    fn emit<F>(&mut self, on_log: &mut F, stream: &str, line: &str)
    where
        F: FnMut(&str, &str),
    {
        if self.truncation_emitted {
            return;
        }
        let next_bytes = self.emitted_bytes.saturating_add(line.len());
        let byte_budget_exceeded =
            next_bytes.saturating_add(INSTALL_LOG_TRUNCATED_LINE.len()) > MAX_TOTAL_LOG_BYTES;
        if self.emitted_lines >= MAX_EMITTED_LOG_LINES || byte_budget_exceeded {
            self.emit_truncation_marker(on_log);
            return;
        }

        on_log(stream, line);
        self.emitted_lines += 1;
        self.emitted_bytes = next_bytes;
    }

    fn emit_truncation_marker<F>(&mut self, on_log: &mut F)
    where
        F: FnMut(&str, &str),
    {
        if self.truncation_emitted {
            return;
        }
        on_log("stderr", INSTALL_LOG_TRUNCATED_LINE);
        self.emitted_lines += 1;
        self.emitted_bytes = self
            .emitted_bytes
            .saturating_add(INSTALL_LOG_TRUNCATED_LINE.len());
        self.truncation_emitted = true;
    }
}

fn run_installer_command<F>(
    command: &mut Command,
    timeout: Duration,
    on_log: &mut F,
) -> Result<InstallRunOutcome, String>
where
    F: FnMut(&str, &str),
{
    let mut child = spawn_command_with_executable_busy_retry(command)
        .map_err(|error| format!("failed to launch ssh: {error}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (sender, receiver) = mpsc::sync_channel::<StreamLine>(256);
    let mut readers = Vec::new();
    if let Some(stdout) = stdout {
        readers.push(spawn_install_line_reader("stdout", stdout, sender.clone()));
    }
    if let Some(stderr) = stderr {
        readers.push(spawn_install_line_reader("stderr", stderr, sender));
    }

    let mut tail = TailLog::default();
    let mut emission_budget = InstallLogEmissionBudget::default();
    let started = Instant::now();
    let mut status = None;
    let mut timed_out = false;

    loop {
        match receiver.recv_timeout(Duration::from_millis(10)) {
            Ok(line) => handle_stream_line(line, &mut tail, &mut emission_budget, on_log),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(10)),
        }
        for _ in 0..64 {
            match receiver.try_recv() {
                Ok(line) => handle_stream_line(line, &mut tail, &mut emission_budget, on_log),
                Err(_) => break,
            }
        }

        match child.try_wait() {
            Ok(Some(exit_status)) => {
                status = Some(exit_status);
                break;
            }
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("failed to wait for ssh: {error}"));
            }
        }

        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            timed_out = true;
            break;
        }
    }

    finish_install_line_readers(readers, &receiver, &mut tail, &mut emission_budget, on_log);

    Ok(InstallRunOutcome {
        status,
        timed_out,
        tail,
    })
}

fn handle_stream_line<F>(
    line: StreamLine,
    tail: &mut TailLog,
    emission_budget: &mut InstallLogEmissionBudget,
    on_log: &mut F,
) where
    F: FnMut(&str, &str),
{
    tail.push(&line.line);
    emission_budget.emit(on_log, line.stream, &line.line);
}

fn drain_install_lines<F>(
    receiver: &mpsc::Receiver<StreamLine>,
    tail: &mut TailLog,
    emission_budget: &mut InstallLogEmissionBudget,
    on_log: &mut F,
) where
    F: FnMut(&str, &str),
{
    while let Ok(line) = receiver.try_recv() {
        handle_stream_line(line, tail, emission_budget, on_log);
    }
}

fn finish_install_line_readers<F>(
    readers: Vec<JoinHandle<()>>,
    receiver: &mpsc::Receiver<StreamLine>,
    tail: &mut TailLog,
    emission_budget: &mut InstallLogEmissionBudget,
    on_log: &mut F,
) where
    F: FnMut(&str, &str),
{
    let deadline = Instant::now() + INSTALL_READER_SHUTDOWN_GRACE;
    loop {
        drain_install_lines(receiver, tail, emission_budget, on_log);
        if readers.iter().all(JoinHandle::is_finished) || Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(2));
    }
    for reader in readers {
        if reader.is_finished() {
            let _ = reader.join();
        }
    }
    drain_install_lines(receiver, tail, emission_budget, on_log);
}

fn spawn_install_line_reader<R>(
    stream: &'static str,
    mut reader: R,
    sender: mpsc::SyncSender<StreamLine>,
) -> JoinHandle<()>
where
    R: Read + Send + 'static,
{
    thread::spawn(move || {
        let mut pending = Vec::new();
        let mut discarding_long_line = false;
        let mut buffer = [0_u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    for byte in &buffer[..read] {
                        if *byte == b'\n' {
                            emit_install_line(stream, &mut pending, &sender, true);
                            discarding_long_line = false;
                        } else if !discarding_long_line {
                            if pending.len() < INSTALL_LINE_MAX_BYTES {
                                pending.push(*byte);
                            } else {
                                discarding_long_line = true;
                            }
                        }
                    }
                }
                Err(_) => break,
            }
        }
        emit_install_line(stream, &mut pending, &sender, false);
    })
}

fn emit_install_line(
    stream: &'static str,
    pending: &mut Vec<u8>,
    sender: &mpsc::SyncSender<StreamLine>,
    force: bool,
) {
    if pending.is_empty() && !force {
        return;
    }
    if pending.last() == Some(&b'\r') {
        pending.pop();
    }
    let line = String::from_utf8_lossy(pending).into_owned();
    pending.clear();
    let _ = sender.send(StreamLine { stream, line });
}

#[derive(Default)]
struct TailLog {
    lines: Vec<String>,
    bytes: usize,
}

impl TailLog {
    fn push(&mut self, line: &str) {
        let mut line = line.to_owned();
        if line.len() > INSTALL_TAIL_MAX_BYTES {
            line = truncate_utf8(&line, INSTALL_TAIL_MAX_BYTES);
        }
        while self.lines.len() >= INSTALL_TAIL_MAX_LINES {
            self.pop_front();
        }
        while self.bytes + line.len() > INSTALL_TAIL_MAX_BYTES && !self.lines.is_empty() {
            self.pop_front();
        }
        if line.len() <= INSTALL_TAIL_MAX_BYTES {
            self.bytes += line.len();
            self.lines.push(line);
        }
    }

    fn pop_front(&mut self) {
        if !self.lines.is_empty() {
            let removed = self.lines.remove(0);
            self.bytes = self.bytes.saturating_sub(removed.len());
        }
    }
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_owned()
}

pub struct SshTunnelSupervisor {
    ssh_binary: PathBuf,
    state: Mutex<SshTunnelState>,
}

struct SshTunnelState {
    accepting_new: bool,
    tunnels: HashMap<String, ManagedTunnel>,
    starting: HashMap<String, u16>,
}

struct ManagedTunnel {
    info: SshTunnelInfo,
    child: Child,
    stderr_reader: Option<TunnelStderrCapture>,
}

struct TunnelStderrCapture {
    buffer: Arc<Mutex<Vec<u8>>>,
    done_rx: mpsc::Receiver<()>,
}

fn spawn_tunnel_stderr_capture<R: Read + Send + 'static>(
    mut reader: R,
    limit: usize,
) -> TunnelStderrCapture {
    let buffer = Arc::new(Mutex::new(Vec::new()));
    let shared = Arc::clone(&buffer);
    let (done_tx, done_rx) = mpsc::channel();
    thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let mut guard = shared
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if guard.len() < limit {
                        let remaining = limit - guard.len();
                        guard.extend_from_slice(&chunk[..read.min(remaining)]);
                    }
                }
            }
        }
        let _ = done_tx.send(());
    });
    TunnelStderrCapture { buffer, done_rx }
}

impl std::fmt::Debug for SshTunnelSupervisor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SshTunnelSupervisor")
            .field("ssh_binary", &self.ssh_binary)
            .field("tunnel_count", &self.lock_state().tunnels.len())
            .finish()
    }
}

impl Default for SshTunnelSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl SshTunnelSupervisor {
    pub fn new() -> Self {
        Self::with_ssh_binary(Path::new("ssh"))
    }

    pub fn with_ssh_binary(ssh_binary: &Path) -> Self {
        Self {
            ssh_binary: ssh_binary.to_path_buf(),
            state: Mutex::new(SshTunnelState {
                accepting_new: true,
                tunnels: HashMap::new(),
                starting: HashMap::new(),
            }),
        }
    }

    pub fn start_tunnel(
        &self,
        target: &str,
        local_port: Option<u16>,
        remote_port: Option<u16>,
    ) -> Result<SshTunnelInfo, String> {
        validate_ssh_target(target)?;
        let remote_port = remote_port.unwrap_or(DEFAULT_REMOTE_PORT);
        if remote_port == 0 {
            return Err("remote tunnel port must be between 1 and 65535".to_owned());
        }
        let requested_local_port = local_port.filter(|port| *port != 0);
        if let Some(local_port) = requested_local_port {
            if local_port < 1024 {
                return Err(
                    "local tunnel bind ports below 1024 are privileged and are not allowed"
                        .to_owned(),
                );
            }
        }

        let excluded_ports = {
            let mut state = self.lock_state();
            reap_exited_tunnels(&mut state.tunnels);
            if !state.accepting_new {
                return Err("SSH tunnel supervisor is shutting down".to_owned());
            }
            if let Some(existing) = state.tunnels.get(target) {
                return Ok(existing.info.clone());
            }
            if state.starting.contains_key(target) {
                return Err(format!("SSH tunnel for {target} is already starting"));
            }
            if let Some(port) = requested_local_port {
                if state
                    .tunnels
                    .values()
                    .any(|tunnel| tunnel.info.local_port == port)
                    || state
                        .starting
                        .values()
                        .any(|starting_port| *starting_port == port)
                {
                    return Err(format!(
                        "local tunnel port {port} is already used by another managed tunnel"
                    ));
                }
            }
            state
                .tunnels
                .values()
                .map(|tunnel| tunnel.info.local_port)
                .chain(state.starting.values().copied())
                .collect::<HashSet<_>>()
        };

        let local_port = match requested_local_port {
            Some(port) => {
                ensure_loopback_port_available(port)?;
                port
            }
            None => select_available_loopback_port(&excluded_ports)?,
        };
        {
            let mut state = self.lock_state();
            reap_exited_tunnels(&mut state.tunnels);
            if !state.accepting_new {
                return Err("SSH tunnel supervisor is shutting down".to_owned());
            }
            if let Some(existing) = state.tunnels.get(target) {
                return Ok(existing.info.clone());
            }
            if state.starting.contains_key(target) {
                return Err(format!("SSH tunnel for {target} is already starting"));
            }
            if state
                .tunnels
                .values()
                .any(|tunnel| tunnel.info.local_port == local_port)
                || state.starting.values().any(|port| *port == local_port)
            {
                return Err(format!(
                    "local tunnel port {local_port} is already used by another managed tunnel"
                ));
            }
            state.starting.insert(target.to_owned(), local_port);
        }

        let remote_token = match fetch_remote_daemon_token(target, &self.ssh_binary) {
            Ok(token) => token,
            Err(error) => {
                self.lock_state().starting.remove(target);
                return Err(error);
            }
        };

        let forwarding = format!("127.0.0.1:{local_port}:127.0.0.1:{remote_port}");
        let mut command = Command::new(&self.ssh_binary);
        command
            .arg("-N")
            .arg("-T")
            .arg("-o")
            .arg("BatchMode=yes")
            .arg("-o")
            .arg("ExitOnForwardFailure=yes")
            .arg("-o")
            .arg("ServerAliveInterval=30")
            .arg("-o")
            .arg("ServerAliveCountMax=3")
            .arg("-o")
            .arg("ConnectTimeout=10")
            .arg("-o")
            .arg("StrictHostKeyChecking=yes")
            .arg("-L")
            .arg(forwarding)
            .arg("--")
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        configure_isolated_process_group(&mut command);
        let started_tunnel =
            spawn_tunnel_child_when_ready(&mut command, local_port, remote_token.as_str());

        let mut state = self.lock_state();
        state.starting.remove(target);
        let started_tunnel = started_tunnel?;
        if !state.accepting_new {
            drop(state);
            let _ = terminate_tunnel_child(started_tunnel.child, started_tunnel.stderr_reader);
            return Err("SSH tunnel supervisor is shutting down".to_owned());
        }

        let info = SshTunnelInfo {
            target: target.to_owned(),
            local_port,
            remote_port,
            local_url: format!("http://127.0.0.1:{local_port}"),
            pid: started_tunnel.child.id(),
            active: true,
        };
        state.tunnels.insert(
            target.to_owned(),
            ManagedTunnel {
                info: info.clone(),
                child: started_tunnel.child,
                stderr_reader: started_tunnel.stderr_reader,
            },
        );
        Ok(info)
    }

    pub fn stop_tunnel(&self, target: &str) -> Result<bool, String> {
        validate_ssh_target(target)?;
        let tunnel = {
            let mut state = self.lock_state();
            reap_exited_tunnels(&mut state.tunnels);
            state.tunnels.remove(target)
        };
        let Some(tunnel) = tunnel else {
            return Ok(false);
        };
        terminate_tunnel_child(tunnel.child, tunnel.stderr_reader)?;
        Ok(true)
    }

    pub fn stop_all(&self) {
        let mut tunnels = {
            let mut state = self.lock_state();
            state.accepting_new = false;
            state
                .tunnels
                .drain()
                .map(|(_, tunnel)| tunnel)
                .collect::<Vec<_>>()
        };
        for tunnel in &mut tunnels {
            if matches!(tunnel.child.try_wait(), Ok(None)) {
                request_child_termination(&mut tunnel.child);
            }
        }
        for tunnel in tunnels {
            let ManagedTunnel {
                child,
                stderr_reader,
                ..
            } = tunnel;
            let _ = wait_for_tunnel_child_exit(child);
            join_tunnel_stderr_reader(stderr_reader);
        }
    }

    pub fn list_tunnels(&self) -> Vec<SshTunnelInfo> {
        let mut state = self.lock_state();
        reap_exited_tunnels(&mut state.tunnels);
        let mut infos = state
            .tunnels
            .values()
            .map(|tunnel| tunnel.info.clone())
            .collect::<Vec<_>>();
        infos.sort_by(|left, right| left.target.cmp(&right.target));
        infos
    }

    fn lock_state(&self) -> MutexGuard<'_, SshTunnelState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Drop for SshTunnelSupervisor {
    fn drop(&mut self) {
        self.stop_all();
    }
}

struct StartedTunnelChild {
    child: Child,
    stderr_reader: Option<TunnelStderrCapture>,
}

enum TunnelHealthProbeOutcome {
    Ready,
    NotReady,
    Rejected(String),
}

fn probe_tunnel_identity(local_port: u16, remote_daemon_token: &str) -> TunnelHealthProbeOutcome {
    let adoption_proof_url = crate::daemon::DaemonBind::loopback(local_port).adoption_proof_url();
    match crate::daemon::verify_daemon_ownership_with_token(
        &adoption_proof_url,
        remote_daemon_token,
        TUNNEL_HEALTH_PROBE_TIMEOUT,
    ) {
        Ok(()) => probe_tunnel_health(local_port),
        Err(crate::daemon::DaemonOwnershipProofError::ProofEndpointUnavailable) => {
            TunnelHealthProbeOutcome::NotReady
        }
        Err(error) => TunnelHealthProbeOutcome::Rejected(format!(
            "remote daemon ownership proof failed: {error}"
        )),
    }
}

fn probe_tunnel_health(local_port: u16) -> TunnelHealthProbeOutcome {
    let health_url = url::Url::parse(&format!("http://127.0.0.1:{local_port}/health"))
        .expect("a numeric loopback tunnel port always forms a valid health URL");
    match crate::loopback_http::request_with_response_limit(
        "GET",
        &health_url,
        None,
        None,
        TUNNEL_HEALTH_PROBE_TIMEOUT,
        TUNNEL_HEALTH_RESPONSE_LIMIT_BYTES,
    ) {
        Ok(response) if is_opensui_tunnel_health_response(&response) => {
            TunnelHealthProbeOutcome::Ready
        }
        Ok(response) => TunnelHealthProbeOutcome::Rejected(format!(
            "HTTP {} did not identify as an OpenSUI daemon health response",
            response.status
        )),
        Err(crate::loopback_http::LoopbackHttpError::Connect(source))
            if matches!(
                source.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::AddrNotAvailable
            ) =>
        {
            TunnelHealthProbeOutcome::NotReady
        }
        Err(error) => {
            TunnelHealthProbeOutcome::Rejected(format!("OpenSUI health probe failed: {error}"))
        }
    }
}

fn is_opensui_tunnel_health_response(
    response: &crate::loopback_http::LoopbackHttpResponse,
) -> bool {
    if response.status != 200 {
        return false;
    }
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&response.body) else {
        return false;
    };
    body.get("status").and_then(serde_json::Value::as_str) == Some("ok")
        && matches!(
            body.get("service").and_then(serde_json::Value::as_str),
            Some("opensui") | Some("opensui-server")
        )
}

fn spawn_tunnel_child_when_ready(
    command: &mut Command,
    local_port: u16,
    remote_daemon_token: &str,
) -> Result<StartedTunnelChild, String> {
    ensure_loopback_port_available(local_port)?;

    let mut child = spawn_command_with_executable_busy_retry(command)
        .map_err(|error| format!("failed to launch ssh tunnel: {error}"))?;
    let stderr_reader = child
        .stderr
        .take()
        .map(|stderr| spawn_tunnel_stderr_capture(stderr, TUNNEL_STDERR_CAPTURE_LIMIT_BYTES));
    let started_at = Instant::now();

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                kill_tunnel_process_group(&mut child);
                let stderr = capture_tunnel_stderr(stderr_reader);
                return Err(tunnel_start_exit_error(local_port, status, &stderr));
            }
            Ok(None) => {}
            Err(error) => {
                kill_tunnel_process_group(&mut child);
                let stderr = capture_tunnel_stderr(stderr_reader);
                return Err(format!(
                    "failed to inspect ssh tunnel while waiting for 127.0.0.1:{local_port}: {error}: {stderr}"
                ));
            }
        }

        if started_at.elapsed() >= TUNNEL_STARTUP_TIMEOUT {
            kill_tunnel_process_group(&mut child);
            let stderr = capture_tunnel_stderr(stderr_reader);
            return Err(tunnel_start_timeout_error(local_port, &stderr));
        }

        match probe_tunnel_identity(local_port, remote_daemon_token) {
            TunnelHealthProbeOutcome::Ready => match child.try_wait() {
                Ok(Some(status)) => {
                    kill_tunnel_process_group(&mut child);
                    let stderr = capture_tunnel_stderr(stderr_reader);
                    return Err(tunnel_start_exit_error(local_port, status, &stderr));
                }
                Ok(None) => {
                    return Ok(StartedTunnelChild {
                        child,
                        stderr_reader,
                    });
                }
                Err(error) => {
                    kill_tunnel_process_group(&mut child);
                    let stderr = capture_tunnel_stderr(stderr_reader);
                    return Err(format!(
                        "failed to inspect ssh tunnel after 127.0.0.1:{local_port} opened: {error}: {stderr}"
                    ));
                }
            },
            TunnelHealthProbeOutcome::Rejected(reason) => {
                kill_tunnel_process_group(&mut child);
                let stderr = capture_tunnel_stderr(stderr_reader);
                return Err(tunnel_start_health_error(local_port, &reason, &stderr));
            }
            TunnelHealthProbeOutcome::NotReady => {}
        }

        thread::sleep(TUNNEL_STARTUP_POLL_INTERVAL);
    }
}

fn capture_tunnel_stderr(stderr_reader: Option<TunnelStderrCapture>) -> String {
    let Some(capture) = stderr_reader else {
        return String::new();
    };
    let _ = capture.done_rx.recv_timeout(TUNNEL_STDERR_JOIN_GRACE);
    let bytes = capture
        .buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    String::from_utf8_lossy(&bytes).trim().to_owned()
}

fn tunnel_start_health_error(local_port: u16, reason: &str, stderr: &str) -> String {
    let stderr_detail = if stderr.is_empty() {
        String::new()
    } else {
        format!("; ssh stderr: {stderr}")
    };
    format!(
        "refusing to trust the listener on 127.0.0.1:{local_port}: {reason}; the SSH tunnel child was terminated{stderr_detail}"
    )
}

fn tunnel_start_exit_error(local_port: u16, status: ExitStatus, stderr: &str) -> String {
    if stderr.is_empty() {
        format!(
            "ssh tunnel exited before opening 127.0.0.1:{local_port} ({status}); check SSH authentication, host key verification, and local port availability"
        )
    } else {
        format!("ssh tunnel exited before opening 127.0.0.1:{local_port} ({status}): {stderr}")
    }
}

fn tunnel_start_timeout_error(local_port: u16, stderr: &str) -> String {
    let detail = if stderr.is_empty() {
        "ssh did not open the local listener"
    } else {
        stderr
    };
    format!("timed out waiting for SSH tunnel on 127.0.0.1:{local_port}: {detail}")
}

fn ensure_loopback_port_available(local_port: u16) -> Result<(), String> {
    let availability_probe = TcpListener::bind((Ipv4Addr::LOCALHOST, local_port)).map_err(|error| {
        format!("local tunnel port {local_port} cannot be bound because it is already in use: {error}")
    })?;
    drop(availability_probe);
    Ok(())
}

fn reap_exited_tunnels(tunnels: &mut HashMap<String, ManagedTunnel>) {
    let exited = tunnels
        .iter_mut()
        .filter_map(|(target, tunnel)| match tunnel.child.try_wait() {
            Ok(Some(_)) | Err(_) => Some(target.clone()),
            Ok(None) => None,
        })
        .collect::<Vec<_>>();
    for target in exited {
        if let Some(mut tunnel) = tunnels.remove(&target) {
            kill_tunnel_process_group(&mut tunnel.child);
            join_tunnel_stderr_reader(tunnel.stderr_reader);
        }
    }
}

fn select_available_loopback_port(excluded_ports: &HashSet<u16>) -> Result<u16, String> {
    let mut last_error = None;
    for _ in 0..8 {
        let port = select_free_loopback_port(excluded_ports)?;
        match ensure_loopback_port_available(port) {
            Ok(()) => return Ok(port),
            Err(error) => last_error = Some(error),
        }
    }
    Err(last_error
        .unwrap_or_else(|| "could not reserve a non-privileged loopback tunnel port".to_owned()))
}

fn select_free_loopback_port(excluded_ports: &HashSet<u16>) -> Result<u16, String> {
    for _ in 0..16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .map_err(|error| format!("failed to reserve a loopback tunnel port: {error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| {
                format!("failed to inspect the reserved loopback tunnel port: {error}")
            })?
            .port();
        drop(listener);
        if port >= 1024 && !excluded_ports.contains(&port) {
            return Ok(port);
        }
    }
    Err("could not reserve a non-privileged loopback tunnel port".to_owned())
}

fn terminate_tunnel_child(
    mut child: Child,
    stderr_reader: Option<TunnelStderrCapture>,
) -> Result<(), String> {
    let (result, child_closed) = match child.try_wait() {
        Ok(Some(_)) => {
            kill_tunnel_process_group(&mut child);
            (Ok(()), true)
        }
        Ok(None) => {
            request_child_termination(&mut child);
            (wait_for_tunnel_child_exit(child), true)
        }
        Err(error) => (
            Err(format!("failed to inspect ssh tunnel child: {error}")),
            false,
        ),
    };
    if child_closed {
        join_tunnel_stderr_reader(stderr_reader);
    }
    result
}

fn join_tunnel_stderr_reader(stderr_reader: Option<TunnelStderrCapture>) {
    if let Some(capture) = stderr_reader {
        let _ = capture.done_rx.recv_timeout(TUNNEL_STDERR_JOIN_GRACE);
    }
}

fn wait_for_tunnel_child_exit(mut child: Child) -> Result<(), String> {
    if let Err(error) = wait_child_with_timeout(&mut child, TUNNEL_STOP_GRACE) {
        kill_tunnel_process_group(&mut child);
        return Err(format!("failed to stop ssh tunnel child: {error}"));
    }
    // Ensure any ProxyCommand/ProxyJump descendants in the isolated process group are gone too.
    kill_tunnel_process_group(&mut child);
    Ok(())
}

#[cfg(unix)]
fn configure_isolated_process_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;

    // Place the ssh tunnel child in its own process group so termination cleans up
    // ProxyCommand/ProxyJump helper descendants that inherit the stderr pipe.
    unsafe {
        command.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn configure_isolated_process_group(_command: &mut Command) {}

#[cfg(unix)]
fn signal_child_process_group_kill(child: &Child) {
    let pid = child.id();
    if pid > 0 && pid <= i32::MAX as u32 {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}

#[cfg(not(unix))]
fn signal_child_process_group_kill(_child: &Child) {}

fn kill_tunnel_process_group(child: &mut Child) {
    signal_child_process_group_kill(child);
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
fn request_child_termination(child: &mut Child) {
    let pid = child.id();
    if pid > 0 && pid <= i32::MAX as u32 {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
            libc::kill(pid as i32, libc::SIGTERM);
        }
    } else {
        let _ = child.kill();
    }
}

#[cfg(not(unix))]
fn request_child_termination(child: &mut Child) {
    let _ = child.kill();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new(name: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time is after Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "opensui-ssh-deploy-{name}-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("temporary test directory is created");
            Self { path }
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_test_file(path: &Path, content: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("test file parent directory is created");
        }
        fs::write(path, content).expect("test file is written");
    }

    fn ssh_root(temp: &TestTempDir) -> PathBuf {
        let root = temp.path.join("home").join(".ssh");
        fs::create_dir_all(&root).expect("temporary SSH root is created");
        root
    }

    #[test]
    fn ssh_config_parses_multi_alias_quoted_values_equals_and_comments() {
        let temp = TestTempDir::new("parse-multi");
        let root = ssh_root(&temp);
        write_test_file(
            &root.join("config"),
            r#"
# full-line comment
Host dev dev-alias
    HostName=dev.example.com
    User deploy_user
    Port 2222
    IdentityFile "~/.ssh/id ed25519" # inline comment
    ProxyJump "bastion.example.com"

Host other
    HostName other.example.com
"#,
        );

        let entries = discover_ssh_hosts_from_dir(&root);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].alias, "dev");
        assert_eq!(entries[0].hostname, "dev.example.com");
        assert_eq!(entries[0].user.as_deref(), Some("deploy_user"));
        assert_eq!(entries[0].port, Some(2222));
        assert_eq!(
            entries[0].identity_file.as_deref(),
            Some("~/.ssh/id ed25519")
        );
        assert_eq!(
            entries[0].proxy_jump.as_deref(),
            Some("bastion.example.com")
        );
        assert_eq!(entries[0].source_file, root.join("config"));
        assert_eq!(entries[1].alias, "dev-alias");
        assert_eq!(entries[1].hostname, "dev.example.com");
        assert_eq!(entries[2].alias, "other");
        assert_eq!(entries[2].hostname, "other.example.com");
    }

    #[test]
    fn ssh_config_uses_openssh_first_match_wins_precedence_in_config_order() {
        let temp = TestTempDir::new("parse-defaults");
        let root = ssh_root(&temp);
        write_test_file(
            &root.join("config"),
            r#"
Host early
    HostName early.internal
    User root
    Port 2200

Host *
    User ubuntu
    Port 2222
    IdentityFile ~/.ssh/id_default
    ProxyJump jump.example.com

Host exact
    HostName exact.internal
    User root

Host inherits
    HostName inherits.internal
"#,
        );

        let entries = discover_ssh_hosts_from_dir(&root);
        assert_eq!(entries.len(), 3);

        let early = entries.iter().find(|entry| entry.alias == "early").unwrap();
        assert_eq!(early.user.as_deref(), Some("root"));
        assert_eq!(early.port, Some(2200));
        assert_eq!(early.identity_file.as_deref(), Some("~/.ssh/id_default"));

        let exact = entries.iter().find(|entry| entry.alias == "exact").unwrap();
        assert_eq!(exact.user.as_deref(), Some("ubuntu"));
        assert_eq!(exact.port, Some(2222));
        assert_eq!(exact.identity_file.as_deref(), Some("~/.ssh/id_default"));
        assert_eq!(exact.proxy_jump.as_deref(), Some("jump.example.com"));

        let inherits = entries
            .iter()
            .find(|entry| entry.alias == "inherits")
            .unwrap();
        assert_eq!(inherits.user.as_deref(), Some("ubuntu"));
        assert_eq!(inherits.port, Some(2222));
    }

    #[test]
    fn ssh_config_skips_wildcard_and_negated_patterns_but_keeps_exact_aliases() {
        let temp = TestTempDir::new("parse-wildcards");
        let root = ssh_root(&temp);
        write_test_file(
            &root.join("config"),
            r#"
Host *.example.com
    User wildcard-user

Host !bad good exact? wildcard*
    User pattern-user

Host *
    User fallback
"#,
        );

        let entries = discover_ssh_hosts_from_dir(&root);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].alias, "good");
        assert_eq!(entries[0].user.as_deref(), Some("pattern-user"));
        assert!(!entries.iter().any(|entry| entry.alias.contains('*')));
        assert!(!entries.iter().any(|entry| entry.alias.contains('?')));
        assert!(!entries.iter().any(|entry| entry.alias.starts_with('!')));
    }

    #[test]
    fn ssh_config_preserves_exact_alias_literals_that_are_not_wildcards() {
        let temp = TestTempDir::new("parse-literals");
        let root = ssh_root(&temp);
        write_test_file(
            &root.join("config"),
            "Host odd/alias percent%host
    User literal-user
",
        );

        let entries = discover_ssh_hosts_from_dir(&root);
        let aliases = entries
            .iter()
            .map(|entry| entry.alias.as_str())
            .collect::<Vec<_>>();
        assert_eq!(aliases, ["odd/alias", "percent%host"]);
    }

    #[test]
    fn ssh_config_match_blocks_do_not_leak_into_adjacent_host_entries() {
        let temp = TestTempDir::new("parse-match");
        let root = ssh_root(&temp);
        write_test_file(
            &root.join("config"),
            "Host exact\nMatch user ignored\n    User wrong-user\nHost after\n    User after-user\n",
        );

        let entries = discover_ssh_hosts_from_dir(&root);
        let exact = entries.iter().find(|entry| entry.alias == "exact").unwrap();
        let after = entries.iter().find(|entry| entry.alias == "after").unwrap();
        assert_eq!(exact.user, None);
        assert_eq!(after.user.as_deref(), Some("after-user"));
    }

    #[test]
    fn ssh_config_host_star_does_not_override_implicit_alias_hostname() {
        let temp = TestTempDir::new("parse-global-hostname");
        let root = ssh_root(&temp);
        write_test_file(
            &root.join("config"),
            "Host *\n    HostName fallback.example.com\n    User ubuntu\n\nHost exact\n",
        );

        let entries = discover_ssh_hosts_from_dir(&root);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].hostname, "exact");
        assert_eq!(entries[0].user.as_deref(), Some("ubuntu"));
    }

    #[test]
    fn ssh_config_deduplicates_aliases_in_config_order() {
        let temp = TestTempDir::new("parse-dedup");
        let root = ssh_root(&temp);
        write_test_file(
            &root.join("config"),
            r#"
Host dup first
    User first-user

Host dup second
    User second-user
"#,
        );

        let entries = discover_ssh_hosts_from_dir(&root);
        let aliases = entries
            .iter()
            .map(|entry| entry.alias.as_str())
            .collect::<Vec<_>>();
        assert_eq!(aliases, ["dup", "first", "second"]);
        assert_eq!(entries[0].user.as_deref(), Some("first-user"));
    }

    #[test]
    fn ssh_config_include_reads_ordered_files_inside_ssh_root() {
        let temp = TestTempDir::new("include-basic");
        let root = ssh_root(&temp);
        write_test_file(
            &root.join("config"),
            "Include config.d/extra.conf\nHost main\n",
        );
        write_test_file(
            &root.join("config.d").join("extra.conf"),
            "Host included\n    User included-user\n",
        );

        let entries = discover_ssh_hosts_from_dir(&root);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].alias, "included");
        assert_eq!(entries[0].user.as_deref(), Some("included-user"));
        assert_eq!(
            entries[0].source_file,
            root.join("config.d").join("extra.conf")
        );
        assert_eq!(entries[1].alias, "main");
    }

    #[test]
    fn ssh_config_include_accepts_absolute_and_tilde_paths_inside_ssh_root() {
        let temp = TestTempDir::new("include-absolute-tilde");
        let root = ssh_root(&temp);
        write_test_file(
            &root.join("config"),
            &format!(
                "Include {}\nInclude ~/.ssh/tilde.conf\nHost main\n",
                root.join("absolute.conf").display()
            ),
        );
        write_test_file(&root.join("absolute.conf"), "Host absolute\n");
        write_test_file(&root.join("tilde.conf"), "Host tilde\n");

        let entries = discover_ssh_hosts_from_dir(&root);
        let aliases = entries
            .iter()
            .map(|entry| entry.alias.as_str())
            .collect::<Vec<_>>();
        assert_eq!(aliases, ["absolute", "tilde", "main"]);
    }

    #[test]
    fn ssh_config_include_handles_cycles_without_recursing_forever() {
        let temp = TestTempDir::new("include-cycle");
        let root = ssh_root(&temp);
        write_test_file(&root.join("config"), "Include a.conf\n");
        write_test_file(&root.join("a.conf"), "Host a\nInclude b.conf\n");
        write_test_file(
            &root.join("b.conf"),
            "Host b\nInclude a.conf\nInclude config\n",
        );

        let entries = discover_ssh_hosts_from_dir(&root);
        let aliases = entries
            .iter()
            .map(|entry| entry.alias.as_str())
            .collect::<Vec<_>>();
        assert_eq!(aliases, ["a", "b"]);
    }

    #[test]
    fn ssh_config_include_rejects_parent_directory_traversal() {
        let temp = TestTempDir::new("include-traversal");
        let root = ssh_root(&temp);
        write_test_file(
            &temp.path.join("home").join("escape.conf"),
            "Host escaped\n",
        );
        write_test_file(
            &root.join("config"),
            "Include ../escape.conf\nInclude ../../etc/passwd\nHost safe\n",
        );

        let entries = discover_ssh_hosts_from_dir(&root);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].alias, "safe");
    }

    #[cfg(unix)]
    #[test]
    fn ssh_config_include_rejects_symlink_escape() {
        let temp = TestTempDir::new("include-symlink");
        let root = ssh_root(&temp);
        write_test_file(&temp.path.join("outside.conf"), "Host escaped\n");
        std::os::unix::fs::symlink(temp.path.join("outside.conf"), root.join("linked.conf"))
            .expect("test symlink is created");
        write_test_file(&root.join("config"), "Include linked.conf\nHost safe\n");

        let entries = discover_ssh_hosts_from_dir(&root);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].alias, "safe");
    }

    #[test]
    fn ssh_config_include_skips_files_larger_than_one_mib() {
        let temp = TestTempDir::new("include-large");
        let root = ssh_root(&temp);
        let mut large = "# padding\n".repeat(110_000);
        large.push_str("Host too-large\n");
        assert!(large.len() as u64 > MAX_SSH_CONFIG_BYTES);
        write_test_file(&root.join("large.conf"), &large);
        write_test_file(&root.join("config"), "Include large.conf\nHost safe\n");

        let entries = discover_ssh_hosts_from_dir(&root);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].alias, "safe");
    }

    #[test]
    fn ssh_config_include_depth_is_bounded_at_four() {
        let temp = TestTempDir::new("include-depth");
        let root = ssh_root(&temp);
        write_test_file(&root.join("config"), "Include inc1.conf\nHost root-host\n");
        for depth in 1..=5 {
            let mut content = format!("Host depth-{depth}\n");
            if depth < 5 {
                content.push_str(&format!("Include inc{}.conf\n", depth + 1));
            }
            write_test_file(&root.join(format!("inc{depth}.conf")), &content);
        }

        let entries = discover_ssh_hosts_from_dir(&root);
        let aliases = entries
            .iter()
            .map(|entry| entry.alias.as_str())
            .collect::<Vec<_>>();
        assert!(aliases.contains(&"depth-4"));
        assert!(!aliases.contains(&"depth-5"));
    }

    #[test]
    fn ssh_config_include_supports_bounded_globs_inside_ssh_root() {
        let temp = TestTempDir::new("include-glob");
        let root = ssh_root(&temp);
        write_test_file(&root.join("config"), "Include conf.d/*.conf\nHost main\n");
        write_test_file(&root.join("conf.d").join("20-second.conf"), "Host second\n");
        write_test_file(&root.join("conf.d").join("10-first.conf"), "Host first\n");
        write_test_file(&root.join("conf.d").join("ignored.txt"), "Host ignored\n");

        let entries = discover_ssh_hosts_from_dir(&root);
        let aliases = entries
            .iter()
            .map(|entry| entry.alias.as_str())
            .collect::<Vec<_>>();
        assert_eq!(aliases, ["first", "second", "main"]);
    }

    #[test]
    fn validate_ssh_target_accepts_aliases_users_and_ip_literals() {
        for valid in [
            "server",
            "dev-box_1",
            "user@host",
            "192.0.2.10",
            "user@[2001:db8::1]",
            "[2001:db8::1]",
            "a.b-example_c",
        ] {
            validate_ssh_target(valid).unwrap_or_else(|error| {
                panic!("valid SSH target `{valid}` was rejected: {error}");
            });
        }
    }

    #[test]
    fn validate_ssh_target_rejects_options_shell_metacharacters_and_control_chars() {
        let long_target = "a".repeat(254);
        for invalid in [
            "",
            "-oProxyCommand=touch-pwned",
            "-host",
            "host;rm -rf /",
            "host`id`",
            "host$(id)",
            "host\nid",
            "host\rid",
            "host id",
            "host\tid",
            "host\u{1}",
            "host\0id",
            "host/id",
            "host|id",
            long_target.as_str(),
        ] {
            assert!(
                validate_ssh_target(invalid).is_err(),
                "invalid SSH target `{invalid:?}` was accepted"
            );
        }
    }

    #[test]
    fn validate_release_version_accepts_strict_v_semver_with_optional_prerelease() {
        for valid in [
            "v0.1.0",
            "v1.2.3",
            "v10.20.30",
            "v1.2.3-rc.1",
            "v1.2.3-alpha-beta",
        ] {
            validate_release_version(valid).unwrap_or_else(|error| {
                panic!("valid release version `{valid}` was rejected: {error}");
            });
        }
    }

    #[test]
    fn validate_release_version_rejects_non_strict_or_injectable_versions() {
        for invalid in [
            "",
            "1.2.3",
            "v1.2",
            "v1.2.3.4",
            "v01.2.3",
            "v1.02.3",
            "v1.2.3+build",
            "v1.2.3-",
            "v1.2.3-rc..1",
            "v1.2.3-rc_1",
            "v1.2.3;rm",
            "v1.2.3`id`",
            "v1.2.3 id",
        ] {
            assert!(
                validate_release_version(invalid).is_err(),
                "invalid release version `{invalid}` was accepted"
            );
        }
    }

    #[test]
    fn ssh_tunnel_info_serializes_exact_cross_language_contract_keys() {
        let info = SshTunnelInfo {
            target: "builder".to_owned(),
            local_port: 4510,
            remote_port: 4310,
            local_url: "http://127.0.0.1:4510".to_owned(),
            pid: 991,
            active: true,
        };

        assert_eq!(
            serde_json::to_string(&info).expect("tunnel info serializes to JSON text"),
            "{\"target\":\"builder\",\"local_port\":4510,\"remote_port\":4310,\"local_url\":\"http://127.0.0.1:4510\",\"pid\":991,\"active\":true}"
        );
        let value = serde_json::to_value(&info).expect("tunnel info serializes to JSON");
        assert_eq!(
            value,
            serde_json::json!({
                "target": "builder",
                "local_port": 4510,
                "remote_port": 4310,
                "local_url": "http://127.0.0.1:4510",
                "pid": 991,
                "active": true,
            })
        );
        let mut keys = value
            .as_object()
            .expect("tunnel info serializes as an object")
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "active",
                "local_port",
                "local_url",
                "pid",
                "remote_port",
                "target"
            ]
        );
    }

    #[cfg(unix)]
    fn shell_quote_path(path: &Path) -> String {
        format!("'{}'", path.to_string_lossy().replace('\'', "'\\''"))
    }

    #[cfg(unix)]
    fn write_executable_script(path: &Path, body: &str) {
        fs::write(path, format!("#!/bin/sh\n{body}\n")).expect("executable script is written");
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path)
            .expect("executable script metadata is available")
            .permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).expect("executable script is executable");
    }

    #[cfg(unix)]
    fn write_fake_ssh(dir: &Path, body: &str) -> PathBuf {
        let path = dir.join("fake-ssh");
        write_executable_script(&path, body);
        path
    }

    #[cfg(unix)]
    const TEST_REMOTE_DAEMON_TOKEN: &str =
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[cfg(unix)]
    fn fake_ssh_token_bootstrap_success_body() -> String {
        r#"last=
for arg in "$@"; do
    last=$arg
done
case $last in
    *daemon.token*)
        printf '%s\n' '__OPENSUI_TEST_TOKEN__'
        exit 0
        ;;
esac
"#
        .replace("__OPENSUI_TEST_TOKEN__", TEST_REMOTE_DAEMON_TOKEN)
    }

    #[cfg(unix)]
    fn fake_ssh_tunnel_listener_body(request_capture_dir: &Path) -> String {
        fake_ssh_tunnel_listener_body_with_proof_mode(request_capture_dir, "valid")
    }

    #[cfg(unix)]
    fn fake_ssh_tunnel_listener_body_with_proof_mode(
        request_capture_dir: &Path,
        proof_mode: &str,
    ) -> String {
        let template = r#"forwarding=
previous=
for arg in "$@"; do
    if [ "$previous" = "-L" ]; then
        forwarding=$arg
        break
    fi
    previous=$arg
done
[ -n "$forwarding" ] || exit 2
rest=${forwarding#127.0.0.1:}
local_port=${rest%%:*}
[ -n "$local_port" ] || exit 2
request_capture_dir=__REQUEST_CAPTURE_DIR__
mkdir -p "$request_capture_dir" 2>/dev/null || exit 2
printf '%s' "$$" > "$request_capture_dir/tunnel-shell.pid"
exec python3 - "$local_port" "$request_capture_dir" "__PROOF_MODE__" <<'PY'
import hashlib
import hmac
import json
import os
import socket
import sys

port = int(sys.argv[1])
request_capture_dir = sys.argv[2]
proof_mode = sys.argv[3]
token = b"__OPENSUI_TEST_TOKEN__"

server = socket.socket()
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind(("127.0.0.1", port))
server.listen(16)


def read_request(connection):
    data = b""
    while b"\r\n\r\n" not in data and len(data) < 8192:
        chunk = connection.recv(4096)
        if not chunk:
            break
        data += chunk
    header, separator, rest = data.partition(b"\r\n\r\n")
    if not separator:
        return data
    content_length = 0
    for line in header.split(b"\r\n")[1:]:
        name, _, value = line.partition(b":")
        if name.strip().lower() == b"content-length":
            try:
                content_length = int(value.strip())
            except ValueError:
                content_length = 0
    while len(rest) < content_length:
        chunk = connection.recv(4096)
        if not chunk:
            break
        rest += chunk
    return header + separator + rest


def flip_first_hex_char(value):
    return ("1" if value[0] == "0" else "0") + value[1:]


def daemon_response(request):
    request_line = request.split(b"\r\n", 1)[0].split()
    method = request_line[0].decode("ascii") if len(request_line) > 0 else ""
    target = request_line[1].decode("ascii") if len(request_line) > 1 else ""
    if method == "GET" and target == "/health":
        return 200, {
            "status": "ok",
            "service": "opensui-server",
            "version": "0.1.0",
        }
    if method != "POST" or target != "/api/auth/adoption-proof":
        return 404, {"error": "not_found"}
    if proof_mode == "missing-proof":
        return 404, {"error": "not_found"}
    body = request.split(b"\r\n\r\n", 1)[1] if b"\r\n\r\n" in request else b""
    try:
        nonce = json.loads(body.decode("utf-8")).get("nonce")
    except (UnicodeDecodeError, json.JSONDecodeError, AttributeError):
        nonce = None
    if not isinstance(nonce, str) or len(nonce) != 64 or any(
        character not in "0123456789abcdef" for character in nonce
    ):
        return 400, {"error": "invalid_nonce"}
    proof = hmac.new(
        token, ("opensui-adoption-v1:" + nonce).encode("ascii"), hashlib.sha256
    ).hexdigest()
    if proof_mode == "wrong-proof":
        proof = flip_first_hex_char(proof)
    return 200, {
        "service": "opensui-server",
        "version": "test-tunnel",
        "nonce": nonce,
        "proof": proof,
    }


reasons = {200: "OK", 400: "Bad Request", 404: "Not Found"}
request_index = 0
while True:
    connection, _ = server.accept()
    try:
        connection.settimeout(2)
        request = read_request(connection)
        request_index += 1
        with open(
            os.path.join(request_capture_dir, "request-%d" % request_index), "wb"
        ) as capture:
            capture.write(request)
        status, body = daemon_response(request)
        payload = json.dumps(body, separators=(",", ":")).encode("utf-8")
        response = (
            "HTTP/1.1 %d %s\r\nContent-Type: application/json\r\nContent-Length: %d\r\nConnection: close\r\n\r\n"
            % (status, reasons.get(status, "Error"), len(payload))
        ).encode("ascii") + payload
        connection.sendall(response)
    except OSError:
        pass
    finally:
        connection.close()
PY
"#;
        fake_ssh_token_bootstrap_success_body()
            + "\n"
            + &template
                .replace(
                    "__REQUEST_CAPTURE_DIR__",
                    &shell_quote_path(request_capture_dir),
                )
                .replace("__PROOF_MODE__", proof_mode)
                .replace("__OPENSUI_TEST_TOKEN__", TEST_REMOTE_DAEMON_TOKEN)
    }

    #[cfg(unix)]
    fn capture_prefix(capture_dir: &Path) -> String {
        format!(
            "capture_dir={}\ni=0\nfor arg in \"$@\"; do\n    printf '%s' \"$arg\" > \"$capture_dir/arg-$i\"\n    i=$((i + 1))\ndone\nprintf '%s' \"$i\" > \"$capture_dir/count\"\n",
            shell_quote_path(capture_dir)
        )
    }

    #[cfg(unix)]
    fn prepare_capture(temp: &TestTempDir) -> PathBuf {
        let capture = temp.path.join("capture");
        fs::create_dir_all(&capture).expect("capture directory is created");
        capture
    }

    #[cfg(unix)]
    fn wait_for_capture(capture_dir: &Path) {
        for _ in 0..100 {
            if capture_dir.join("count").exists() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("fake ssh did not capture argv within one second");
    }

    #[cfg(unix)]
    fn read_captured_args(capture_dir: &Path) -> Vec<String> {
        let count = fs::read_to_string(capture_dir.join("count"))
            .expect("captured argv count exists")
            .trim()
            .parse::<usize>()
            .expect("captured argv count is numeric");
        (0..count)
            .map(|index| {
                fs::read_to_string(capture_dir.join(format!("arg-{index}")))
                    .expect("captured argv entry exists")
            })
            .collect()
    }

    #[cfg(unix)]
    fn assert_strict_host_key_checking_before_separator(args: &[String]) {
        let separator = args
            .iter()
            .position(|argument| argument == "--")
            .expect("ssh argv contains an explicit `--` separator");
        assert!(
            args[..separator]
                .windows(2)
                .any(|window| { window[0] == "-o" && window[1] == "StrictHostKeyChecking=yes" }),
            "ssh argv must pass `-o StrictHostKeyChecking=yes` before `--`: {args:?}"
        );
        assert!(
            !args
                .iter()
                .any(|argument| argument.contains("StrictHostKeyChecking=accept-new")),
            "ssh argv must never enable accept-new host key trust: {args:?}"
        );
    }

    #[cfg(unix)]
    fn assert_tunnel_http_requests_never_carry_token(request_capture: &Path) {
        let proof = fs::read_to_string(request_capture.join("request-1"))
            .expect("ownership proof request was captured");
        let health = fs::read_to_string(request_capture.join("request-2"))
            .expect("health request was captured");
        assert!(proof.starts_with("POST /api/auth/adoption-proof HTTP/1.1"));
        assert!(health.starts_with("GET /health HTTP/1.1"));
        for request in [proof, health] {
            assert!(
                !request.contains(TEST_REMOTE_DAEMON_TOKEN),
                "loopback tunnel request transmitted the remote daemon token"
            );
            let lowercase = request.to_ascii_lowercase();
            assert!(!lowercase.contains("\r\nauthorization:"));
            assert!(!lowercase.contains("\r\nx-opensui-token:"));
            assert!(!lowercase.contains("\r\ncookie:"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn probe_ssh_host_parses_remote_probe_and_uses_safe_explicit_argv() {
        let temp = TestTempDir::new("probe-success");
        let capture = prepare_capture(&temp);
        let fake = write_fake_ssh(
            &temp.path,
            &format!(
                "{}\ncat <<'EOF'\nOPENSUI_PROBE_OS=Linux\nOPENSUI_PROBE_ARCH=x86_64\nOPENSUI_PROBE_SYSTEMD=yes\nOPENSUI_PROBE_BIN=yes\nOPENSUI_PROBE_VERSION=opensui 0.1.0\nOPENSUI_PROBE_DAEMON_HEALTHY=yes\nEOF\nexit 0\n",
                capture_prefix(&capture)
            ),
        );

        let result = probe_ssh_host_with_ssh_binary("server", &fake);
        assert!(result.reachable, "probe unexpectedly failed: {result:?}");
        assert_eq!(result.os.as_deref(), Some("Linux"));
        assert_eq!(result.arch.as_deref(), Some("x86_64"));
        assert!(result.has_systemd);
        assert!(result.opensui_installed);
        assert_eq!(result.opensui_version.as_deref(), Some("opensui 0.1.0"));
        assert!(result.daemon_running);
        assert_eq!(result.recommended_mode, "connect");
        assert_eq!(result.error, None);
        assert_eq!(result.hint, None);

        let args = read_captured_args(&capture);
        assert_eq!(
            args[..7],
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=8",
                "-o",
                "StrictHostKeyChecking=yes",
                "--"
            ]
        );
        assert_strict_host_key_checking_before_separator(&args);
        assert_eq!(args[7], "server");
        assert!(args[8].contains("OPENSUI_PROBE_OS"));
        assert!(args[8].contains("OPENSUI_PROBE_DAEMON_HEALTHY"));
    }

    #[cfg(unix)]
    #[test]
    fn probe_ssh_host_reports_unreachable_hosts_with_actionable_hint() {
        let temp = TestTempDir::new("probe-unreachable");
        let fake = write_fake_ssh(
            &temp.path,
            "echo 'ssh: connect to host example port 22: Connection timed out' >&2\nexit 255\n",
        );

        let result = probe_ssh_host_with_ssh_binary("server", &fake);
        assert!(!result.reachable);
        assert!(!result.opensui_installed);
        assert_eq!(result.recommended_mode, "unreachable");
        assert!(result
            .error
            .expect("error is present")
            .contains("timed out"));
        let hint = result.hint.expect("unreachable hint is present");
        assert!(hint.contains("unreachable"));
        assert!(hint.contains("TCP port 22"));
    }

    #[cfg(unix)]
    #[test]
    fn probe_ssh_host_reports_authentication_failure_with_key_hint() {
        let temp = TestTempDir::new("probe-auth");
        let fake = write_fake_ssh(
            &temp.path,
            "echo 'server: Permission denied (publickey,password).' >&2\nexit 255\n",
        );

        let result = probe_ssh_host_with_ssh_binary("user@server", &fake);
        assert!(!result.reachable);
        let hint = result.hint.expect("authentication hint is present");
        assert!(hint.contains("ssh-copy-id user@server"));
        assert!(hint.contains("IdentityFile"));
    }

    #[cfg(unix)]
    #[test]
    fn probe_ssh_host_host_key_failure_gives_manual_verification_hint() {
        let temp = TestTempDir::new("probe-host-key");
        let fake = write_fake_ssh(
            &temp.path,
            "echo 'Host key verification failed.' >&2\nexit 255\n",
        );

        let result = probe_ssh_host_with_ssh_binary("user@server", &fake);
        assert!(!result.reachable);
        assert!(result
            .error
            .expect("host key error is present")
            .contains("Host key verification failed"));
        let hint = result.hint.expect("host key guidance hint is present");
        assert!(hint.contains("Host key is not yet in ~/.ssh/known_hosts"));
        assert!(hint.contains("ssh user@server"));
        assert!(hint.contains("before probing, installing, or opening a tunnel"));
    }

    #[cfg(unix)]
    #[test]
    fn probe_ssh_host_rejects_invalid_target_without_launching_ssh() {
        let temp = TestTempDir::new("probe-invalid");
        let capture = prepare_capture(&temp);
        let fake = write_fake_ssh(&temp.path, &capture_prefix(&capture));

        let result = probe_ssh_host_with_ssh_binary("-oProxyCommand=bad", &fake);
        assert!(!result.reachable);
        assert!(result
            .error
            .expect("validation error is present")
            .contains("SSH target"));
        assert!(!capture.join("count").exists());
    }

    #[cfg(unix)]
    fn install_request(target: &str) -> SshInstallRequest {
        SshInstallRequest {
            target: target.to_owned(),
            install_service: true,
            version: Some("v1.2.3".to_owned()),
            from_source: false,
            dry_run: false,
        }
    }

    #[cfg(unix)]
    #[test]
    fn install_over_ssh_uses_explicit_argv_streams_logs_and_builds_exact_remote_command() {
        let temp = TestTempDir::new("install-success");
        let capture = prepare_capture(&temp);
        let fake = write_fake_ssh(
            &temp.path,
            &format!(
                "{}printf 'downloading release\\n'\nprintf 'installer warning\\n' >&2\nprintf 'install complete\\n'\nexit 0\n",
                capture_prefix(&capture)
            ),
        );
        let request = install_request("server");
        let mut events = Vec::new();

        let result = install_opensui_over_ssh_with_ssh_binary(&request, &fake, |stream, line| {
            events.push((stream.to_owned(), line.to_owned()));
        })
        .expect("installer runs through fake ssh");

        assert!(result.success, "install unexpectedly failed: {result:?}");
        assert_eq!(result.exit_code, Some(0));
        assert!(result.service_enabled);
        assert_eq!(result.error, None);
        assert!(result
            .log_lines
            .iter()
            .any(|line| line == "downloading release"));
        assert!(result
            .log_lines
            .iter()
            .any(|line| line == "installer warning"));
        assert!(result
            .log_lines
            .iter()
            .any(|line| line == "install complete"));
        assert!(events
            .iter()
            .any(|(stream, line)| stream == "stdout" && line == "downloading release"));
        assert!(events
            .iter()
            .any(|(stream, line)| stream == "stderr" && line == "installer warning"));

        let args = read_captured_args(&capture);
        assert_eq!(
            args[..7],
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=15",
                "-o",
                "StrictHostKeyChecking=yes",
                "--"
            ]
        );
        assert_strict_host_key_checking_before_separator(&args);
        assert_eq!(args[7], "server");
        let remote_script = &args[8];
        assert!(remote_script.contains(
            "url='https://raw.githubusercontent.com/nexus-tech-th/opensui/v1.2.3/scripts/install.sh'"
        ));
        assert!(remote_script.contains("tmp=\"$(mktemp)\" || exit $?"));
        assert!(remote_script.contains("trap 'rm -f \"$tmp\"' EXIT"));
        assert!(remote_script
            .contains("curl -fsSL --proto '=https' --tlsv1.2 \"$url\" -o \"$tmp\" || exit $?"));
        assert!(remote_script.contains("wget --https-only -qO \"$tmp\" \"$url\" || exit $?"));
        assert!(remote_script.contains(
            "[ -s \"$tmp\" ] || { echo 'OpenSUI installer download was empty' >&2; exit 1; }"
        ));
        assert!(remote_script
            .contains("sh \"$tmp\" --mode server --yes --service --version v1.2.3\nexit $?"));
        assert!(!remote_script.contains("| sh"));
        assert!(!remote_script.contains("--from-source"));
        assert!(!remote_script.contains("--dry-run"));
    }

    #[cfg(unix)]
    #[test]
    fn remote_install_script_pins_requested_release_and_uses_main_only_without_a_version() {
        let versioned = build_remote_install_script(&install_request("server"));
        assert!(versioned.contains(
            "url='https://raw.githubusercontent.com/nexus-tech-th/opensui/v1.2.3/scripts/install.sh'"
        ));

        let mut unversioned_request = install_request("server");
        unversioned_request.version = None;
        let unversioned = build_remote_install_script(&unversioned_request);
        assert!(unversioned.contains(
            "url='https://raw.githubusercontent.com/nexus-tech-th/opensui/main/scripts/install.sh'"
        ));
        assert!(!unversioned.contains("--version"));
    }

    #[cfg(unix)]
    #[test]
    fn install_over_ssh_includes_no_service_source_and_dry_run_flags_in_fixed_order() {
        let temp = TestTempDir::new("install-flags");
        let capture = prepare_capture(&temp);
        let fake = write_fake_ssh(&temp.path, &capture_prefix(&capture));
        let request = SshInstallRequest {
            target: "user@server".to_owned(),
            install_service: false,
            version: Some("v2.0.1-rc.1".to_owned()),
            from_source: true,
            dry_run: true,
        };

        let result = install_opensui_over_ssh_with_ssh_binary(&request, &fake, |_, _| {})
            .expect("fake installer succeeds");
        assert!(result.success);
        assert!(!result.service_enabled);

        let args = read_captured_args(&capture);
        let remote_script = args.last().expect("remote script argument exists");
        assert!(remote_script.contains(
            "--mode server --yes --no-service --version v2.0.1-rc.1 --from-source --dry-run"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn install_over_ssh_reports_nonzero_exit_and_retains_output_tail() {
        let temp = TestTempDir::new("install-nonzero");
        let fake = write_fake_ssh(&temp.path, "echo 'download failed' >&2\nexit 7\n");
        let request = install_request("server");
        let mut events = Vec::new();

        let result = install_opensui_over_ssh_with_ssh_binary(&request, &fake, |stream, line| {
            events.push((stream.to_owned(), line.to_owned()));
        })
        .expect("nonzero remote installer still returns a structured result");

        assert!(!result.success);
        assert_eq!(result.exit_code, Some(7));
        assert!(!result.service_enabled);
        assert!(result
            .error
            .expect("failure error is present")
            .contains("code 7"));
        assert_eq!(result.log_lines, ["download failed"]);
        assert_eq!(
            events,
            [("stderr".to_owned(), "download failed".to_owned())]
        );
    }

    #[cfg(unix)]
    #[test]
    fn install_over_ssh_fails_closed_when_remote_downloader_exits_nonzero_with_empty_stdout() {
        let temp = TestTempDir::new("install-empty-nonzero");
        let bin = temp.path.join("bin");
        fs::create_dir_all(&bin).expect("fake remote downloader directory is created");
        write_executable_script(&bin.join("curl"), "exit 7\n");
        let fake = write_fake_ssh(
            &temp.path,
            &format!(
                "PATH={}:$PATH\nexport PATH\nlast=\nfor arg in \"$@\"; do\n    last=$arg\ndone\nsh -c \"$last\"\nexit $?\n",
                shell_quote_path(&bin)
            ),
        );
        let request = install_request("server");
        let mut events = Vec::new();

        let result = install_opensui_over_ssh_with_ssh_binary(&request, &fake, |stream, line| {
            events.push((stream.to_owned(), line.to_owned()));
        })
        .expect("failed remote downloader still returns a structured result");

        assert!(!result.success);
        assert!(!result.service_enabled);
        assert_eq!(result.exit_code, Some(7));
        assert!(result.log_lines.is_empty());
        assert!(events.is_empty());
        assert!(result
            .error
            .expect("failure error is present")
            .contains("code 7"));
    }

    #[cfg(unix)]
    #[test]
    fn install_over_ssh_enforces_timeout_and_kills_child() {
        let temp = TestTempDir::new("install-timeout");
        let fake = write_fake_ssh(&temp.path, "exec sleep 30\n");
        let request = install_request("server");
        let started = Instant::now();

        let result = install_opensui_over_ssh_internal(
            &request,
            &fake,
            Duration::from_millis(100),
            |_, _| {},
        )
        .expect("timeout returns a structured result");

        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(!result.success);
        assert_eq!(result.exit_code, None);
        assert!(result
            .error
            .expect("timeout error is present")
            .contains("timed out"));
    }

    #[cfg(unix)]
    #[test]
    fn install_over_ssh_bounds_retained_tail_to_two_hundred_lines() {
        let temp = TestTempDir::new("install-tail");
        let fake = write_fake_ssh(
            &temp.path,
            "i=0\nwhile [ $i -lt 250 ]; do\n    echo line-$i\n    i=$((i + 1))\ndone\nexit 0\n",
        );
        let request = install_request("server");
        let mut callback_lines = 0_usize;

        let result = install_opensui_over_ssh_with_ssh_binary(&request, &fake, |_, _| {
            callback_lines += 1;
        })
        .expect("fake installer succeeds");

        assert!(result.success);
        assert_eq!(callback_lines, 250);
        assert_eq!(result.log_lines.len(), INSTALL_TAIL_MAX_LINES);
        assert_eq!(
            result.log_lines.first().map(String::as_str),
            Some("line-50")
        );
        assert_eq!(
            result.log_lines.last().map(String::as_str),
            Some("line-249")
        );
        assert!(result.log_lines.iter().map(String::len).sum::<usize>() <= INSTALL_TAIL_MAX_BYTES);
    }

    #[cfg(unix)]
    #[test]
    fn install_over_ssh_drains_bounded_channel_when_output_floods() {
        let temp = TestTempDir::new("install-flood");
        let fake = write_fake_ssh(
            &temp.path,
            "i=0
while [ $i -lt 1000 ]; do
    echo flood-$i
    i=$((i + 1))
done
exit 0
",
        );
        let request = install_request("server");
        let mut events = Vec::new();

        let result = install_opensui_over_ssh_internal(
            &request,
            &fake,
            Duration::from_secs(10),
            |stream, line| {
                events.push((stream.to_owned(), line.to_owned()));
            },
        )
        .expect("flooding fake installer completes");

        assert!(result.success);
        assert_eq!(events.len(), MAX_EMITTED_LOG_LINES + 1);
        assert!(events.len() <= MAX_EMITTED_LOG_LINES + 1);
        assert_eq!(
            events
                .iter()
                .filter(|(_, line)| line == INSTALL_LOG_TRUNCATED_LINE)
                .count(),
            1
        );
        let (truncation_stream, truncation_line) = events.last().expect("truncation marker exists");
        assert_eq!(truncation_stream, "stderr");
        assert_eq!(truncation_line, INSTALL_LOG_TRUNCATED_LINE);
        assert!(events[..MAX_EMITTED_LOG_LINES]
            .iter()
            .all(|(stream, line)| stream == "stdout" && line.starts_with("flood-")));
        assert_eq!(result.log_lines.len(), INSTALL_TAIL_MAX_LINES);
        assert_eq!(
            result.log_lines.first().map(String::as_str),
            Some("flood-800")
        );
        assert_eq!(
            result.log_lines.last().map(String::as_str),
            Some("flood-999")
        );
    }

    #[test]
    fn install_log_emission_budget_enforces_byte_cap_with_one_truncation_marker() {
        let mut budget = InstallLogEmissionBudget::default();
        let mut events = Vec::new();
        let mut emit_line = |stream: &str, line: &str| {
            events.push((stream.to_owned(), line.to_owned()));
        };
        let large_line = "x".repeat(INSTALL_LINE_MAX_BYTES);

        for _ in 0..300 {
            budget.emit(&mut emit_line, "stdout", &large_line);
        }

        assert!(events.len() < 300);
        assert_eq!(
            events
                .iter()
                .filter(|(_, line)| line == INSTALL_LOG_TRUNCATED_LINE)
                .count(),
            1
        );
        assert_eq!(
            events.last().map(|(_, line)| line.as_str()),
            Some(INSTALL_LOG_TRUNCATED_LINE)
        );
        assert!(events.iter().map(|(_, line)| line.len()).sum::<usize>() <= MAX_TOTAL_LOG_BYTES);
    }

    #[cfg(unix)]
    #[test]
    fn install_over_ssh_rejects_injectable_target_and_version_before_launching_ssh() {
        let temp = TestTempDir::new("install-validation");
        let capture = prepare_capture(&temp);
        let fake = write_fake_ssh(&temp.path, &capture_prefix(&capture));
        let mut bad_target = install_request("server;rm -rf /");
        bad_target.version = Some("v1.2.3".to_owned());
        assert!(install_opensui_over_ssh_with_ssh_binary(&bad_target, &fake, |_, _| {}).is_err());

        let mut bad_version = install_request("server");
        bad_version.version = Some("v1.2.3;rm".to_owned());
        assert!(install_opensui_over_ssh_with_ssh_binary(&bad_version, &fake, |_, _| {}).is_err());
        assert!(!capture.join("count").exists());
    }

    #[cfg(unix)]
    #[test]
    fn remote_daemon_token_bootstrap_uses_strict_argv() {
        let temp = TestTempDir::new("remote-token-argv");
        let capture = prepare_capture(&temp);
        let fake = write_fake_ssh(
            &temp.path,
            &format!(
                "{}\nprintf '%s\\n' '{}'\nexit 0\n",
                capture_prefix(&capture),
                TEST_REMOTE_DAEMON_TOKEN
            ),
        );

        let token = fetch_remote_daemon_token("server", &fake)
            .expect("fake remote token bootstrap succeeds");
        assert_eq!(token.as_str(), TEST_REMOTE_DAEMON_TOKEN);

        let args = read_captured_args(&capture);
        assert_eq!(
            args[..7],
            [
                "-o",
                "BatchMode=yes",
                "-o",
                "StrictHostKeyChecking=yes",
                "-o",
                "ConnectTimeout=10",
                "--"
            ]
        );
        assert_strict_host_key_checking_before_separator(&args);
        assert_eq!(args[7], "server");
        assert!(args[8].contains(".opensui/daemon.token"));
        assert!(args[8].contains("[ ! -L \"$tok\" ]"));
    }

    #[cfg(unix)]
    #[test]
    fn remote_daemon_token_bootstrap_errors_never_echo_token_like_stderr() {
        let temp = TestTempDir::new("remote-token-error-redaction");
        let fake = write_fake_ssh(
            &temp.path,
            &format!("printf '%s' '{}' >&2\nexit 72\n", TEST_REMOTE_DAEMON_TOKEN),
        );

        let error = match fetch_remote_daemon_token("server", &fake) {
            Ok(_) => panic!("remote token probe failure must be surfaced"),
            Err(error) => error,
        };
        assert!(error.contains("could not be read securely"));
        assert!(
            !error.contains(TEST_REMOTE_DAEMON_TOKEN),
            "remote token bootstrap error echoed secret-like stderr: {error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn tunnel_supervisor_starts_lists_deduplicates_and_stops_fake_tunnel() {
        let temp = TestTempDir::new("tunnel-lifecycle");
        let capture = prepare_capture(&temp);
        let request_capture = temp.path.join("requests");
        let fake = write_fake_ssh(
            &temp.path,
            &format!(
                "{}\n{}",
                capture_prefix(&capture),
                fake_ssh_tunnel_listener_body(&request_capture)
            ),
        );
        let supervisor = SshTunnelSupervisor::with_ssh_binary(&fake);

        let info = supervisor
            .start_tunnel("server", None, Some(4310))
            .expect("fake tunnel starts");
        assert_eq!(info.target, "server");
        assert_eq!(info.remote_port, 4310);
        assert!(info.local_port >= 1024);
        assert_eq!(
            info.local_url,
            format!("http://127.0.0.1:{}", info.local_port)
        );
        assert!(info.pid > 0);
        assert!(info.active);

        let duplicate = supervisor
            .start_tunnel("server", Some(49000), Some(9999))
            .expect("active duplicate returns existing tunnel info");
        assert_eq!(duplicate, info);
        assert_eq!(supervisor.list_tunnels(), vec![info.clone()]);

        wait_for_capture(&capture);
        let args = read_captured_args(&capture);
        assert_eq!(args.len(), 18);
        assert_eq!(
            args[..15],
            [
                "-N",
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "ServerAliveInterval=30",
                "-o",
                "ServerAliveCountMax=3",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "StrictHostKeyChecking=yes",
                "-L"
            ]
        );
        assert_strict_host_key_checking_before_separator(&args);
        assert_eq!(
            args[15],
            format!("127.0.0.1:{}:127.0.0.1:4310", info.local_port)
        );
        assert_eq!(args[16], "--");
        assert_eq!(args[17], "server");
        assert_tunnel_http_requests_never_carry_token(&request_capture);

        assert!(supervisor.stop_tunnel("server").expect("fake tunnel stops"));
        assert!(supervisor.list_tunnels().is_empty());
        assert!(!supervisor
            .stop_tunnel("server")
            .expect("stopping an absent tunnel is a clean false"));
    }

    #[cfg(unix)]
    #[test]
    fn tunnel_supervisor_rejects_reusing_a_managed_local_port_for_another_target() {
        let temp = TestTempDir::new("tunnel-port-conflict");
        let fake = write_fake_ssh(
            &temp.path,
            &fake_ssh_tunnel_listener_body(&temp.path.join("requests")),
        );
        let supervisor = SshTunnelSupervisor::with_ssh_binary(&fake);
        let first_port = select_free_loopback_port(&HashSet::new())
            .expect("test can reserve an initial loopback port");
        let first = supervisor
            .start_tunnel("server-a", Some(first_port), None)
            .expect("first tunnel starts");

        let error = supervisor
            .start_tunnel("server-b", Some(first.local_port), None)
            .expect_err("second target cannot reuse the managed local port");
        assert!(error.contains("already used"));
        assert_eq!(supervisor.list_tunnels().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn tunnel_supervisor_reaps_exited_children_before_reusing_target() {
        let temp = TestTempDir::new("tunnel-reap");
        let fake = write_fake_ssh(
            &temp.path,
            &fake_ssh_tunnel_listener_body(&temp.path.join("requests")),
        );
        let supervisor = SshTunnelSupervisor::with_ssh_binary(&fake);

        let first = supervisor
            .start_tunnel("server", None, None)
            .expect("fake tunnel starts");
        unsafe {
            libc::kill(first.pid as i32, libc::SIGTERM);
        }
        for _ in 0..100 {
            if supervisor.list_tunnels().is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(supervisor.list_tunnels().is_empty());

        let second = supervisor
            .start_tunnel("server", None, None)
            .expect("target can be reused after child is reaped");
        assert!(second.active);
        assert_ne!(first.pid, second.pid);
    }

    #[cfg(unix)]
    #[test]
    fn tunnel_supervisor_fails_fast_with_stderr_when_ssh_cannot_authenticate() {
        let temp = TestTempDir::new("tunnel-auth-failure");
        let fake = write_fake_ssh(
            &temp.path,
            &format!(
                "{}\necho 'Permission denied (publickey)' >&2\nexit 255\n",
                fake_ssh_token_bootstrap_success_body()
            ),
        );
        let supervisor = SshTunnelSupervisor::with_ssh_binary(&fake);

        let error = supervisor
            .start_tunnel("server", None, None)
            .expect_err("ssh authentication failure prevents tunnel registration");

        assert!(error.contains("exited before opening 127.0.0.1:"));
        assert!(error.contains("Permission denied (publickey)"));
        assert!(supervisor.list_tunnels().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn tunnel_supervisor_times_out_kills_and_does_not_register_unbound_ssh() {
        let temp = TestTempDir::new("tunnel-startup-timeout");
        let pid_file = temp.path.join("fake-ssh.pid");
        let fake = write_fake_ssh(
            &temp.path,
            &format!(
                "{}\nprintf '%s' \"$$\" > {}\nexec sleep 30\n",
                fake_ssh_token_bootstrap_success_body(),
                shell_quote_path(&pid_file)
            ),
        );
        let supervisor = SshTunnelSupervisor::with_ssh_binary(&fake);

        let error = supervisor
            .start_tunnel("server", None, None)
            .expect_err("unbound ssh tunnel times out");

        assert!(error.contains("timed out waiting for SSH tunnel on 127.0.0.1:"));
        assert!(supervisor.list_tunnels().is_empty());
        let pid = fs::read_to_string(&pid_file)
            .expect("fake ssh pid was captured")
            .trim()
            .parse::<i32>()
            .expect("fake ssh pid is numeric");
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
    }

    #[test]
    fn tunnel_supervisor_refuses_an_externally_occupied_local_port_before_probing_it() {
        let listener =
            TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("test can occupy a loopback port");
        let occupied_port = listener
            .local_addr()
            .expect("occupied listener address is available")
            .port();
        let supervisor = SshTunnelSupervisor::with_ssh_binary(Path::new("definitely-not-ssh"));

        let error = supervisor
            .start_tunnel("server", Some(occupied_port), None)
            .expect_err("an externally occupied loopback port is not mistaken for ssh readiness");

        assert!(error.contains("already in use"));
        assert!(supervisor.list_tunnels().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn tunnel_supervisor_rejects_static_health_impersonator_without_valid_proof_and_reaps_child() {
        for proof_mode in ["wrong-proof", "missing-proof"] {
            let temp = TestTempDir::new(&format!("tunnel-rogue-{proof_mode}"));
            let request_capture = temp.path.join("requests");
            let fake = write_fake_ssh(
                &temp.path,
                &fake_ssh_tunnel_listener_body_with_proof_mode(&request_capture, proof_mode),
            );
            let supervisor = SshTunnelSupervisor::with_ssh_binary(&fake);

            let error = supervisor
                .start_tunnel("rogue-listener", None, Some(4310))
                .expect_err("static health JSON without a valid ownership proof must be rejected");

            assert!(
                error.contains("refusing to trust the listener")
                    && error.contains("remote daemon ownership proof failed"),
                "unexpected rogue listener error: {error}"
            );
            assert!(
                !error.contains(TEST_REMOTE_DAEMON_TOKEN),
                "tunnel rejection error leaked the remote daemon token"
            );
            assert!(supervisor.list_tunnels().is_empty());

            let captured = fs::read_to_string(request_capture.join("request-1"))
                .expect("rogue listener captured the ownership proof request");
            assert!(captured.starts_with("POST /api/auth/adoption-proof HTTP/1.1"));
            assert!(
                !captured.contains(TEST_REMOTE_DAEMON_TOKEN),
                "ownership proof request transmitted the remote daemon token"
            );
            let lowercase = captured.to_ascii_lowercase();
            assert!(!lowercase.contains("\r\nauthorization:"));
            assert!(!lowercase.contains("\r\nx-opensui-token:"));
            assert!(!lowercase.contains("\r\ncookie:"));

            let pid = fs::read_to_string(request_capture.join("tunnel-shell.pid"))
                .expect("rogue fake ssh pid was captured")
                .trim()
                .parse::<u32>()
                .expect("rogue fake ssh pid is numeric");
            #[cfg(target_os = "linux")]
            assert!(
                !Path::new(&format!("/proc/{pid}")).exists(),
                "rogue tunnel child pid {pid} was not killed and reaped"
            );
        }
    }

    #[test]
    fn tunnel_supervisor_rejects_invalid_targets_zero_remote_and_privileged_local_ports() {
        let supervisor = SshTunnelSupervisor::with_ssh_binary(Path::new("definitely-not-ssh"));
        assert!(supervisor
            .start_tunnel("-oProxyCommand=bad", None, None)
            .is_err());
        assert!(supervisor.start_tunnel("server", None, Some(0)).is_err());
        assert!(supervisor.start_tunnel("server", Some(1023), None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn tunnel_supervisor_treats_zero_local_port_as_safe_automatic_selection() {
        let temp = TestTempDir::new("tunnel-zero-local-port");
        let fake = write_fake_ssh(
            &temp.path,
            &fake_ssh_tunnel_listener_body(&temp.path.join("requests")),
        );
        let supervisor = SshTunnelSupervisor::with_ssh_binary(&fake);

        let info = supervisor
            .start_tunnel("server", Some(0), None)
            .expect("zero local port selects a safe ephemeral loopback port");

        assert!(info.local_port >= 1024);
        assert_eq!(
            info.local_url,
            format!("http://127.0.0.1:{}", info.local_port)
        );
        assert!(supervisor.stop_tunnel("server").expect("tunnel stops"));
    }

    #[cfg(unix)]
    #[test]
    fn tunnel_supervisor_stop_all_and_drop_clean_up_fake_children() {
        let temp = TestTempDir::new("tunnel-drop");
        let fake = write_fake_ssh(
            &temp.path,
            &fake_ssh_tunnel_listener_body(&temp.path.join("requests")),
        );
        {
            let supervisor = SshTunnelSupervisor::with_ssh_binary(&fake);
            let first = supervisor
                .start_tunnel("server-a", None, None)
                .expect("first fake tunnel starts");
            let second = supervisor
                .start_tunnel("server-b", None, None)
                .expect("second fake tunnel starts");
            assert_eq!(supervisor.list_tunnels().len(), 2);
            assert_ne!(first.pid, second.pid);
            supervisor.stop_all();
            assert!(supervisor.list_tunnels().is_empty());
            assert!(supervisor.start_tunnel("server-a", None, None).is_err());
        }

        let pid;
        {
            let supervisor = SshTunnelSupervisor::with_ssh_binary(&fake);
            let third = supervisor
                .start_tunnel("server-c", None, None)
                .expect("third fake tunnel starts");
            assert!(third.pid > 0);
            pid = third.pid;
        }
        let _ = pid;

        #[cfg(target_os = "linux")]
        {
            thread::sleep(Duration::from_millis(80));
            assert!(
                !Path::new(&format!("/proc/{pid}")).exists(),
                "fake ssh child pid {pid} survived supervisor drop"
            );
        }
    }

    #[test]
    fn tail_log_enforces_line_and_byte_bounds() {
        let mut tail = TailLog::default();
        for index in 0..210 {
            tail.push(&format!("line-{index}"));
        }
        assert_eq!(tail.lines.len(), INSTALL_TAIL_MAX_LINES);
        assert_eq!(tail.lines.first().map(String::as_str), Some("line-10"));
        assert!(tail.bytes <= INSTALL_TAIL_MAX_BYTES);

        let mut byte_tail = TailLog::default();
        byte_tail.push(&"x".repeat(INSTALL_TAIL_MAX_BYTES + 100));
        assert_eq!(byte_tail.lines.len(), 1);
        assert!(byte_tail.bytes <= INSTALL_TAIL_MAX_BYTES);
    }

    #[cfg(unix)]
    #[test]
    fn remote_probe_and_install_scripts_pass_posix_sh_syntax_check() {
        let temp = TestTempDir::new("remote-script-syntax");
        for (name, script) in [
            ("probe.sh", REMOTE_PROBE_SCRIPT.to_owned()),
            (
                "token-probe.sh",
                REMOTE_DAEMON_TOKEN_PROBE_SCRIPT.to_owned(),
            ),
            (
                "install.sh",
                build_remote_install_script(&install_request("server")),
            ),
        ] {
            let path = temp.path.join(name);
            write_test_file(&path, &script);
            let output = std::process::Command::new("sh")
                .arg("-n")
                .arg(&path)
                .output()
                .expect("POSIX sh syntax checker runs");
            assert!(
                output.status.success(),
                "{name} failed POSIX sh syntax check: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn run_command_bounded_timeout_kills_process_group_and_never_hangs_on_inherited_stderr() {
        let temp = TestTempDir::new("bounded-command-grandchild");
        let child_pid_file = temp.path.join("grandchild.pid");
        let script = format!(
            "sleep 60 &\necho $! > \"{}\"\necho 'bounded stderr before hang' >&2\nexec sleep 60\n",
            child_pid_file.display()
        );
        let fake_command = temp.path.join("hung-command");
        write_executable_script(&fake_command, &script);
        let mut command = Command::new(&fake_command);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let started = Instant::now();
        let output = run_command_bounded(&mut command, Duration::from_millis(100), 1024)
            .expect("bounded command returns after killing the timed-out process group");

        assert!(output.timed_out);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "bounded command hung on inherited stdout/stderr: elapsed={:?}",
            started.elapsed()
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("bounded stderr before hang"));

        #[cfg(target_os = "linux")]
        {
            let grandchild_pid = fs::read_to_string(&child_pid_file)
                .expect("grandchild pid was captured")
                .trim()
                .to_owned();
            thread::sleep(Duration::from_millis(120));
            assert!(
                !Path::new(&format!("/proc/{grandchild_pid}")).exists(),
                "grandchild pid {grandchild_pid} survived process-group SIGKILL"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn tunnel_timeout_with_lingering_grandchild_holding_stderr_never_hangs() {
        let temp = TestTempDir::new("tunnel-grandchild-stderr");
        let child_pid_file = temp.path.join("grandchild.pid");
        let script = format!(
            "#!/bin/sh\n{}\nsleep 60 &\necho $! > \"{}\"\necho 'proxy command hanging' >&2\nexec sleep 60\n",
            fake_ssh_token_bootstrap_success_body(),
            child_pid_file.display()
        );
        let fake_ssh = temp.path.join("fake-ssh-hung-proxy");
        write_executable_script(&fake_ssh, &script);
        let supervisor = SshTunnelSupervisor::with_ssh_binary(&fake_ssh);

        let started = Instant::now();
        let error = supervisor
            .start_tunnel("hung-proxy", None, Some(4310))
            .expect_err("hung proxy tunnel must time out cleanly");
        assert!(
            started.elapsed() < TUNNEL_STARTUP_TIMEOUT + Duration::from_secs(3),
            "tunnel timeout must not hang waiting on inherited stderr: elapsed={:?}",
            started.elapsed()
        );
        assert!(
            error.contains("timed out") && error.contains("proxy command hanging"),
            "unexpected timeout error: {error}"
        );
        assert!(supervisor.list_tunnels().is_empty());

        #[cfg(target_os = "linux")]
        {
            if let Ok(raw_pid) = fs::read_to_string(&child_pid_file) {
                let grandchild_pid = raw_pid.trim();
                if !grandchild_pid.is_empty() {
                    thread::sleep(Duration::from_millis(120));
                    assert!(
                        !Path::new(&format!("/proc/{grandchild_pid}")).exists(),
                        "grandchild proxy pid {grandchild_pid} survived process-group SIGKILL"
                    );
                }
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn reap_exited_tunnels_kills_process_group_descendants_after_natural_ssh_exit() {
        let temp = TestTempDir::new("tunnel-natural-exit-reap");
        let child_pid_file = temp.path.join("descendant.pid");
        let script = r#"#!/bin/sh
__TOKEN_BOOTSTRAP__
port=""
while [ "$#" -gt 0 ]; do
  if [ "$1" = "-L" ]; then
    shift
    port=$(printf '%s' "$1" | cut -d: -f2)
  fi
  shift
done
sleep 60 &
echo $! > "__CHILD_PID_FILE__"
python3 - "$port" <<'PY'
import hashlib
import hmac
import json
import socket
import sys
import time

port = int(sys.argv[1])
token = b"__OPENSUI_TEST_TOKEN__"


def read_request(connection):
    data = b""
    while b"\r\n\r\n" not in data and len(data) < 8192:
        chunk = connection.recv(4096)
        if not chunk:
            break
        data += chunk
    header, separator, rest = data.partition(b"\r\n\r\n")
    if not separator:
        return data
    content_length = 0
    for line in header.split(b"\r\n")[1:]:
        name, _, value = line.partition(b":")
        if name.strip().lower() == b"content-length":
            try:
                content_length = int(value.strip())
            except ValueError:
                content_length = 0
    while len(rest) < content_length:
        chunk = connection.recv(4096)
        if not chunk:
            break
        rest += chunk
    return header + separator + rest


def write_response(connection, status, body):
    payload = json.dumps(body, separators=(",", ":")).encode("utf-8")
    reason = {200: "OK", 400: "Bad Request", 404: "Not Found"}.get(status, "Error")
    connection.sendall(
        (
            "HTTP/1.1 %d %s\r\nContent-Type: application/json\r\nContent-Length: %d\r\nConnection: close\r\n\r\n"
            % (status, reason, len(payload))
        ).encode("ascii")
        + payload
    )


s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
s.bind(("127.0.0.1", port))
s.listen(4)
health_seen = False
while not health_seen:
    conn, _ = s.accept()
    conn.settimeout(1)
    request = read_request(conn)
    request_line = request.split(b"\r\n", 1)[0].split()
    method = request_line[0].decode("ascii") if len(request_line) > 0 else ""
    target = request_line[1].decode("ascii") if len(request_line) > 1 else ""
    if method == "POST" and target == "/api/auth/adoption-proof":
        body = request.split(b"\r\n\r\n", 1)[1] if b"\r\n\r\n" in request else b""
        try:
            nonce = json.loads(body.decode("utf-8")).get("nonce")
        except (UnicodeDecodeError, json.JSONDecodeError, AttributeError):
            nonce = None
        if not isinstance(nonce, str):
            write_response(conn, 400, {"error": "invalid_nonce"})
        else:
            proof = hmac.new(
                token, ("opensui-adoption-v1:" + nonce).encode("ascii"), hashlib.sha256
            ).hexdigest()
            write_response(
                conn,
                200,
                {
                    "service": "opensui-server",
                    "version": "test-tunnel",
                    "nonce": nonce,
                    "proof": proof,
                },
            )
    elif method == "GET" and target == "/health":
        write_response(
            conn,
            200,
            {"status": "ok", "service": "opensui-server", "version": "0.1.0"},
        )
        health_seen = True
    else:
        write_response(conn, 404, {"error": "not_found"})
    conn.close()
s.close()
time.sleep(0.15)
PY
exit 0
"#
        .replace("__TOKEN_BOOTSTRAP__", &fake_ssh_token_bootstrap_success_body())
        .replace("__CHILD_PID_FILE__", &child_pid_file.to_string_lossy())
        .replace("__OPENSUI_TEST_TOKEN__", TEST_REMOTE_DAEMON_TOKEN);
        let fake_ssh = temp.path.join("fake-ssh-natural-exit");
        write_executable_script(&fake_ssh, &script);
        let supervisor = SshTunnelSupervisor::with_ssh_binary(&fake_ssh);

        let info = supervisor
            .start_tunnel("natural-exit-host", None, Some(4310))
            .expect("tunnel should open briefly before natural ssh exit");
        assert_eq!(info.target, "natural-exit-host");

        // Wait for the ssh leader to exit naturally while leaving `sleep 60` alive.
        thread::sleep(Duration::from_millis(450));
        assert!(
            supervisor.list_tunnels().is_empty(),
            "reap_exited_tunnels must remove naturally exited tunnel"
        );

        #[cfg(target_os = "linux")]
        {
            let raw_pid =
                fs::read_to_string(&child_pid_file).expect("fake ssh should record descendant pid");
            let descendant_pid = raw_pid.trim();
            assert!(!descendant_pid.is_empty());
            thread::sleep(Duration::from_millis(120));
            assert!(
                !Path::new(&format!("/proc/{descendant_pid}")).exists(),
                "descendant pid {descendant_pid} survived natural-exit reap cleanup"
            );
        }
    }

    #[test]
    fn tunnel_health_response_requires_http_200_ok_opensui_identity() {
        for body in [
            br#"{"status":"ok","service":"opensui","version":"0.1.0"}"#.as_slice(),
            br#"{"status":"ok","service":"opensui-server","version":"0.1.0"}"#.as_slice(),
        ] {
            assert!(is_opensui_tunnel_health_response(
                &crate::loopback_http::LoopbackHttpResponse {
                    status: 200,
                    body: body.to_vec(),
                }
            ));
        }

        for (status, body) in [
            (401, br#"{"status":"ok","service":"opensui"}"#.as_slice()),
            (
                200,
                br#"{"status":"ok","service":"definitely-not-opensui"}"#.as_slice(),
            ),
            (
                200,
                br#"{"status":"degraded","service":"opensui"}"#.as_slice(),
            ),
            (200, b"not json".as_slice()),
        ] {
            assert!(!is_opensui_tunnel_health_response(
                &crate::loopback_http::LoopbackHttpResponse {
                    status,
                    body: body.to_vec(),
                }
            ));
        }
    }

    #[test]
    fn capture_tunnel_stderr_returns_bounded_bytes_without_waiting_forever_for_eof() {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        struct BlockingReader {
            rx: mpsc::Receiver<Vec<u8>>,
            pending: Vec<u8>,
        }
        impl Read for BlockingReader {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.pending.is_empty() {
                    match self.rx.recv() {
                        Ok(bytes) => self.pending = bytes,
                        Err(_) => return Ok(0),
                    }
                }
                let take = buf.len().min(self.pending.len());
                buf[..take].copy_from_slice(&self.pending[..take]);
                self.pending.drain(..take);
                Ok(take)
            }
        }
        tx.send(b"proxy stderr before hang\n".to_vec()).unwrap();
        let capture = spawn_tunnel_stderr_capture(
            BlockingReader {
                rx,
                pending: Vec::new(),
            },
            TUNNEL_STDERR_CAPTURE_LIMIT_BYTES,
        );
        let started = Instant::now();
        let captured = capture_tunnel_stderr(Some(capture));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "capture_tunnel_stderr must return promptly when EOF never arrives"
        );
        assert!(
            captured.contains("proxy stderr before hang"),
            "expected captured stderr before grace timeout, got: {captured:?}"
        );
        drop(tx);
    }

    #[test]
    fn remote_probe_script_is_fixed_read_only_sh_and_contains_required_keys() {
        for key in [
            "OPENSUI_PROBE_OS",
            "OPENSUI_PROBE_ARCH",
            "OPENSUI_PROBE_SYSTEMD",
            "OPENSUI_PROBE_BIN",
            "OPENSUI_PROBE_VERSION",
            "OPENSUI_PROBE_DAEMON_HEALTHY",
        ] {
            assert!(
                REMOTE_PROBE_SCRIPT.contains(key),
                "probe script lacks {key}"
            );
        }
        assert!(!REMOTE_PROBE_SCRIPT.contains("sudo"));
        assert!(!REMOTE_PROBE_SCRIPT.contains("rm "));
    }
}

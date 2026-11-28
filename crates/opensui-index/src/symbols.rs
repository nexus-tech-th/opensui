use regex::Regex;

use crate::types::{ExtractionResult, ImportRef, Symbol, SymbolKind};

/// L1 clean lightweight structural extractor. It intentionally uses deterministic lexical
/// structure plus brace/indentation balancing instead of an LLM or heavyweight build system.
/// Supported zero-LLM languages: Rust, TypeScript/JavaScript, Swift, Kotlin, Python, and Go.
#[derive(Debug, Default, Clone, Copy)]
pub struct SymbolExtractor;

impl SymbolExtractor {
    pub fn new() -> Self {
        Self
    }

    pub fn extract(&self, file_path: &str, language: &str, text: &str) -> ExtractionResult {
        let lines: Vec<&str> = text.lines().collect();
        let imports = extract_imports(file_path, language, &lines);
        let mut symbols = Vec::new();
        let patterns = symbol_patterns(language);
        let mut seen = std::collections::HashSet::new();

        for (idx, line) in lines.iter().enumerate() {
            for pattern in &patterns {
                let Some(captures) = pattern.regex.captures(line) else {
                    continue;
                };
                let Some(name_match) = captures.name("name") else {
                    continue;
                };
                let name = name_match.as_str().to_string();
                if name.is_empty() || seen.contains(&(pattern.kind, name.clone(), idx + 1)) {
                    continue;
                }
                seen.insert((pattern.kind, name.clone(), idx + 1));

                let mut kind = pattern.kind;
                if kind == SymbolKind::Function && is_test_symbol(&lines, idx, &name) {
                    kind = SymbolKind::Test;
                }
                if kind == SymbolKind::Constant
                    && matches!(language, "typescript" | "javascript")
                    && name.chars().next().is_some_and(char::is_uppercase)
                {
                    kind = SymbolKind::Component;
                }

                let end_line = if language == "python" {
                    python_end_line(&lines, idx)
                } else {
                    brace_end_line(&lines, idx)
                };
                let signature = extract_signature(&lines, idx, language);
                let receiver = captures.name("receiver").map(|m| {
                    m.as_str()
                        .split_whitespace()
                        .last()
                        .unwrap_or_default()
                        .trim_matches(|c| c == '(' || c == ')' || c == '&' || c == '*')
                        .to_string()
                });
                let qualified_name = if let Some(receiver) = receiver.filter(|r| !r.is_empty()) {
                    format!("{receiver}.{name}")
                } else {
                    qualified_name(file_path, &name)
                };
                let body_end = end_line.min(lines.len());
                let body = lines[(idx).min(lines.len().saturating_sub(1))..body_end].join("\n");
                let def_hash = blake3::hash(body.as_bytes()).to_hex().to_string();

                let exported = is_exported(language, line, &name);
                symbols.push(Symbol {
                    file_path: file_path.to_string(),
                    symbol_kind: kind,
                    qualified_name,
                    name,
                    start_line: idx + 1,
                    end_line,
                    signature,
                    docstring: extract_docstring(&lines, idx),
                    exported,
                    ref_count: 0,
                    importance_score: 0.0,
                    def_hash,
                });
                break;
            }
        }

        symbols.sort_by(|a, b| (a.start_line, &a.name).cmp(&(b.start_line, &b.name)));
        ExtractionResult { symbols, imports }
    }
}

struct SymbolPattern {
    kind: SymbolKind,
    regex: Regex,
}

fn symbol_patterns(language: &str) -> Vec<SymbolPattern> {
    let specs: Vec<(SymbolKind, &str)> = match language {
        "rust" => vec![
            (
                SymbolKind::Function,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:unsafe\s+)?fn\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Struct,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?struct\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Enum,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?enum\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Trait,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?trait\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Module,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Constant,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const|static)\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::TypeAlias,
                r"^\s*(?:pub(?:\([^)]*\))?\s+)?type\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
        ],
        "typescript" | "javascript" => vec![
            (
                SymbolKind::Function,
                r"^\s*(?:export\s+)?(?:default\s+)?(?:async\s+)?function\s+(?P<name>[A-Za-z_$][A-Za-z0-9_$]*)",
            ),
            (
                SymbolKind::Class,
                r"^\s*(?:export\s+)?(?:default\s+)?(?:abstract\s+)?class\s+(?P<name>[A-Za-z_$][A-Za-z0-9_$]*)",
            ),
            (
                SymbolKind::Interface,
                r"^\s*(?:export\s+)?interface\s+(?P<name>[A-Za-z_$][A-Za-z0-9_$]*)",
            ),
            (
                SymbolKind::Enum,
                r"^\s*(?:export\s+)?enum\s+(?P<name>[A-Za-z_$][A-Za-z0-9_$]*)",
            ),
            (
                SymbolKind::TypeAlias,
                r"^\s*(?:export\s+)?type\s+(?P<name>[A-Za-z_$][A-Za-z0-9_$]*)",
            ),
            (
                SymbolKind::Constant,
                r"^\s*(?:export\s+)?(?:const|let|var)\s+(?P<name>[A-Za-z_$][A-Za-z0-9_$]*)\s*(?::[^=]+)?=\s*(?:async\s*)?(?:\([^)]*\)|[A-Za-z_$][A-Za-z0-9_$]*)\s*=>",
            ),
        ],
        "swift" => vec![
            (
                SymbolKind::Function,
                r"^\s*(?:(?:public|open|internal|fileprivate|private)\s+)?(?:static\s+|class\s+)?func\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Class,
                r"^\s*(?:(?:public|open|internal|fileprivate|private)\s+)?(?:final\s+)?class\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Struct,
                r"^\s*(?:(?:public|open|internal|fileprivate|private)\s+)?struct\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Enum,
                r"^\s*(?:(?:public|open|internal|fileprivate|private)\s+)?enum\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Interface,
                r"^\s*(?:(?:public|open|internal|fileprivate|private)\s+)?protocol\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Extension,
                r"^\s*extension\s+(?P<name>[A-Za-z_][A-Za-z0-9_.]*)",
            ),
        ],
        "kotlin" => vec![
            (
                SymbolKind::Function,
                r"^\s*(?:(?:public|private|internal|protected)\s+)?(?:suspend\s+)?fun\s+(?:[A-Za-z_][A-Za-z0-9_.<>]*\.)?(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Class,
                r"^\s*(?:(?:public|private|internal|protected)\s+)?(?:data\s+|sealed\s+|abstract\s+)?class\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Interface,
                r"^\s*(?:(?:public|private|internal|protected)\s+)?interface\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Object,
                r"^\s*(?:(?:public|private|internal|protected)\s+)?object\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
            (
                SymbolKind::Enum,
                r"^\s*(?:(?:public|private|internal|protected)\s+)?enum\s+class\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)",
            ),
        ],
        "python" => vec![
            (
                SymbolKind::Function,
                r"^\s*(?:async\s+)?def\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*\(",
            ),
            (
                SymbolKind::Class,
                r"^\s*class\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*(?:\([^)]*\))?:",
            ),
        ],
        "go" => vec![
            (
                SymbolKind::Function,
                r"^func\s+(?:\((?P<receiver>[^)]*)\)\s*)?(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s*\(",
            ),
            (
                SymbolKind::Struct,
                r"^type\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s+struct\b",
            ),
            (
                SymbolKind::Interface,
                r"^type\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s+interface\b",
            ),
            (
                SymbolKind::TypeAlias,
                r"^type\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)\s+(?!struct\b|interface\b)",
            ),
            (
                SymbolKind::Constant,
                r"^(?:const|var)\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)\b",
            ),
        ],
        _ => Vec::new(),
    };

    specs
        .into_iter()
        .filter_map(|(kind, pattern)| {
            Regex::new(pattern)
                .ok()
                .map(|regex| SymbolPattern { kind, regex })
        })
        .collect()
}

fn extract_imports(file_path: &str, language: &str, lines: &[&str]) -> Vec<ImportRef> {
    let mut out = Vec::new();
    match language {
        "rust" => {
            let regex = Regex::new(r"^\s*(?:pub\s+)?use\s+([^;]+);").expect("rust import regex");
            for (idx, line) in lines.iter().enumerate() {
                if let Some(cap) = regex.captures(line) {
                    out.push(import(file_path, &cap[1], idx + 1));
                }
            }
        }
        "typescript" | "javascript" => {
            let from = Regex::new(
                r#"^\s*(?:import|export)\s+(?:type\s+)?(?:[^'\"]+\s+from\s+)?['\"]([^'\"]+)['\"]"#,
            )
            .expect("ts import regex");
            for (idx, line) in lines.iter().enumerate() {
                if let Some(cap) = from.captures(line) {
                    out.push(import(file_path, &cap[1], idx + 1));
                }
            }
        }
        "swift" | "kotlin" => {
            let regex =
                Regex::new(r"^\s*import\s+([A-Za-z_][A-Za-z0-9_.]*)").expect("import regex");
            for (idx, line) in lines.iter().enumerate() {
                if let Some(cap) = regex.captures(line) {
                    out.push(import(file_path, &cap[1], idx + 1));
                }
            }
        }
        "python" => {
            let plain =
                Regex::new(r"^\s*import\s+([A-Za-z_][A-Za-z0-9_.]*)").expect("python import regex");
            let from = Regex::new(r"^\s*from\s+([A-Za-z_][A-Za-z0-9_.]*)\s+import\s+")
                .expect("python from regex");
            for (idx, line) in lines.iter().enumerate() {
                if let Some(cap) = from.captures(line).or_else(|| plain.captures(line)) {
                    out.push(import(file_path, &cap[1], idx + 1));
                }
            }
        }
        "go" => {
            let quoted = Regex::new(r#"^\s*(?:[A-Za-z_][A-Za-z0-9_]*\s+)?\"([^\"]+)\""#)
                .expect("go import regex");
            let single = Regex::new(r#"^import\s+(?:[A-Za-z_][A-Za-z0-9_]*\s+)?\"([^\"]+)\""#)
                .expect("go single import regex");
            let mut in_block = false;
            for (idx, line) in lines.iter().enumerate() {
                let trimmed = line.trim_start();
                if trimmed.starts_with("import (") {
                    in_block = true;
                    continue;
                }
                if in_block && trimmed.starts_with(')') {
                    in_block = false;
                    continue;
                }
                if in_block {
                    if let Some(cap) = quoted.captures(line) {
                        out.push(import(file_path, &cap[1], idx + 1));
                    }
                } else if let Some(cap) = single.captures(line) {
                    out.push(import(file_path, &cap[1], idx + 1));
                }
            }
        }
        _ => {}
    }
    out
}

fn import(file_path: &str, raw: &str, line: usize) -> ImportRef {
    ImportRef {
        file_path: file_path.to_string(),
        raw_import: raw.trim().to_string(),
        line,
    }
}

fn is_test_symbol(lines: &[&str], idx: usize, name: &str) -> bool {
    let lower_name = name.to_lowercase();
    if lower_name.starts_with("test") || lower_name.ends_with("test") {
        return true;
    }
    let start = idx.saturating_sub(3);
    lines[start..idx].iter().any(|line| {
        let trimmed = line.trim();
        trimmed == "#[test]"
            || trimmed.starts_with("#[tokio::test")
            || trimmed.starts_with("@Test")
            || trimmed.starts_with("test(")
    })
}

fn is_exported(language: &str, line: &str, name: &str) -> bool {
    let trimmed = line.trim_start();
    match language {
        "rust" => trimmed.starts_with("pub"),
        "typescript" | "javascript" => {
            trimmed.starts_with("export") || name.chars().next().is_some_and(char::is_uppercase)
        }
        "swift" => trimmed.starts_with("public") || trimmed.starts_with("open"),
        "kotlin" => !trimmed.starts_with("private") && !trimmed.starts_with("internal"),
        "python" => !name.starts_with('_'),
        "go" => name.chars().next().is_some_and(char::is_uppercase),
        _ => false,
    }
}

fn qualified_name(file_path: &str, name: &str) -> String {
    let stem = file_path
        .trim_end_matches(".rs")
        .trim_end_matches(".ts")
        .trim_end_matches(".tsx")
        .trim_end_matches(".js")
        .trim_end_matches(".jsx")
        .trim_end_matches(".swift")
        .trim_end_matches(".kt")
        .trim_end_matches(".kts")
        .trim_end_matches(".py")
        .trim_end_matches(".go")
        .replace(['/', '\\'], "::");
    format!("{stem}::{name}")
}

fn extract_signature(lines: &[&str], start_idx: usize, language: &str) -> String {
    let mut parts = Vec::new();
    for line in lines.iter().skip(start_idx).take(6) {
        let trimmed = line.trim();
        parts.push(trimmed);
        let complete = if language == "python" {
            trimmed.ends_with(':')
        } else {
            trimmed.contains('{') || trimmed.ends_with(';')
        };
        if complete {
            break;
        }
    }
    parts
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_docstring(lines: &[&str], start_idx: usize) -> Option<String> {
    let mut docs = Vec::new();
    let mut idx = start_idx;
    while idx > 0 && docs.len() < 8 {
        idx -= 1;
        let trimmed = lines[idx].trim();
        if trimmed.is_empty() {
            if docs.is_empty() {
                continue;
            }
            break;
        }
        if trimmed.starts_with("///") || trimmed.starts_with("//!") || trimmed.starts_with('#') {
            docs.push(
                trimmed
                    .trim_start_matches(['/', '!', '#'])
                    .trim()
                    .to_string(),
            );
            continue;
        }
        if trimmed.starts_with("//") || trimmed.starts_with('*') || trimmed.starts_with("/**") {
            docs.push(trimmed.trim_start_matches(['/', '*']).trim().to_string());
            continue;
        }
        break;
    }
    docs.reverse();
    if docs.is_empty() {
        None
    } else {
        Some(docs.join("\n"))
    }
}

fn brace_end_line(lines: &[&str], start_idx: usize) -> usize {
    let mut depth = 0i32;
    let mut seen_open = false;
    for (offset, line) in lines.iter().enumerate().skip(start_idx) {
        let mut in_string: Option<char> = None;
        let mut escaped = false;
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && in_string.is_some() {
                escaped = true;
                continue;
            }
            if let Some(quote) = in_string {
                if ch == quote {
                    in_string = None;
                }
                continue;
            }
            if matches!(ch, '"' | '\'' | '`') {
                in_string = Some(ch);
                continue;
            }
            if ch == '/' && chars.peek() == Some(&'/') {
                break;
            }
            match ch {
                '{' => {
                    depth += 1;
                    seen_open = true;
                }
                '}' => {
                    depth -= 1;
                    if seen_open && depth <= 0 {
                        return offset + 1;
                    }
                }
                _ => {}
            }
        }
        if !seen_open && line.trim_end().ends_with(';') {
            return offset + 1;
        }
        if !seen_open && offset >= start_idx + 8 {
            return start_idx + 1;
        }
    }
    if seen_open {
        lines.len().max(start_idx + 1)
    } else {
        start_idx + 1
    }
}

fn python_end_line(lines: &[&str], start_idx: usize) -> usize {
    let start_line = lines.get(start_idx).copied().unwrap_or_default();
    let base_indent = indentation(start_line);
    let mut end = start_idx + 1;
    for (idx, line) in lines.iter().enumerate().skip(start_idx + 1) {
        if line.trim().is_empty() {
            end = idx + 1;
            continue;
        }
        if indentation(line) <= base_indent {
            break;
        }
        end = idx + 1;
    }
    end.max(start_idx + 1)
}

fn indentation(line: &str) -> usize {
    line.chars().take_while(|ch| *ch == ' ').count()
        + line.chars().take_while(|ch| *ch == '\t').count() * 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_rust_symbols_imports_public_flags_and_spans() {
        let source = r#"use crate::util::helper;

/// documented
pub fn alpha(value: u32) -> u32 {
    value + 1
}

struct Hidden {
    field: u32,
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_alpha() {
        assert_eq!(alpha(1), 2);
    }
}
"#;
        let result = SymbolExtractor::new().extract("src/lib.rs", "rust", source);
        assert_eq!(result.imports[0].raw_import, "crate::util::helper");
        let alpha = result.symbols.iter().find(|s| s.name == "alpha").unwrap();
        assert!(alpha.exported);
        assert_eq!(alpha.start_line, 4);
        assert_eq!(alpha.end_line, 6);
        assert_eq!(alpha.docstring.as_deref(), Some("documented"));
        assert!(result
            .symbols
            .iter()
            .any(|s| s.symbol_kind == SymbolKind::Test));
    }

    #[test]
    fn extracts_multi_language_baseline_symbols() {
        let extractor = SymbolExtractor::new();
        let ts = extractor.extract("src/app.ts", "typescript", "import {x} from './x';\nexport function run() {\n return 1;\n}\nexport const App = () => <div/>;\n");
        assert!(ts.symbols.iter().any(|s| s.name == "run"));
        assert!(ts
            .symbols
            .iter()
            .any(|s| s.symbol_kind == SymbolKind::Component && s.name == "App"));
        assert_eq!(ts.imports[0].raw_import, "./x");

        let py = extractor.extract("pkg/mod.py", "python", "from pkg import base\nclass Service:\n    def run(self):\n        return 1\n\ndef helper():\n    return 2\n");
        assert!(py.symbols.iter().any(|s| s.name == "Service"));
        let helper = py.symbols.iter().find(|s| s.name == "helper").unwrap();
        assert_eq!(helper.end_line, 7);

        let go = extractor.extract("cmd/main.go", "go", "package main\nimport \"fmt\"\ntype Server struct{}\nfunc (s *Server) Start() {\n fmt.Println()\n}\n");
        let start = go.symbols.iter().find(|s| s.name == "Start").unwrap();
        assert!(start.qualified_name.contains("Server.Start"));
        assert!(start.exported);

        let kt = extractor.extract(
            "app/Main.kt",
            "kotlin",
            "import com.example.Repo\ndata class User(val id: String)\nfun loadUser() {\n}\n",
        );
        assert!(kt.symbols.iter().any(|s| s.name == "User"));
        assert!(kt.symbols.iter().any(|s| s.name == "loadUser"));

        let swift = extractor.extract(
            "Features/App.swift",
            "swift",
            "import Foundation\npublic struct AppState {\n public func load() {\n }\n}\n",
        );
        assert!(swift.symbols.iter().any(|s| s.name == "AppState"));
    }
}

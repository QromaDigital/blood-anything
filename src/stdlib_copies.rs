//! Hand-written copies of standard-library routines: where the original calls a routine such as
//! `path.extname` and the port splits on the last `.` by hand, the copy usually differs on the
//! routine's edge cases (`..png`, `.bashrc`). Each routine is a row of [`ROUTINES`]: a pattern for
//! the original's call, one for the port's hand-written version, and the inputs where they part.
//! Both have to be found in the unit, so the list stays precise; add a row to extend it.

use crate::walk::Canonical as _;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::bridge::Manifest;
use crate::gate::Check;
use crate::lang::Lang;

pub struct Routine {
    /// What the routine does, as a finding names it.
    pub what: &'static str,
    /// The original's call, in any of the languages the tool reads.
    pub original: &'static str,
    /// A hand-written version in the port's Rust.
    pub port: &'static str,
    /// Inputs where a hand-written version and the routine usually differ.
    pub edges: &'static str,
}

pub const ROUTINES: &[Routine] = &[
    Routine {
        what: "file extension split",
        original: r"\b(?:path\.extname|os\.path\.splitext|File\.extname|filepath\.Ext|path\.Ext|Path\.GetExtension|pathinfo)\s*\(",
        port: r#"\.(?:rsplit_once|rfind|rsplitn|rsplit)\(\s*(?:2\s*,\s*)?(?:'\.'|"\.")|\.split\(\s*(?:'\.'|"\.")\s*\)\.(?:last|next_back)\(\)"#,
        edges: r#""..png", ".bashrc", "a.b/c", "file.", "archive.tar.gz""#,
    },
    Routine {
        what: "file basename split",
        original: r"\bbasename\s*\(|\b(?:filepath|path)\.Base\(|\bPath\.GetFileName\(",
        port: r#"\.(?:rsplit_once|rfind|rsplitn|rsplit)\(\s*(?:2\s*,\s*)?(?:'/'|"/")|\.split\(\s*(?:'/'|"/")\s*\)\.(?:last|next_back)\(\)"#,
        edges: r#""dir/", "/", "", "a//b", "C:\\x""#,
    },
    Routine {
        what: "path join",
        original: r"\b(?:path\.join|os\.path\.join|File\.join|filepath\.Join|path\.Join|Path\.Combine|Paths\.get)\s*\(",
        port: r#"format!\(\s*"[^"]*\{[^"{}]*\}/\{[^"{}]*\}|\.join\(\s*"/"\s*\)|\.push_str\(\s*"/"\s*\)|\.push\(\s*'/'\s*\)"#,
        edges: r#"("a/", "b"), ("a", "/b"), ("", "b"), ("a", "..")"#,
    },
    Routine {
        what: "whitespace trim",
        original: r"\.trim\(\)|\.strip\(\)|\.strip(?:[^\w(?!]|$)|\bstrings\.TrimSpace\(|\.Trim\(\)|\btrim\(\s*\$",
        port: r"trim(?:_start|_end)?_matches\(\s*(?:&?\[[^\]]*(?:' '|'\\[tnr]')|' '|'\\[tnr]'|\|[^|]*\|[^)]*(?:' '|'\\[tnr]'|is_(?:ascii_)?whitespace))",
        edges: r#""\u{a0}x" (no-break space), "\u{feff}x" (BOM), "\u{2028}x", "\r\n\tx\u{b}""#,
    },
    Routine {
        what: "case-insensitive compare",
        original: r"\bstrings\.EqualFold\(|\bcasecmp\??\s*\(|\bequalsIgnoreCase\(|\bstrn?casecmp\(|\b(?:Ordinal|InvariantCulture|CurrentCulture)IgnoreCase\b|\bignoreCase\s*=\s*true|\.casefold\(\)",
        port: r"to_(?:ascii_)?(?:lower|upper)case\(\)\s*==|==\s*[\w.&*()]*\.to_(?:ascii_)?(?:lower|upper)case\(\)",
        edges: r#""ß" and "SS", "İ" and "i", "K" (Kelvin sign) and "k", "ﬀ" and "FF""#,
    },
    Routine {
        what: "URL encoding",
        original: r"\b(?:encodeURIComponent|encodeURI|quote_plus|quote|urlencode|rawurlencode|CGI\.escape|URI\.encode_www_form_component|ERB::Util\.url_encode|URLEncoder\.encode|url\.QueryEscape|url\.PathEscape|Uri\.EscapeDataString|WebUtility\.UrlEncode)\s*\(",
        port: r"%\{[^}]*:0?2[xX]\}",
        edges: r#"" " (%20 or +), "~", "!*'()", "é" (two UTF-8 bytes), "/""#,
    },
    Routine {
        what: "integer parsing with a radix",
        original: r"\bparseInt\s*\([^,()]*,|\bint\s*\([^,()]*,\s*\w+\s*\)|\.to_i\(\s*\d+\s*\)|\bInteger\s*\([^,()]*,\s*\d+|\bstrconv\.Parse(?:Int|Uint)\(|\b(?:Integer\.parseInt|Long\.parseLong|Integer\.valueOf)\s*\([^,()]*,|\bstrtou?ll?\s*\(|\bConvert\.ToU?Int(?:16|32|64)\s*\([^,()]*,|\b(?:hexdec|bindec|octdec)\s*\(|\bintval\s*\([^,()]*,|\.to(?:Int|Long)\(\s*\d+\s*\)",
        port: r"\.to_digit\(",
        edges: r#"" 12", "12px", "0x1f" (radix 16), "+5", "-0", "", "1_000""#,
    },
];

static COMPILED: LazyLock<Vec<(Regex, Regex)>> = LazyLock::new(|| {
    ROUTINES
        .iter()
        .map(|r| {
            (
                Regex::new(r.original).expect("a ROUTINES original pattern"),
                Regex::new(r.port).expect("a ROUTINES port pattern"),
            )
        })
        .collect()
});

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub what: &'static str,
    /// `file:line` in the port, relative to the crate.
    pub port_at: String,
    /// The hand-written code.
    pub port_code: String,
    /// `file:line` of the original's first call, relative to the repository.
    pub original_at: String,
    /// The call.
    pub original_call: String,
    pub edges: &'static str,
}

impl Finding {
    pub fn line(&self) -> String {
        format!(
            "{}: hand-written {} (`{}`) where the original calls `{}` ({}); the routine's edge \
             cases decide what the port must return, so record cases such as {} or follow its \
             rules exactly",
            self.port_at,
            self.what,
            self.port_code,
            self.original_call,
            self.original_at,
            self.edges
        )
    }
}

fn is_comment(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("//") || t.starts_with('#') || t.starts_with('*') || t.starts_with("/*")
}

fn relative(path: &Path, base: &Path) -> String {
    let real = |p: &Path| p.canonical().unwrap_or_else(|_| p.to_path_buf());
    let (real_path, real_base) = (real(path), real(base));
    path.strip_prefix(base)
        .or_else(|_| real_path.strip_prefix(&real_base))
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Local names imported from standard-library modules, mapped to their original names.
fn imported_stdlib_names(source: &str) -> std::collections::HashMap<String, String> {
    let source = source
        .lines()
        .filter(|line| !is_comment(line))
        .collect::<Vec<_>>()
        .join("\n");
    let mut names = std::collections::HashMap::new();
    let Ok(ts_import) = Regex::new(r#"(?s)\bimport\s*\{([^}]*)\}\s*from\s*['"](?:node:)?path['"]"#)
    else {
        return names;
    };
    let Ok(python_import) =
        Regex::new(r"(?m)^\s*from\s+(os\.path|urllib\.parse)\s+import\s+(\([^)]*\)|[^\n]+)")
    else {
        return names;
    };

    for captures in ts_import.captures_iter(&source) {
        if let Some(imports) = captures.get(1) {
            for item in imports.as_str().split(',') {
                let mut parts = item.split_whitespace();
                let Some(original) = parts.next() else {
                    continue;
                };
                let local = match (parts.next(), parts.next()) {
                    (Some("as"), Some(alias)) => alias,
                    (None, None) => original,
                    _ => continue,
                };
                if !original.is_empty() && !local.is_empty() {
                    names.insert(format!("path:{local}"), original.to_string());
                }
            }
        }
    }

    for captures in python_import.captures_iter(&source) {
        if let (Some(module), Some(imports)) = (captures.get(1), captures.get(2)) {
            let imports = imports
                .as_str()
                .lines()
                .map(|line| line.split('#').next().unwrap_or(""))
                .collect::<Vec<_>>()
                .join("\n");
            let imports = imports.trim().trim_start_matches('(').trim_end_matches(')');
            for item in imports.split(',') {
                let mut parts = item.split_whitespace();
                let Some(original) = parts.next() else {
                    continue;
                };
                let local = match (parts.next(), parts.next()) {
                    (Some("as"), Some(alias)) => alias,
                    (None, None) => original,
                    _ => continue,
                };
                if !original.is_empty() && !local.is_empty() {
                    names.insert(format!("{}:{local}", module.as_str()), original.to_string());
                }
            }
        }
    }
    names
}

/// A bare call is accepted only when its identifier was imported from its owning module.
fn imported_original_call(
    index: usize,
    names: &std::collections::HashMap<String, String>,
    line: &str,
) -> Option<String> {
    let allowed: &[(&str, &[&str])] = match index {
        0 => &[("path", &["extname"]), ("os.path", &["splitext"])],
        1 => &[("path", &["basename"]), ("os.path", &["basename"])],
        2 => &[("path", &["join"]), ("os.path", &["join"])],
        5 => &[("urllib.parse", &["quote", "quote_plus"])],
        _ => &[],
    };

    for (key, original) in names {
        let Some((module, local)) = key.split_once(':') else {
            continue;
        };
        if !allowed.iter().any(|(allowed_module, functions)| {
            *allowed_module == module && functions.contains(&original.as_str())
        }) {
            continue;
        }

        for (start, _) in line.match_indices(local) {
            let before = line[..start].chars().next_back();
            if before.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.') {
                continue;
            }
            let end = start + local.len();
            if line[end..].trim_start().starts_with('(') {
                return Some(original.clone());
            }
        }
    }
    None
}

// Ruby percent literals and regexes can contain both comments-as-text and live interpolation.
fn original_code(lang: Lang, raw: &str) -> String {
    if lang == Lang::Ruby
        && let Some(tree) = crate::lang::syntax::parse(&tree_sitter_ruby::LANGUAGE.into(), raw)
    {
        let mut code = raw.as_bytes().to_vec();
        crate::lang::syntax::walk(tree.root_node(), |node| {
            if matches!(
                node.kind(),
                "string_content" | "comment" | "heredoc_content"
            ) {
                for byte in &mut code[node.byte_range()] {
                    if !matches!(*byte, b'\n' | b'\r') {
                        *byte = b' ';
                    }
                }
            }
        });
        return String::from_utf8(code).expect("tree-sitter spans end at character boundaries");
    }
    crate::lang::effects::blank(lang, raw)
}

fn component_code(path: &str, text: &str) -> String {
    if path.ends_with(".astro") {
        let mut lines = text.split_inclusive('\n');
        if lines.next().is_some_and(|l| l.trim() == "---") {
            let start = text.find('\n').map_or(text.len(), |i| i + 1);
            let mut end = start;
            for line in lines {
                if line.trim() == "---" {
                    return format!(
                        "\n{}{}",
                        &text[start..end],
                        crate::ts::script_of(path, &text[end..])
                    );
                }
                end += line.len();
            }
        }
    }
    crate::ts::script_of(path, text)
}

/// The first call of each routine in the original's files: its place and text.
fn original_calls(files: &[PathBuf], root: &Path, lang: Lang) -> Vec<Option<(String, String)>> {
    let mut found: Vec<Option<(String, String)>> = vec![None; ROUTINES.len()];
    for file in files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        let path_string = file.to_string_lossy();
        let script = (lang == Lang::Ts).then(|| component_code(path_string.as_ref(), &text));
        let raw = script.as_deref().unwrap_or(&text);
        let imported_names = imported_stdlib_names(raw);
        let code = original_code(lang, raw);
        for (n, ((raw_line, line), original_line)) in
            raw.lines().zip(code.lines()).zip(text.lines()).enumerate()
        {
            if is_comment(original_line) {
                continue;
            }
            for (i, (original, _)) in COMPILED.iter().enumerate() {
                if found[i].is_some() {
                    continue;
                }
                let call = original
                    .find(line)
                    .map(|m| {
                        raw_line
                            .get(m.start()..m.end())
                            .unwrap_or_else(|| m.as_str())
                            .trim_end_matches(['(', ' '])
                            .trim_start_matches('.')
                            .to_string()
                    })
                    .or_else(|| imported_original_call(i, &imported_names, line));
                if let Some(call) = call {
                    found[i] = Some((format!("{}:{}", relative(file, root), n + 1), call));
                }
            }
        }
    }
    found
}

/// Every hand-written copy in `port_files` of a routine the original calls in `original_files`.
pub fn find(
    crate_dir: &Path,
    port_files: &[PathBuf],
    root: &Path,
    original_files: &[PathBuf],
    lang: Lang,
) -> Vec<Finding> {
    let calls = original_calls(original_files, root, lang);
    if calls.iter().all(Option::is_none) {
        return Vec::new();
    }
    let mut findings = Vec::new();
    for file in port_files {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        for (n, line) in text.lines().enumerate().filter(|(_, l)| !is_comment(l)) {
            for (i, (_, port)) in COMPILED.iter().enumerate() {
                let (Some((original_at, original_call)), Some(m)) = (&calls[i], port.find(line))
                else {
                    continue;
                };
                findings.push(Finding {
                    what: ROUTINES[i].what,
                    port_at: format!("{}:{}", relative(file, crate_dir), n + 1),
                    port_code: m.as_str().trim().trim_start_matches('.').to_string(),
                    original_at: original_at.clone(),
                    original_call: original_call.clone(),
                    edges: ROUTINES[i].edges,
                });
            }
        }
    }
    findings
}

/// What `gate` does with the findings: a failed `stdlib copies` check when `gate-settings.json`
/// sets `block_stdlib_copies`, otherwise one note each.
pub fn check(
    crate_dir: &Path,
    manifest: &Manifest,
    port_files: &[PathBuf],
    original_files: &[PathBuf],
    notes: &mut Vec<String>,
) -> Option<Check> {
    let findings = find(
        crate_dir,
        port_files,
        &manifest.root,
        original_files,
        manifest.language,
    );
    if findings.is_empty() {
        return None;
    }
    let block = crate::gate_settings::Settings::load(crate_dir)
        .ok()
        .flatten()
        .is_some_and(|s| s.block_stdlib_copies);
    if !block {
        notes.extend(findings.iter().map(Finding::line));
        return None;
    }
    Some(
        Check::new(
            "stdlib copies",
            false,
            findings
                .iter()
                .map(Finding::line)
                .collect::<Vec<_>>()
                .join("\n"),
        )
        .with_fix(Some(
            "make each copy follow the routine's rules and record cases for its edge inputs".into(),
        ))
        .with_owner_options(Some(format!(
            "`block_stdlib_copies: false` in {} lists them as notes instead",
            crate::gate_settings::FILE
        ))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hits(original: &str, port: &str) -> Vec<&'static str> {
        hits_in(Lang::Ts, original, port)
    }

    fn hits_in(lang: Lang, original: &str, port: &str) -> Vec<&'static str> {
        findings_in(lang, original, port)
            .into_iter()
            .map(|f| f.what)
            .collect()
    }

    fn findings_in(lang: Lang, original: &str, port: &str) -> Vec<Finding> {
        findings_in_file(lang, "orig.src", original, port)
    }

    fn findings_in_file(
        lang: Lang,
        original_file: &str,
        original: &str,
        port: &str,
    ) -> Vec<Finding> {
        let dir = std::env::temp_dir().join(format!(
            "blood-anything-stdlib-copies-{}-{}",
            std::process::id(),
            std::thread::current()
                .name()
                .unwrap_or("t")
                .replace("::", "-")
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(dir.join(original_file), original).unwrap();
        std::fs::write(dir.join("src/port.rs"), port).unwrap();
        let found = find(
            &dir,
            &[dir.join("src/port.rs")],
            &dir,
            &[dir.join(original_file)],
            lang,
        );
        let _ = std::fs::remove_dir_all(&dir);
        found
    }

    #[test]
    fn every_routine_is_found_where_the_original_calls_it_and_the_port_writes_it() {
        let pairs = [
            (
                Lang::Ts,
                "const ext = path.extname(name)",
                "let ext = name.rsplit_once('.').map(|(_, e)| e);",
                "file extension split",
            ),
            (
                Lang::Python,
                "stem, ext = os.path.splitext(name)",
                "let dot = name.rfind(\".\");",
                "file extension split",
            ),
            (
                Lang::Ruby,
                "base = File.basename(path)",
                "let base = path.split('/').last().unwrap_or(\"\");",
                "file basename split",
            ),
            (
                Lang::Go,
                "return filepath.Join(dir, name)",
                "format!(\"{dir}/{name}\")",
                "path join",
            ),
            (
                Lang::Python,
                "name = s.strip",
                "s.trim_matches(&[' ', '\\t'][..])",
                "whitespace trim",
            ),
            (
                Lang::Ts,
                "return s.trim()",
                "s.trim_start_matches(|c: char| c == ' ' || c == '\\n')",
                "whitespace trim",
            ),
            (
                Lang::Go,
                "if strings.EqualFold(a, b) {",
                "if a.to_lowercase() == b.to_lowercase() {",
                "case-insensitive compare",
            ),
            (
                Lang::Ts,
                "return encodeURIComponent(s)",
                "out.push_str(&format!(\"%{:02X}\", b));",
                "URL encoding",
            ),
            (
                Lang::Python,
                "n = int(text, 16)",
                "let d = c.to_digit(16)?;",
                "integer parsing with a radix",
            ),
        ];
        for (lang, original, port, what) in pairs {
            assert_eq!(hits_in(lang, original, port), [what], "{original} / {port}");
        }
    }

    #[test]
    fn named_typescript_path_imports_are_detected() {
        for (original, port, expected) in [
            (
                "import { extname } from 'node:path';\nconst ext = extname(name)",
                "name.rfind('.')",
                "file extension split",
            ),
            (
                "import { join } from 'path';\nconst full = join(dir, name)",
                "format!(\"{dir}/{name}\")",
                "path join",
            ),
            (
                "import { basename } from 'node:path';\nconst base = basename(name)",
                "name.split('/').last()",
                "file basename split",
            ),
        ] {
            assert_eq!(hits_in(Lang::Ts, original, port), [expected], "{original}");
        }
    }

    #[test]
    fn named_python_path_imports_are_detected() {
        for (original, port, expected) in [
            (
                "from os.path import splitext\nstem, ext = splitext(name)",
                "name.rfind('.')",
                "file extension split",
            ),
            (
                "from os.path import basename\nbase = basename(name)",
                "name.split('/').last()",
                "file basename split",
            ),
            (
                "from os.path import join\nfull = join(directory, name)",
                "format!(\"{dir}/{name}\")",
                "path join",
            ),
        ] {
            assert_eq!(
                hits_in(Lang::Python, original, port),
                [expected],
                "{original}"
            );
        }
    }

    #[test]
    fn named_python_url_quote_import_is_detected() {
        assert_eq!(
            hits_in(
                Lang::Python,
                "from urllib.parse import quote\nencoded = quote(value)",
                "format!(\"%{value:02x}\")",
            ),
            ["URL encoding"]
        );
    }

    #[test]
    fn aliased_typescript_named_imports_are_detected() {
        assert_eq!(
            hits(
                "import { extname as extension } from 'node:path';\nconst ext = extension(name)",
                "name.rfind('.')",
            ),
            ["file extension split"]
        );
    }

    #[test]
    fn aliased_and_multiline_python_imports_are_detected() {
        assert_eq!(
            hits_in(
                Lang::Python,
                "from os.path import (\n    splitext as split_ext,\n)\nstem, ext = split_ext(name)",
                "name.rfind('.')",
            ),
            ["file extension split"]
        );
        assert_eq!(
            hits_in(
                Lang::Python,
                "from urllib.parse import (\n    quote as url_quote,\n)\nencoded = url_quote(value)",
                "format!(\"%{value:02x}\")",
            ),
            ["URL encoding"]
        );
    }

    #[test]
    fn python_imports_with_trailing_comments_are_detected() {
        assert_eq!(
            hits_in(
                Lang::Python,
                "from os.path import splitext  # noqa: F401\nstem, ext = splitext(name)",
                "name.rfind('.')",
            ),
            ["file extension split"]
        );
        assert_eq!(
            hits_in(
                Lang::Python,
                "from urllib.parse import (\n    quote as url_quote,  # noqa: F401\n)\nencoded = url_quote(value)",
                "format!(\"%{value:02x}\")",
            ),
            ["URL encoding"]
        );
    }

    #[test]
    fn module_prefixed_basename_and_quote_are_still_detected() {
        for (lang, original, port, expected) in [
            (
                Lang::Python,
                "base = os.path.basename(name)",
                "name.split('/').last()",
                "file basename split",
            ),
            (
                Lang::Ts,
                "const base = path.basename(name)",
                "name.split('/').last()",
                "file basename split",
            ),
            (
                Lang::Python,
                "encoded = urllib.parse.quote(value)",
                "format!(\"%{value:02x}\")",
                "URL encoding",
            ),
        ] {
            assert_eq!(hits_in(lang, original, port), [expected], "{original}");
        }
    }

    #[test]
    fn a_bare_join_imported_from_elsewhere_is_not_detected() {
        assert!(
            hits_in(
                Lang::Python,
                "from pathlib import Path\nfull = join(dir, name)",
                "format!(\"{dir}/{name}\")",
            )
            .is_empty()
        );
    }

    #[test]
    fn bare_join_without_a_standard_path_import_is_not_detected() {
        assert!(hits("const full = join(dir, name)", "format!(\"{dir}/{name}\")").is_empty());
        assert!(
            hits(
                "const full = Array.prototype.join.call(parts, '/')",
                "format!(\"{dir}/{name}\")",
            )
            .is_empty()
        );
    }

    #[test]
    fn nothing_is_found_unless_both_sides_are_there() {
        for (lang, original, port) in [
            (
                Lang::Ts,
                "const ext = name.slice(name.lastIndexOf('.'))",
                "name.rsplit_once('.')",
            ),
            (
                Lang::Ts,
                "const ext = path.extname(name)",
                "Path::new(&name).extension()",
            ),
            (Lang::Ts, "// path.extname(name)", "name.rsplit_once('.')"),
            (
                Lang::Ts,
                "const ext = path.extname(name)",
                "// name.rsplit_once('.')",
            ),
            (Lang::Python, "s = s.strip('\"')", "s.trim_matches('\"')"),
            (Lang::Ts, "return s.trim()", "s.trim_matches(|c| c == '\"')"),
            (
                Lang::Python,
                "a.lower() == b.lower()",
                "a.to_lowercase() == b.to_lowercase()",
            ),
            (Lang::Ts, "return parseInt(s)", "c.to_digit(10)"),
        ] {
            assert!(
                hits_in(lang, original, port).is_empty(),
                "{original} / {port}"
            );
        }
    }

    #[test]
    fn routine_names_in_python_and_typescript_strings_are_not_calls() {
        assert!(
            hits_in(
                Lang::Python,
                r#"description = "Use os.path.splitext(name) to extract a file extension""#,
                "name.rsplit_once('.')",
            )
            .is_empty()
        );
        for original in [
            r#"const description = "Use path.extname(name)";"#,
            "const description = `Use path.extname(name)`;",
        ] {
            assert!(
                hits_in(Lang::Ts, original, "name.rsplit_once('.')").is_empty(),
                "{original}"
            );
        }
    }

    #[test]
    fn routine_names_in_trailing_and_multiline_comments_are_not_calls() {
        for original in [
            "x = 1  # os.path.splitext(name)",
            "\"\"\"Use os.path.splitext(name) to get an extension.\nDo not call it here.\"\"\"",
        ] {
            assert!(
                hits_in(Lang::Python, original, "name.rsplit_once('.')").is_empty(),
                "{original}"
            );
        }
        for original in [
            "const x = 1; // path.extname(x)",
            "/* Use path.extname(x) to get an extension.\nDo not call it here. */",
        ] {
            assert!(
                hits_in(Lang::Ts, original, "name.rsplit_once('.')").is_empty(),
                "{original}"
            );
        }
    }

    #[test]
    fn genuine_calls_around_strings_and_comments_keep_their_line_numbers() {
        let found = findings_in(
            Lang::Python,
            r#"description = "Use os.path.splitext(name)"; ext = os.path.splitext(name)"#,
            "name.rsplit_once('.')",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].original_at, "orig.src:1");
        assert_eq!(found[0].original_call, "os.path.splitext");

        let found = findings_in(
            Lang::Ts,
            "// path.extname(fake)\nconst ext = path.extname(name)",
            "name.rsplit_once('.')",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].original_at, "orig.src:2");
        assert_eq!(found[0].original_call, "path.extname");
    }

    #[test]
    fn ruby_interpolation_and_astro_frontmatter_remain_executable() {
        for source in [
            "s = %Q{ext #{File.extname(path)}}",
            "rx = /#/; ext = File.extname(path)",
        ] {
            assert_eq!(
                hits_in(Lang::Ruby, source, "name.rsplit_once('.')"),
                ["file extension split"]
            );
        }
        let found = findings_in_file(
            Lang::Ts,
            "page.astro",
            "---\nconst ext = path.extname(x);\n---\n<p>Hello</p>",
            "name.rsplit_once('.')",
        );
        assert_eq!(found[0].original_at, "page.astro:2");
    }

    #[test]
    fn component_template_text_does_not_hide_script_calls() {
        let found = findings_in_file(
            Lang::Ts,
            "original.vue",
            "Don't<script lang=\"ts\">import * as path from \"node:path\"; export function ext(name: string) { return path.extname(name); }</script>",
            "name.rsplit_once('.')",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].what, "file extension split");
        assert_eq!(found[0].original_at, "original.vue:1");
    }

    #[test]
    fn component_script_leading_block_comment_does_not_hide_a_call() {
        let found = findings_in_file(
            Lang::Ts,
            "original.vue",
            "<script lang=\"ts\">/* c */ const e = path.extname(x)</script>",
            "name.rsplit_once('.')",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].what, "file extension split");
        assert_eq!(found[0].original_at, "original.vue:1");
    }

    #[test]
    fn component_template_only_calls_are_not_found() {
        assert!(
            findings_in_file(
                Lang::Ts,
                "original.vue",
                "<template>path.extname(x)</template>\n<script lang=\"ts\">export const a = 1;</script>",
                "name.rsplit_once('.')",
            )
            .is_empty()
        );
    }

    #[test]
    fn component_template_imports_do_not_apply_to_script_calls() {
        assert!(
            findings_in_file(
                Lang::Ts,
                "original.vue",
                "<template>import { extname as ext } from \"path\"</template>\n\
                 <script lang=\"ts\">function ext(x: string) { return x; } ext(x);</script>",
                "name.rsplit_once('.')",
            )
            .is_empty()
        );
    }

    #[test]
    fn c_preprocessor_lines_are_skipped_but_real_calls_are_found() {
        let port = "a.to_lowercase() == b.to_lowercase()";
        let define = "#define strcasecmp(a, b) _stricmp(a, b)\n\
                      int main(void) { return 0; }";
        assert!(hits_in(Lang::C, define, port).is_empty());

        let with_call = format!("{define}\nint result = strcasecmp(a, b);");
        assert_eq!(
            hits_in(Lang::C, &with_call, port),
            ["case-insensitive compare"]
        );
    }

    #[test]
    fn original_call_preserves_string_literals_from_the_raw_line() {
        for literal in ["ff", "é1"] {
            let original = format!("n = int(\"{literal}\", 16)");
            let found = findings_in(Lang::Python, &original, "c.to_digit(16)");
            assert_eq!(found.len(), 1);
            assert!(
                found[0].original_call.contains(&format!("\"{literal}\"")),
                "{:?}",
                found[0].original_call
            );
        }
    }

    #[test]
    fn imported_alias_calls_are_found_but_alias_names_in_strings_are_not() {
        let python = "from os.path import splitext as sx\nstem, ext = sx(p)";
        let found = findings_in(Lang::Python, python, "name.rsplit_once('.')");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].original_at, "orig.src:2");
        assert_eq!(found[0].original_call, "splitext");
        assert!(
            hits_in(
                Lang::Python,
                "from os.path import splitext as sx\ndescription = 'Call sx(p)'",
                "name.rsplit_once('.')",
            )
            .is_empty()
        );

        let typescript = "import { extname as ext } from \"path\";\nconst suffix = ext(p)";
        let found = findings_in(Lang::Ts, typescript, "name.rsplit_once('.')");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].original_at, "orig.src:2");
        assert_eq!(found[0].original_call, "extname");
        assert!(
            hits_in(
                Lang::Ts,
                "import { extname as ext } from \"path\";\nconst description = 'Call ext(p)';",
                "name.rsplit_once('.')",
            )
            .is_empty()
        );
    }

    #[test]
    fn python_f_string_interpolation_remains_a_call() {
        let found = findings_in(
            Lang::Python,
            r#"suffix = f"{os.path.splitext(p)[1]}""#,
            "name.rsplit_once('.')",
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].original_at, "orig.src:1");
        assert_eq!(found[0].original_call, "os.path.splitext");
    }

    #[test]
    fn adversarial_original_syntax_uses_the_existing_language_blanker() {
        let negative = [
            (Lang::Python, r#"help = r"Use os.path.splitext(name)""#),
            (
                Lang::Python,
                r#"help = "quoted \"os.path.splitext(name)\" text""#,
            ),
            (Lang::Go, "help := `Use filepath.Ext(name)`"),
            (Lang::Php, "$x = 1; # pathinfo($name)\r\n$y = 2;"),
            (Lang::Ts, r#"const matcher = /path\.extname\(/;"#),
            (Lang::Ts, "const x = 1; // path.extname(x)\r\nconst y = 2;"),
            (Lang::Ts, "const help = 'path.extname(x)';"),
        ];
        for (lang, original) in negative {
            assert!(
                hits_in(lang, original, "name.rsplit_once('.')").is_empty(),
                "{lang:?}: {original:?}"
            );
        }

        assert_eq!(
            hits_in(
                Lang::Php,
                "#[Route('/file')]\n$extension = pathinfo($name);",
                "name.rsplit_once('.')",
            ),
            ["file extension split"]
        );
        assert_eq!(
            hits_in(
                Lang::Ruby,
                r##"description = "extension: #{File.extname(path)}""##,
                "name.rsplit_once('.')",
            ),
            ["file extension split"]
        );
        assert!(
            hits_in(
                Lang::Ts,
                "const help = `path.extname(x)`;",
                "name.rsplit_once('.')",
            )
            .is_empty()
        );
    }

    #[test]
    fn every_pattern_compiles() {
        assert_eq!(COMPILED.len(), ROUTINES.len());
    }

    #[test]
    fn findings_are_notes_unless_the_crate_blocks_them() {
        let root =
            std::env::temp_dir().join(format!("blood-anything-stdlib-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("names.py"),
            "import os\n\n\ndef ext(name: str) -> str:\n    return os.path.splitext(name)[1]\n",
        )
        .unwrap();
        let crate_dir = root.join("blood/names-blood");
        crate::bridge::bridge(&crate::bridge::Options {
            root: &root,
            unit: "names.py",
            kind: None,
            out: Some(crate_dir.clone()),
            name: Some("names-blood".into()),
            force: false,
            keep: Vec::new(),
            lang: None,
            batch: Vec::new(),
            as_json: Vec::new(),
            allocator: Default::default(),
        })
        .unwrap();
        std::fs::write(
            crate_dir.join("src/port.rs"),
            "pub fn ext(name: String) -> Result<String, String> {\n    \
             Ok(name.rfind('.').map(|i| name[i..].to_string()).unwrap_or_default())\n}\n",
        )
        .unwrap();
        let manifest = Manifest::load(&crate_dir).unwrap();
        let ports = [crate_dir.join("src/port.rs")];
        let originals = [root.join("names.py")];
        let mut notes = Vec::new();
        assert!(check(&crate_dir, &manifest, &ports, &originals, &mut notes).is_none());
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].starts_with(
                "src/port.rs:2: hand-written file extension split (`rfind('.'`) where the \
                 original calls `os.path.splitext` (names.py:5)"
            ),
            "{}",
            notes[0]
        );
        std::fs::write(
            crate_dir.join(crate::gate_settings::FILE),
            r#"{ "block_stdlib_copies": true }"#,
        )
        .unwrap();
        let mut notes = Vec::new();
        let blocked = check(&crate_dir, &manifest, &ports, &originals, &mut notes).unwrap();
        assert!(!blocked.passed);
        assert!(notes.is_empty());
        assert!(blocked.detail.contains("\"..png\""), "{}", blocked.detail);
        let _ = std::fs::remove_dir_all(root);
    }
}

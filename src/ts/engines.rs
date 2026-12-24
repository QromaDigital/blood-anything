use std::path::Path;

use crate::node_engines;

const TOOL_VERSIONS_SOURCE: &str = "`.tool-versions`";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub source: String,
    pub range: String,
}

pub fn wanted(root: &Path) -> Vec<Wanted> {
    let mut out = Vec::new();
    let mut add = |source: &str, range: &str| {
        let range = range.trim();
        if !range.is_empty() && !is_alias(range) {
            out.push(Wanted {
                source: source.to_string(),
                range: range.to_string(),
            });
        }
    };
    let read = |file: &str| std::fs::read_to_string(root.join(file)).ok();
    if let Some(range) = read("package.json").and_then(|t| node_engines::engines_node(&t)) {
        add("package.json `engines.node`", &range);
    }
    for file in [".nvmrc", ".node-version"] {
        if let Some(line) = read(file).and_then(|t| node_engines::version_file(&t)) {
            add(&format!("`{file}`"), &line);
        }
    }
    for file in ["mise.toml", ".mise.toml"] {
        if let Some(version) = read(file).and_then(|t| node_engines::mise_node(&t)) {
            add(&format!("`{file}` `tools.node`"), &version);
        }
    }
    if let Some(versions) = read(".tool-versions").and_then(|t| node_engines::tool_versions(&t)) {
        add(TOOL_VERSIONS_SOURCE, &versions);
    }
    out
}

fn is_alias(range: &str) -> bool {
    // `lts/* || 22.1.0` holds a version to compare.
    if range.contains("||") {
        return false;
    }
    let lower = range.to_ascii_lowercase();
    lower.starts_with("lts")
        || matches!(
            lower.as_str(),
            "node" | "stable" | "latest" | "current" | "system" | "iojs"
        )
}

pub fn mismatches(root: &Path, running: &str) -> Vec<String> {
    if node_engines::parse_version(running).is_none() {
        return Vec::new();
    }
    wanted(root)
        .into_iter()
        .filter_map(|w| {
            let satisfies = if w.source == TOOL_VERSIONS_SOURCE {
                node_engines::satisfies_tool_versions(running, &w.range)
            } else {
                node_engines::satisfies(running, &w.range)
            };
            match satisfies {
                Some(true) => None,
                Some(false) => Some(format!(
                    "this machine runs Node {} and {} asks for `{}`: `npm ci` may refuse it, and \
                 `record`, `diff`, `gate` and `bench` would run the original under another Node \
                 than the project's. Switch Node (`nvm use`, `mise use`) before recording",
                    running.trim(),
                    w.source,
                    w.range
                )),
                None => Some(format!(
                    "{} asks for Node `{}`, which this check cannot read: compare it with this \
                 machine's Node {} by hand",
                    w.source,
                    w.range,
                    running.trim()
                )),
            }
        })
        .collect()
}

pub fn check(root: &Path) -> Vec<String> {
    if wanted(root).is_empty() {
        return Vec::new();
    }
    match crate::doctor::probe("node", &["--version"]) {
        Some(running) => mismatches(root, &running),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn respects_tool_versions_fallbacks() {
        let root =
            std::env::temp_dir().join(format!("ra-node-asdf-fallbacks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let versions = root.join(".tool-versions");
        std::fs::write(&versions, "nodejs 22.1.0 24.1.0 # no system fallback\n").unwrap();
        let primary = mismatches(&root, "v22.1.0");
        let fallback = mismatches(&root, "v24.1.0");
        let mismatch = mismatches(&root, "v20.1.0");

        std::fs::write(&versions, "nodejs 22.1.0 system\n").unwrap();
        let system = mismatches(&root, "v20.1.0");
        std::fs::write(root.join(".node-version"), "22.1.0").unwrap();
        let independent = mismatches(&root, "v20.1.0");
        std::fs::remove_dir_all(&root).unwrap();

        assert!(primary.is_empty(), "{primary:?}");
        assert!(fallback.is_empty(), "{fallback:?}");
        assert_eq!(mismatch.len(), 1, "{mismatch:?}");
        assert!(mismatch[0].contains("`22.1.0 || 24.1.0`"), "{mismatch:?}");
        assert!(system.is_empty(), "{system:?}");
        assert_eq!(independent.len(), 1, "{independent:?}");
    }

    #[test]
    fn tool_versions_accepts_a_known_match_with_an_unreadable_fallback() {
        let root =
            std::env::temp_dir().join(format!("ra-node-asdf-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let versions = root.join(".tool-versions");

        for pins in [
            "22.1.0 ref:main",
            "ref:main 22.1.0",
            "22.1.0 latest",
            "lts/* 22.1.0",
        ] {
            std::fs::write(&versions, format!("nodejs {pins}\n")).unwrap();
            let matching = mismatches(&root, "v22.1.0");
            assert!(matching.is_empty(), "{pins}: {matching:?}");
            let unmatched = mismatches(&root, "v20.1.0");
            assert_eq!(unmatched.len(), 1, "{pins}: {unmatched:?}");
            assert!(
                unmatched[0].contains("which this check cannot read"),
                "{pins}: {unmatched:?}"
            );
        }

        for alias in ["latest", "lts/*", "node"] {
            std::fs::write(&versions, format!("nodejs {alias}\n")).unwrap();
            assert!(mismatches(&root, "v22.1.0").is_empty(), "{alias}");
        }
        std::fs::write(&versions, "nodejs ref:main\n").unwrap();
        let unknown_only = mismatches(&root, "v22.1.0");
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(unknown_only.len(), 1, "{unknown_only:?}");
        assert!(
            unknown_only[0].contains("which this check cannot read"),
            "{unknown_only:?}"
        );
    }

    #[test]
    fn reads_tab_separated_ranges_and_every_form_of_mise_table() {
        let root = std::env::temp_dir().join(format!("ra-engines-forms-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let package = root.join("package.json");
        std::fs::write(&package, r#"{"engines":{"node":"20\t-\t24"}}"#).unwrap();
        let inside = mismatches(&root, "v22.23.1");
        let outside = mismatches(&root, "v18.1.0");
        std::fs::remove_file(&package).unwrap();
        let mise: Vec<Vec<String>> = [
            "[tools.node]\nversion = \"18\"\n",
            "[tools]\nnode = [{ version = \"18\" }]\n",
        ]
        .iter()
        .map(|text| {
            std::fs::write(root.join("mise.toml"), text).unwrap();
            mismatches(&root, "v22.23.1")
        })
        .collect();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(inside.is_empty(), "{inside:?}");
        assert_eq!(outside.len(), 1, "{outside:?}");
        for warnings in mise {
            assert_eq!(warnings.len(), 1, "{warnings:?}");
            assert!(warnings[0].contains("asks for `18`"), "{warnings:?}");
        }
    }

    #[test]
    fn reads_every_place_a_version_is_pinned_and_skips_aliases() {
        let root = std::env::temp_dir().join(format!("ra-engines-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("package.json"),
            r#"{"name":"x","engines":{"node":">= 24.16.0"}}"#,
        )
        .unwrap();
        std::fs::write(root.join(".nvmrc"), "# pinned\nv24.16.0\n").unwrap();
        std::fs::write(root.join(".node-version"), "lts/*\n").unwrap();
        std::fs::write(root.join("mise.toml"), "[tools]\nnode = \"24\"\n").unwrap();
        std::fs::write(root.join(".tool-versions"), "python 3.12\nnodejs 22.1.0\n").unwrap();
        let found: Vec<(String, String)> = wanted(&root)
            .into_iter()
            .map(|w| (w.source, w.range))
            .collect();
        let warnings = mismatches(&root, "v22.23.5\n");
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            found,
            [
                ("package.json `engines.node`".into(), ">= 24.16.0".into()),
                ("`.nvmrc`".into(), "v24.16.0".into()),
                ("`mise.toml` `tools.node`".into(), "24".into()),
                ("`.tool-versions`".into(), "22.1.0".into()),
            ]
        );
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert!(
            warnings[0].starts_with(
                "this machine runs Node v22.23.5 and package.json `engines.node` asks for \
                 `>= 24.16.0`"
            ),
            "{}",
            warnings[0]
        );
        assert!(
            warnings[3].contains("`.tool-versions` asks for `22.1.0`"),
            "{}",
            warnings[3]
        );
    }

    #[test]
    fn version_files_saved_with_a_byte_order_mark_are_read() {
        let root = std::env::temp_dir().join(format!("ra-node-wanted-bom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".nvmrc"), "\u{feff}v18.0.0\n").unwrap();
        std::fs::write(root.join(".tool-versions"), "\u{feff}nodejs 20.1.0\n").unwrap();
        std::fs::write(
            root.join("mise.toml"),
            "\u{feff}[tools]\nnode = \"22.0.0\"\n",
        )
        .unwrap();
        let found: Vec<(String, String)> = wanted(&root)
            .into_iter()
            .map(|w| (w.source, w.range))
            .collect();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            found,
            [
                ("`.nvmrc`".into(), "v18.0.0".into()),
                ("`mise.toml` `tools.node`".into(), "22.0.0".into()),
                ("`.tool-versions`".into(), "20.1.0".into()),
            ]
        );
    }
}

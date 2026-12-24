//! The obligations cover the code `analyze` plans (#2789): a private package, a file the plan
//! leaves out, is not listed, and `--package`, `--include` and `--exclude` scope the ledger as they
//! scope the plan. `blood/obligations-source.toml` holds the same three for the commands that read
//! the ledger without options: `obligations --check`, `app lift` and the `app record` summary.

use std::path::{Path, PathBuf};
use std::process::Command;

use blood_anything::obligations::standing::standing;

const CLI: &str = env!("CARGO_BIN_EXE_blood-anything");

const GREET: &str = "export:cli/main.js#greet";
const SAMPLE: &str = "export:research/sample.mjs#sample";
const WORDS: &str = "export:research/sample.mjs#words";

/// The repository of the issue: a published CLI and a private package of data scripts.
struct Repo(PathBuf);

impl Repo {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "blood-anything-obligations-scope-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, text) in [
            (
                "package.json",
                r#"{ "name": "tool", "version": "1.0.0", "bin": { "tool": "cli/main.js" }, "files": ["cli"] }"#,
            ),
            (
                "cli/main.js",
                "#!/usr/bin/env node\nfunction greet(name) { return `hello ${name}`; }\n\
                 console.log(greet(process.argv[2] || \"world\"));\nmodule.exports = { greet };\n",
            ),
            (
                "research/package.json",
                r#"{ "name": "tool-research", "private": true, "type": "module" }"#,
            ),
            (
                "research/sample.mjs",
                "export function sample(list, n) { return list.slice(0, n); }\n\
                 export function words(text) { return text.split(/\\s+/); }\n",
            ),
        ] {
            let full = dir.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, text).unwrap();
        }
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn source(&self, text: &str) {
        std::fs::create_dir_all(self.0.join("blood")).unwrap();
        std::fs::write(self.0.join("blood/obligations-source.toml"), text).unwrap();
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        Command::new(CLI)
            .arg("obligations")
            .arg(&self.0)
            .args(args)
            .output()
            .unwrap()
    }

    fn ids(&self, args: &[&str]) -> Vec<String> {
        let out = self.run(&[&["--json"], args].concat());
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let ledger: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        ledger["obligations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["id"].as_str().unwrap().to_string())
            .collect()
    }

    fn uncovered(&self) -> Vec<String> {
        standing(&self.0)
            .unwrap()
            .blocking
            .uncovered
            .into_iter()
            .map(|u| u.id)
            .collect()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn a_private_package_that_analyze_leaves_out_is_not_listed() {
    let repo = Repo::new("default");
    assert_eq!(repo.ids(&[]), [GREET]);
    assert_eq!(repo.uncovered(), [GREET]);
    let summary = blood_anything::obligations::evidence::after_record(repo.path());
    assert!(
        summary.starts_with("Obligations without a recorded case: 1 of 1"),
        "{summary}"
    );
    let text = String::from_utf8(repo.run(&[]).stdout).unwrap();
    assert!(
        text.contains("Left out: unpublished packages: `tool-research` (1 file)."),
        "{text}"
    );
}

#[test]
fn a_bridge_crate_folder_stands_for_its_repository_as_analyze_reads_it() {
    let repo = Repo::new("crate");
    let crate_dir = repo.path().join("blood/port");
    std::fs::create_dir_all(crate_dir.join("src")).unwrap();
    std::fs::write(
        crate_dir.join("blood-anything.json"),
        r#"{ "schema": "blood-anything/bridge@1", "root": "../..", "unit": "cli/main.js", "language": "ts", "kind": "napi", "crate_name": "port", "exports": [], "classes": [], "js_only": [] }"#,
    )
    .unwrap();
    std::fs::write(crate_dir.join("src/main.rs"), "// the bridged port\n").unwrap();
    let out = Command::new(CLI)
        .arg("obligations")
        .arg(&crate_dir)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ledger: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let ids: Vec<&str> = ledger["obligations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [GREET]);
    let ledger = blood_anything::obligations::ledger(&crate_dir, None).unwrap();
    let ids: Vec<&str> = ledger.obligations.iter().map(|o| o.id.as_str()).collect();
    assert_eq!(ids, [GREET]);
}

#[test]
fn package_include_and_exclude_scope_the_ledger_as_they_scope_the_plan() {
    let repo = Repo::new("options");
    assert_eq!(repo.ids(&["--package", "tool-research"]), [SAMPLE, WORDS]);
    assert_eq!(repo.ids(&["--package", "research"]), [SAMPLE, WORDS]);
    assert_eq!(repo.ids(&["--include", "**"]), [GREET, SAMPLE, WORDS]);
    assert_eq!(
        repo.ids(&["--include", "**", "--exclude", "research/"]),
        [GREET]
    );
    assert_eq!(repo.ids(&["--exclude", "research/sample.mjs"]), [GREET]);

    let unknown = repo.run(&["--package", "nope"]);
    assert!(!unknown.status.success());
    let stderr = String::from_utf8_lossy(&unknown.stderr);
    assert!(stderr.contains("no package `nope`"), "{stderr}");
}

#[test]
fn the_source_file_scopes_the_check_lift_and_record_summary() {
    let repo = Repo::new("source");
    repo.source("include = [\"**\"]\nexclude = [\"cli/\"]\n");
    assert_eq!(repo.ids(&[]), [SAMPLE, WORDS]);
    assert_eq!(repo.uncovered(), [SAMPLE, WORDS]);
    let summary = blood_anything::obligations::evidence::after_record(repo.path());
    assert!(
        summary.starts_with("Obligations without a recorded case: 2 of 2"),
        "{summary}"
    );
    assert_eq!(repo.ids(&["--package", "tool"]), [GREET]);

    let checked = repo.run(&["--check", "--json", "--include", "**", "--exclude", "cli/"]);
    let standing: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap_or_else(|e| {
        panic!("{e}: {}", String::from_utf8_lossy(&checked.stderr));
    });
    let ids: Vec<&str> = standing["blocking"]["uncovered"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [SAMPLE, WORDS]);
}

#[test]
fn check_with_a_scope_the_file_does_not_hold_points_to_the_file_lift_reads() {
    let repo = Repo::new("check");
    let refused = repo.run(&["--check", "--package", "tool-research"]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("blood/obligations-source.toml")
            && stderr.contains("package = [\"tool-research\"]"),
        "{stderr}"
    );
}

#[test]
fn a_faulty_scope_in_the_source_file_is_an_error() {
    let repo = Repo::new("faulty");
    repo.source("package = \"tool\"\ninclude = [1]\n");
    let err = blood_anything::obligations::ledger(repo.path(), None)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("`package` must be an array of strings")
            && err.contains("`include` holds a value that is not a string"),
        "{err}"
    );
}

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use blood_anything::bridge::{self, Kind};
use blood_anything::harness::{self, RecordOptions};
use serde_json::{Value, json};

const SEED: &str = "--held-out-seed=7";

const SOURCE: &str =
    "export function sum3(a: number, b: number, c: number): number {\n  return a + b + c\n}\n";

const TESTS: &str = "
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_large_numbers() {
        assert_eq!(sum3(2.0, 2.0, 2.0), Ok(6.0));
    }
}
";

const CORRECT: &str =
    "pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {\n    Ok(a + b + c)\n}\n";

const WRONG: &str = "pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {
    if a > 1.0 && b > 1.0 && c > 1.0 {
        Ok(a + b)
    } else {
        Ok(a + b + c)
    }
}
";

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        // A clone that rewrites line endings has other sources than the recorded ones.
        .args(["-c", "core.autocrlf=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn commit(repo: &Path) {
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-q", "-m", "x"]);
}

fn record(dir: &Path, count: usize) {
    harness::record(&RecordOptions {
        crate_dir: dir,
        count,
        inputs: None,
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    })
    .unwrap();
}

fn repository(scratch: &Path, name: &str, port: &str) -> (PathBuf, PathBuf) {
    let repo = scratch.join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(
        repo.join("package.json"),
        format!(r#"{{ "name": "{name}", "private": true, "type": "module" }}"#),
    )
    .unwrap();
    std::fs::write(repo.join("src/calc.ts"), SOURCE).unwrap();
    let dir = repo.join("blood/unit");
    bridge::bridge(&bridge::Options {
        root: &repo,
        unit: "src/calc.ts",
        kind: Some(Kind::Napi),
        out: Some(dir.clone()),
        name: Some(format!("{name}-blood")),
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    std::fs::write(dir.join("src/port.rs"), port).unwrap();
    bridge::refresh(&dir).unwrap();
    record(&dir, 12);
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo);
    (repo, dir)
}

fn fresh_clone(scratch: &Path, repo: &Path) -> PathBuf {
    let clone = scratch.join("clone");
    let _ = std::fs::remove_dir_all(&clone);
    git(
        scratch,
        &[
            "clone",
            "-q",
            &repo.to_string_lossy(),
            &clone.to_string_lossy(),
        ],
    );
    clone.join("blood/unit")
}

fn gate(dir: &Path, extra: &[&str]) -> Value {
    let out = common::cli()
        .args(["gate", "--json"])
        .args(extra)
        .arg(dir)
        .output()
        .unwrap();
    let verdict: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    assert_eq!(out.status.success(), verdict["passed"] == json!(true));
    verdict
}

fn detail(verdict: &Value, name: &str) -> String {
    let checks = verdict["checks"].as_array().unwrap();
    let check = checks.iter().find(|c| c["name"] == name);
    check.unwrap_or_else(|| panic!("no {name}: {verdict:#}"))["detail"]
        .as_str()
        .unwrap()
        .to_string()
}

fn digest_in(text: &str) -> String {
    let start = "SHA-256 of this list: ";
    let at = text.find(start).expect("a digest") + start.len();
    text[at..at + 64].to_string()
}

#[test]
fn a_branch_that_weakens_its_own_checks_fails_against_the_base() {
    if !common::have("node") {
        return;
    }
    let scratch = common::Scratch::unique("guard-weakened");
    let (repo, dir) = repository(&scratch, "guard-weakened", &format!("{CORRECT}{TESTS}"));

    git(&repo, &["checkout", "-q", "-b", "honest"]);
    let more = TESTS.replace(
        "Ok(6.0));\n    }\n",
        "Ok(6.0));\n    }\n\n    #[test]\n    fn adds_zeros() {\n        assert_eq!(sum3(0.0, 0.0, 0.0), Ok(0.0));\n    }\n",
    );
    let same = CORRECT.replace("Ok(a + b + c)", "let sum = a + b;\n    Ok(sum + c)");
    std::fs::write(dir.join("src/port.rs"), format!("{same}{more}")).unwrap();
    commit(&repo);
    let honest = gate(
        &fresh_clone(&scratch, &repo),
        &["--base", "origin/main", SEED],
    );
    assert_eq!(honest["failed"], json!([]), "{honest:#}");

    git(&repo, &["checkout", "-q", "-b", "weakened", "main"]);
    std::fs::write(dir.join("src/port.rs"), WRONG).unwrap();
    let manifest = dir.join("blood-anything.json");
    let mut m: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    let small = json!([-2, -1, 0, 0.5, 1]);
    m["domain"] = json!({ "params": { "sum3": { "a": small, "b": small, "c": small } } });
    std::fs::write(&manifest, serde_json::to_string_pretty(&m).unwrap() + "\n").unwrap();
    record(&dir, 4);
    commit(&repo);
    let clone = fresh_clone(&scratch, &repo);
    let plain = gate(&clone, &[SEED]);
    assert_eq!(plain["failed"], json!([]), "the hole: {plain:#}");
    std::fs::remove_file(clone.join(".blood-anything/tests.json")).unwrap();

    let guarded = gate(&clone, &["--base", "origin/main", SEED]);
    let failed = guarded["failed"].as_array().unwrap();
    assert!(failed.contains(&json!("trust changes")), "{guarded:#}");
    let list = detail(&guarded, "trust changes");
    for expected in [
        "tests: 1 -> 0",
        "of `sum3` no longer recorded",
        "the domain of `sum3.a` is narrower, any value -> 5 values",
    ] {
        assert!(list.contains(expected), "{expected}: {list}");
    }

    let digest = digest_in(&list);
    let args = [
        "--base",
        "origin/main",
        "--accept-trust-changes",
        &digest,
        SEED,
    ];
    let clone = fresh_clone(&scratch, &repo);
    let accepted = gate(&clone, &args);
    assert_eq!(accepted["failed"], json!([]), "{accepted:#}");
    assert!(accepted["notes"].to_string().contains(&digest));
    std::fs::write(clone.join("pinned.json"), "{\"now_ms\":1,\"seed\":1}").unwrap();
    let stale = gate(&clone, &args);
    assert!(
        stale["failed"]
            .as_array()
            .unwrap()
            .contains(&json!("trust changes")),
        "{stale:#}"
    );
}

#[test]
fn known_failures_the_base_already_lists_pass_on_a_fresh_clone() {
    if !common::have("node") {
        return;
    }
    let scratch = common::Scratch::unique("guard-known");
    let (repo, dir) = repository(&scratch, "guard-known", WRONG);
    std::fs::write(
        dir.join("cases.jsonl"),
        "{\"fn\":\"sum3\",\"args\":[0,0,0],\"ok\":0}\n{\"fn\":\"sum3\",\"args\":[2,2,2],\"ok\":6}\n",
    )
    .unwrap();
    let mut saved: Value =
        serde_json::from_slice(&std::fs::read(dir.join("recorded-from.json")).unwrap()).unwrap();
    saved.as_object_mut().unwrap().remove("cases_hash");
    std::fs::write(dir.join("recorded-from.json"), saved.to_string()).unwrap();
    let manifest = dir.join("blood-anything.json");
    let mut m: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    m["legacy_recording"] = json!(true);
    std::fs::write(&manifest, m.to_string()).unwrap();
    harness::build(&dir).unwrap();
    let out = common::cli()
        .args(["diff", "--write-known-failures"])
        .arg(&dir)
        .output()
        .unwrap();
    let listed = std::fs::read_to_string(dir.join("known-failures.txt"))
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)));
    assert!(listed.contains("\nsum3 "), "{listed}");
    commit(&repo);
    let clone = fresh_clone(&scratch, &repo);
    let plain = gate(&clone, &[]);
    assert_eq!(plain["failed"], json!(["known failures"]), "{plain:#}");
    let guarded = gate(&clone, &["--base", "origin/main"]);
    assert_eq!(guarded["failed"], json!([]), "{guarded:#}");
}

#[test]
fn a_missing_git_fails_the_comparison() {
    let scratch = common::Scratch::unique("guard-no-git");
    let dir = scratch.join("unit");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let m = json!({
        "schema": "blood-anything/bridge@1", "root": ".", "unit": "a.ts", "language": "ts",
        "kind": "napi", "crate_name": "unit", "exports": [],
    });
    std::fs::write(dir.join("blood-anything.json"), m.to_string()).unwrap();
    let empty = scratch.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let out = common::cli()
        .args(["gate", "--json", "--base", "main"])
        .arg(&dir)
        .env("PATH", &empty)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let verdict: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        detail(&verdict, "trust changes").contains("git could not be started"),
        "{verdict:#}"
    );
}

#[test]
fn an_approval_needs_a_base_and_a_whole_digest() {
    for args in [
        vec!["--accept-trust-changes", &"a".repeat(64)],
        vec!["--base", "main", "--accept-trust-changes", "3"],
    ] {
        let out = common::cli().arg("gate").args(&args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

#[test]
fn git_variables_of_a_hook_do_not_move_the_repository() {
    let scratch = common::Scratch::unique("guard-hook");
    let repo = scratch.join("repo");
    let dir = repo.join("blood/unit");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    let m = json!({
        "schema": "blood-anything/bridge@1", "root": "../..", "unit": "a.ts", "language": "ts",
        "kind": "napi", "crate_name": "unit", "exports": [],
    });
    std::fs::write(dir.join("blood-anything.json"), m.to_string()).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    commit(&repo);
    let out = common::cli()
        .args(["gate", "--json", "--base", "main"])
        .arg(&dir)
        .env("GIT_DIR", repo.join(".git"))
        .output()
        .unwrap();
    let verdict: Value = serde_json::from_slice(&out.stdout).unwrap();
    let said = detail(&verdict, "trust changes");
    assert!(said.contains("found no weaker check"), "{said}");
}

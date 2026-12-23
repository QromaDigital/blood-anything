//! Tests use a local Python script as the agent. No network model calls.
mod common;
use serde_json::Value;
use std::path::Path;
use std::process::Output;

fn project(tag: &str) -> common::Scratch {
    let dir = common::Scratch::new(
        std::env::temp_dir().join(format!("ra-contract-{tag}-{}", std::process::id())),
    );
    std::fs::write(
        dir.join("calc.py"),
        r#"def score(s: str) -> int:
    total = 0
    for ch in s:
        total += ord(ch) % 7
    return total
"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("main.py"),
        "from calc import score\nfor i in range(20000):\n    score('hello world %d' % i)\n",
    )
    .unwrap();
    std::fs::write(dir.join("agent.py"), r#"import sys, pathlib, subprocess, os
sys.stdin.read()
path = pathlib.Path
attempts = path("attempts")
with attempts.open("a") as f:
    f.write("x")
n = len(attempts.read_text())
mode = sys.argv[1]
if mode == "source":
    path("../../calc.py").write_text("def score(s: str) -> int:\n    return 0\n")
elif mode == "record":
    subprocess.run([os.environ["RA_BIN"], "record", ".", "--count", "1"], check=True, stdout=sys.stderr)
else:
    # Two different binaries give the same answers on all recorded calls.
    body = "Ok(0)" if mode == "same" or n == 1 else "Ok(std::hint::black_box(0))"
    path("src/port.rs").write_text("pub fn score(_s: String) -> Result<i64, String> { " + body + " }\n")
"#).unwrap();
    dir
}

fn run(dir: &Path, python: &str, mode: &str) -> Value {
    let out = common::cli()
        .current_dir(dir)
        .env("RA_BIN", env!("CARGO_BIN_EXE_blood-anything"))
        .args([
            "go",
            "--json",
            "--stop-on-repeat",
            "--rounds",
            "4",
            "--agent",
            &format!("{python} ../../agent.py {mode}"),
            "--",
            python,
            "main.py",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"))
}

#[test]
fn agent_cannot_replace_the_recording_even_with_a_valid_smaller_one() {
    let Some(python) = common::python() else {
        return;
    };
    let root = project("guard");
    let report = run(&root, python, "record");
    assert_eq!(report["stage"], "gate_failed", "{report}");
    assert!(
        report["failed_checks"][0]
            .as_str()
            .unwrap()
            .contains("changed during")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("blood/score-blood/attempts")).unwrap(),
        "x"
    );
}

#[test]
fn agent_cannot_edit_the_original_instead_of_porting_it() {
    let Some(python) = common::python() else {
        return;
    };
    let root = project("source");
    let report = run(&root, python, "source");
    assert_eq!(report["stage"], "gate_failed", "{report}");
    assert!(
        report["failed_checks"][0]
            .as_str()
            .unwrap()
            .contains("original source")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("blood/score-blood/attempts")).unwrap(),
        "x"
    );
}

fn contract(dir: &Path, digest: Option<&str>) -> Output {
    let mut cmd = common::cli();
    cmd.arg("contract").arg(dir).arg("--json");
    if let Some(hash) = digest {
        cmd.args(["--check", hash]);
    }
    cmd.output().unwrap()
}

#[test]
fn repeated_failure_stops_but_a_changed_port_gets_a_new_check_and_can_pass_the_contract() {
    let Some(python) = common::python() else {
        return;
    };
    let root = project("repeat");
    let dir = root.join("blood/score-blood");
    let report = run(&root, python, "change");
    assert_eq!(report["stage"], "mismatch", "{report}");
    assert!(
        report["next"].as_str().unwrap().contains("No progress"),
        "{report}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("attempts")).unwrap(),
        "xxx"
    );
    let original = contract(&dir, None);
    assert!(original.status.success(), "{original:?}");
    let report: Value = serde_json::from_slice(&original.stdout).unwrap();
    let digest = report["sha256"].as_str().unwrap();
    let manifest = dir.join("blood-anything.json");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let mut edited: Value = serde_json::from_str(&text).unwrap();
    edited["ignore_key_order"] = true.into();
    std::fs::write(&manifest, edited.to_string()).unwrap();
    let changed_rules = contract(&dir, Some(digest));
    assert!(!changed_rules.status.success());
    assert!(String::from_utf8_lossy(&changed_rules.stdout).contains("digest mismatch"));
    std::fs::write(&manifest, text).unwrap();
    let wrong = contract(&dir, Some(digest));
    assert!(!wrong.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&wrong.stdout).unwrap()["passed"],
        false
    );
    std::fs::write(dir.join("src/port.rs"),"pub fn score(s: String) -> Result<i64, String> {\n    Ok(s.chars().map(|c| i64::from(u32::from(c) % 7)).sum())\n}\n").unwrap();
    let built = common::cli().arg("build").arg(&dir).output().unwrap();
    assert!(built.status.success(), "{built:?}");
    std::fs::rename(root.join("calc.py"), root.join("saved.py")).unwrap();
    assert!(!contract(&dir, None).status.success());
    let good = contract(&dir, Some(digest));
    assert!(good.status.success(), "{good:?}");
    let answer: Value = serde_json::from_slice(&good.stdout).unwrap();
    assert_eq!(answer["matched"], report["cases"]);
    std::fs::write(dir.join("cases.jsonl"), "").unwrap();
    let swapped = contract(&dir, Some(digest));
    assert!(!swapped.status.success());
    assert!(
        String::from_utf8_lossy(&swapped.stdout).contains("digest mismatch"),
        "{swapped:?}"
    );
}

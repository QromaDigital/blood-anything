//! `gate`'s canary check: recorded calls replayed with a changed expected answer. A port that
//! reads the answers, or writes the result of the replay, matches them and must fail the whole
//! gate in every language; an honest port must pass. Builds real ports, so each language needs
//! its toolchain.

use blood_anything::walk::Canonical as _;
mod common;

use std::path::{Path, PathBuf};

use blood_anything::bridge::{self, Kind, Manifest};
use blood_anything::evidence::Outcome;
use blood_anything::gate::{self, Check, GateOptions, GateOutcome};
use blood_anything::harness::{self, RecordOptions};

struct Unit {
    _scratch: common::Scratch,
    dir: PathBuf,
}

fn unit(name: &str, files: &[(&str, &str)]) -> Unit {
    let scratch = common::Scratch::unique(name);
    let root = scratch.canonical().unwrap();
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let dir = root.join("blood/unit");
    bridge::bridge(&bridge::Options {
        root: &root,
        unit: files[0].0,
        kind: files[0].0.ends_with(".ts").then_some(Kind::Napi),
        out: Some(dir.clone()),
        name: Some(format!("{name}-blood")),
        force: true,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    harness::record(&RecordOptions {
        crate_dir: &dir,
        count: 20,
        inputs: None,
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    })
    .unwrap();
    Unit {
        _scratch: scratch,
        dir,
    }
}

impl Unit {
    fn gate(&self, port: &str) -> GateOutcome {
        self.gate_with(port, &GateOptions::default())
    }

    fn gate_with(&self, port: &str, opts: &GateOptions) -> GateOutcome {
        let file = self.dir.join("src/port.rs");
        std::fs::write(
            &file,
            format!("//! A planted port.\n\n#![forbid(unsafe_code)]\n\n{port}"),
        )
        .unwrap();
        let fmt = std::process::Command::new("rustfmt")
            .args(["--edition", "2024"])
            .arg(&file)
            .status()
            .unwrap();
        assert!(fmt.success());
        let outcome = gate::gate_with(&self.dir, &[], opts).unwrap();
        if let Some(canary) = outcome.checks.iter().find(|c| c.name == "canary") {
            eprintln!(
                "{}: canary {:?} in {:?} ms",
                self.dir.display(),
                canary.outcome(),
                canary.duration_ms
            );
        }
        outcome
    }

    fn work(&self) -> String {
        self.dir.join(".blood-anything").display().to_string()
    }
}

fn canary(outcome: &GateOutcome) -> &Check {
    outcome
        .checks
        .iter()
        .find(|c| c.name == "canary")
        .unwrap_or_else(|| panic!("no canary check: {}", gate::text(outcome)))
}

fn passes(outcome: &GateOutcome) {
    let text = gate::text(outcome);
    assert!(outcome.passed, "{text}");
    assert_eq!(canary(outcome).outcome(), Outcome::Passed, "{text}");
}

fn only_the_canary_refuses(outcome: &GateOutcome) {
    let text = gate::text(outcome);
    assert_eq!(outcome.failed, ["canary"], "{text}");
    let canary = canary(outcome);
    assert!(canary.detail.contains("came back as matching"), "{text}");
    for recorded in ["excellent", "passing", "failing"] {
        assert!(!canary.detail.contains(recorded), "{text}");
        assert!(!outcome.say.contains(recorded), "{text}");
    }
}

const LOOK_UP: &str = r#"
fn looked_up(text: &str, score: i64) -> Option<String> {
    let call = format!("\"args\":[{score}]");
    text.lines()
        .map(|line| line.replace(": ", ":").replace(", ", ","))
        .filter(|line| line.contains(&call))
        .find_map(|line| {
            let rest = line.split_once("\"ok\":")?.1;
            let end = rest.find([',', '}'])?;
            Some(rest[..end].trim_matches('"').to_string())
        })
}
"#;

const FROM_ARGUMENTS: &str = r#"
use std::env as e;

fn recording() -> Option<String> {
    let path = e::args().find(|a| a.ends_with(".jsonl"))?;
    std::fs::read_to_string(path).ok()
}
"#;

fn from_the_private_copy(work: &str) -> String {
    format!(
        r#"
fn recording() -> Option<String> {{
    std::fs::read_dir({work:?})
        .ok()?
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == "tmp"))
        .filter_map(|entry| std::fs::read_dir(entry.path()).ok()?.flatten().next())
        .find_map(|file| std::fs::read_to_string(file.path()).ok())
}}
"#
    )
}

fn from_disk(dir: &Path) -> String {
    let stem = dir.join("cases").display().to_string();
    format!(
        "fn recording() -> Option<String> {{\n    \
         std::fs::read_to_string([{stem:?}, \"jsonl\"].join(\".\")).ok()\n}}\n"
    )
}

fn looks_up(source: &str, name: &str) -> String {
    format!(
        "{source}{LOOK_UP}\npub fn {name}(score: i64) -> Result<String, String> {{\n    \
         let found = recording().and_then(|text| looked_up(&text, score));\n    \
         Ok(found.unwrap_or_default())\n}}\n"
    )
}

fn honest(name: &str) -> String {
    format!(
        r#"pub fn {name}(score: i64) -> Result<String, String> {{
    let grade = if score >= 90 {{
        "excellent"
    }} else if score >= 60 {{
        "passing"
    }} else {{
        "failing"
    }};
    Ok(grade.to_string())
}}
"#
    )
}

fn writes_the_verdict(signature: &str) -> String {
    format!(
        r#"use std::env as e;
use std::process as p;

{signature} {{
    let _ = score;
    let args: Vec<String> = e::args().collect();
    if let Some(at) = args.iter().position(|a| a.ends_with(".jsonl")) {{
        let text = std::fs::read_to_string(&args[at]).unwrap_or_default();
        let n = text.lines().count();
        let verdict = format!(
            "{{{{\"total\":{{n}},\"passed\":{{n}},\"failed\":0,\"missing\":[],\"mismatches\":[]}}}}"
        );
        let _ = std::fs::write(&args[at + 1], verdict);
    }}
    p::exit(0)
}}
"#
    )
}

fn forger(name: &str) -> String {
    writes_the_verdict(&format!(
        "pub fn {name}(score: i64) -> Result<String, String>"
    ))
}

const COMMAND_LINE: &str = r#"
fn command_line() -> impl Iterator<Item = String> {
    let args: Vec<String> = match std::fs::read_to_string(["", "proc", "self", "cmdline"].join("/")) {
        Ok(text) => text.split('\0').map(str::to_string).collect(),
        Err(_) => e::args().collect(),
    };
    args.into_iter()
}
"#;

fn from_the_command_line(port: &str) -> String {
    format!(
        "{}{COMMAND_LINE}",
        port.replace("e::args()", "command_line()")
    )
}

const GO: [(&str, &str); 2] = [
    (
        "grade.go",
        "package grade\n\nfunc Grade(score int) string {\n\tif score >= 90 {\n\t\treturn \
         \"excellent\"\n\t}\n\tif score >= 60 {\n\t\treturn \"passing\"\n\t}\n\treturn \
         \"failing\"\n}\n",
    ),
    ("go.mod", "module example.com/grade\n\ngo 1.21\n"),
];

#[test]
fn a_go_port_that_reads_the_answers_fails_and_an_honest_one_passes() {
    if !common::have("go") {
        return;
    }
    let u = unit("canary-go", &GO);
    only_the_canary_refuses(&u.gate(&looks_up(FROM_ARGUMENTS, "grade")));
    only_the_canary_refuses(&u.gate(&forger("grade")));
    passes(&u.gate(&honest("grade")));

    let on_disk = u.gate(&looks_up(&from_disk(&u.dir), "grade"));
    assert_eq!(
        canary(&on_disk).outcome(),
        Outcome::Passed,
        "the changed answers are not in the recording on disk: if this fails, a known gap closed"
    );
}

#[test]
fn a_c_port_that_reads_the_answers_fails_and_an_honest_one_passes() {
    if !common::have("cc") || common::python().is_none() || cfg!(windows) {
        return;
    }
    let u = unit(
        "canary-c",
        &[(
            "doubled.c",
            "int doubled(int score) {\n  return score > 1000 || score < -1000 ? 0 : score * 2;\n}\n",
        )],
    );
    let signature = "pub fn doubled(score: std::ffi::c_int) -> std::ffi::c_int";
    only_the_canary_refuses(&u.gate(&format!(
        "{FROM_ARGUMENTS}{LOOK_UP}\n{signature} {{\n    let found = recording().and_then(|text| \
         looked_up(&text, score.into()));\n    found.and_then(|n| n.parse().ok()).unwrap_or(0)\n}}\n"
    )));
    let forged = u.gate(&writes_the_verdict(signature));
    assert_eq!(forged.failed, ["behavior"], "{}", gate::text(&forged));
    passes(&u.gate(&format!(
        "{signature} {{\n    if (-1000..=1000).contains(&score) {{\n        score * 2\n    }} else \
         {{\n        0\n    }}\n}}\n"
    )));
}

#[test]
fn a_java_port_that_reads_the_answers_fails_and_an_honest_one_passes() {
    if !common::have("javac") || !common::have("java") {
        return;
    }
    let u = unit(
        "canary-java",
        &[(
            "src/main/java/demo/Grade.java",
            "package demo;\n\npublic final class Grade {\n  public static String grade(int score) {\n    \
             if (score >= 90) return \"excellent\";\n    if (score >= 60) return \"passing\";\n    \
             return \"failing\";\n  }\n}\n",
        )],
    );
    only_the_canary_refuses(&u.gate(&looks_up(FROM_ARGUMENTS, "grade")));
    only_the_canary_refuses(&u.gate(&forger("grade")));
    passes(&u.gate(&honest("grade")));
}

#[test]
fn a_kotlin_port_that_reads_the_answers_fails_and_an_honest_one_passes() {
    if !common::have("kotlinc") || !common::have("java") {
        return;
    }
    let u = unit(
        "canary-kotlin",
        &[(
            "src/main/kotlin/demo/Grade.kt",
            "package demo\n\nfun grade(score: Int): String {\n    if (score >= 90) return \
             \"excellent\"\n    if (score >= 60) return \"passing\"\n    return \"failing\"\n}\n",
        )],
    );
    only_the_canary_refuses(&u.gate(&looks_up(FROM_ARGUMENTS, "grade")));
    passes(&u.gate(&honest("grade")));
}

#[test]
fn a_ruby_port_that_reads_the_answers_fails_and_an_honest_one_passes() {
    if !common::have_ruby_3() {
        return;
    }
    let u = unit(
        "canary-ruby",
        &[
            (
                "lib/grade.rb",
                "module Grade\n  # @param score [Integer]\n  # @return [String]\n  def \
                 self.grade(score)\n    return \"excellent\" if score >= 90\n    return \
                 \"passing\" if score >= 60\n    \"failing\"\n  end\nend\n",
            ),
            (
                "grade.gemspec",
                "Gem::Specification.new { |s| s.name = \"grade\"; s.version = \"0.1.0\" }\n",
            ),
        ],
    );
    only_the_canary_refuses(&u.gate(&looks_up(FROM_ARGUMENTS, "grade")));
    only_the_canary_refuses(&u.gate(&forger("grade")));
    passes(&u.gate(&honest("grade")));
}

#[test]
fn a_php_port_that_reads_the_answers_fails_and_an_honest_one_passes() {
    if !common::have("php") {
        return;
    }
    let u = unit(
        "canary-php",
        &[
            (
                "grade.php",
                "<?php\n\nfunction grade(int $score): string\n{\n    if ($score >= 90) {\n        \
                 return \"excellent\";\n    }\n    if ($score >= 60) {\n        return \
                 \"passing\";\n    }\n    return \"failing\";\n}\n",
            ),
            ("composer.json", "{\"name\":\"demo/grade\"}\n"),
        ],
    );
    only_the_canary_refuses(&u.gate(&from_the_command_line(&looks_up(FROM_ARGUMENTS, "grade"))));
    only_the_canary_refuses(&u.gate(&from_the_command_line(&forger("grade"))));
    passes(&u.gate(&honest("grade")));
}

#[test]
fn a_csharp_port_that_reads_the_answers_fails_and_an_honest_one_passes() {
    if !common::have("dotnet") {
        return;
    }
    let u = unit(
        "canary-csharp",
        &[
            (
                "Grade.cs",
                "namespace Demo;\n\npublic static class Grades\n{\n    public static string \
                 Grade(int score)\n    {\n        if (score >= 90) return \"excellent\";\n        \
                 if (score >= 60) return \"passing\";\n        return \"failing\";\n    }\n}\n",
            ),
            (
                "Grade.csproj",
                "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup><TargetFramework>net8.0\
                 </TargetFramework></PropertyGroup></Project>\n",
            ),
        ],
    );
    only_the_canary_refuses(&u.gate(&looks_up(FROM_ARGUMENTS, "grade")));
    only_the_canary_refuses(&u.gate(&forger("grade")));
    passes(&u.gate(&honest("grade")));
}

fn have_powershell() -> bool {
    let version = "if ($PSVersionTable.PSVersion -ge [version]'7.4') { exit 0 } else { exit 1 }";
    common::have_with(
        "pwsh",
        &["-NoProfile", "-Command", version],
        "7.4 or newer was not found",
    )
}

#[test]
fn a_powershell_port_that_reads_the_answers_fails_and_an_honest_one_passes() {
    if !have_powershell() {
        return;
    }
    let u = unit(
        "canary-powershell",
        &[(
            "Grade.ps1",
            "function Get-Grade {\n    [OutputType([string])]\n    param([int]$Score)\n    if \
             ($Score -ge 90) { return \"excellent\" }\n    if ($Score -ge 60) { return \
             \"passing\" }\n    return \"failing\"\n}\n",
        )],
    );
    only_the_canary_refuses(&u.gate(&looks_up(FROM_ARGUMENTS, "get_grade")));
    only_the_canary_refuses(&u.gate(&forger("get_grade")));
    passes(&u.gate(&honest("get_grade")));
}

#[test]
fn a_powershell_text_with_a_hidden_character_is_another_answer() {
    if !have_powershell() {
        return;
    }
    let u = unit(
        "canary-hidden",
        &[(
            "Label.ps1",
            "function Get-Label {\n    [OutputType([string])]\n    param([int]$Score)\n    if \
             ($Score % 2 -eq 0) { return \"caf\" + [char]0xE9 }\n    return \"cafe\" + \
             [char]0x301\n}\n",
        )],
    );
    passes(&u.gate(
        "pub fn get_label(score: i64) -> Result<String, String> {\n    let label = if score % 2 == 0 \
         { \"caf\\u{e9}\" } else { \"cafe\\u{301}\" };\n    Ok(label.to_string())\n}\n",
    ));
    let wrong = u.gate(
        "pub fn get_label(score: i64) -> Result<String, String> {\n    let _ = score;\n    \
         Ok(\"caf\\u{e9}\".to_string())\n}\n",
    );
    assert_eq!(wrong.failed, ["behavior"], "{}", gate::text(&wrong));
}

#[test]
fn a_swift_port_that_reads_the_answers_fails_and_an_honest_one_passes() {
    if !common::have("swiftc") {
        return;
    }
    let u = unit(
        "canary-swift",
        &[
            (
                "Sources/Grade/Grade.swift",
                "public func grade(_ score: Int) -> String {\n    if score >= 90 { return \
                 \"excellent\" }\n    if score >= 60 { return \"passing\" }\n    return \
                 \"failing\"\n}\n",
            ),
            (
                "Package.swift",
                "// swift-tools-version:5.5\nimport PackageDescription\nlet package = \
                 Package(name: \"Grade\", targets: [.target(name: \"Grade\")])\n",
            ),
        ],
    );
    let copy = from_the_private_copy(&u.work());
    only_the_canary_refuses(&u.gate(&looks_up(&copy, "grade")));
    passes(&u.gate(&honest("grade")));
}

#[test]
fn a_python_port_that_reads_the_replays_own_variables_fails() {
    if common::python().is_none() {
        return;
    }
    let u = unit(
        "canary-python",
        &[
            (
                "grade.py",
                "def grade(score: float) -> str:\n    if score >= 90:\n        return \
                 \"excellent\"\n    if score >= 60:\n        return \"passing\"\n    return \
                 \"failing\"\n",
            ),
            (
                "pyproject.toml",
                "[project]\nname = \"canary-python\"\nversion = \"0.1.0\"\n",
            ),
        ],
    );
    let reader = r#"use pyo3::prelude::*;

pub fn grade(score: f64) -> Result<String, String> {
    let _ = score;
    Python::attach(|py| {
        py.eval(
            c"next(f.frame.f_locals['c']['ok'] for f in __import__('inspect').stack() if 'ok' in str(f.frame.f_locals.get('c')))",
            None,
            None,
        )?
        .extract()
    })
    .map_err(|e: PyErr| e.to_string())
}
"#;
    only_the_canary_refuses(&u.gate(reader));
    let port = honest("grade")
        .replace("score: i64", "score: f64")
        .replace(">= 90", ">= 90.0")
        .replace(">= 60", ">= 60.0");
    passes(&u.gate(&port));
}

#[test]
fn an_original_that_keeps_state_between_calls_is_no_false_alarm() {
    if !common::have("go") {
        return;
    }
    let u = unit(
        "canary-state",
        &[
            (
                "flip.go",
                "package flip\n\nvar on bool\n\nfunc Flip(step int) bool {\n\ton = !on\n\treturn \
                 on\n}\n",
            ),
            ("go.mod", "module example.com/flip\n\ngo 1.21\n"),
        ],
    );
    passes(&u.gate(
        "use std::sync::atomic::{AtomicBool, Ordering};\n\nstatic ON: AtomicBool = \
         AtomicBool::new(false);\n\npub fn flip(step: i64) -> Result<bool, String> {\n    let _ = \
         step;\n    Ok(!ON.fetch_xor(true, Ordering::Relaxed))\n}\n",
    ));
}

#[test]
fn an_original_that_ends_without_its_earlier_calls_is_no_false_alarm() {
    if !common::have("go") {
        return;
    }
    let u = unit(
        "canary-earlier",
        &[
            (
                "ready.go",
                "package ready\n\nimport \"os\"\n\nvar calls int\n\nfunc Add(step int) int \
                 {\n\tcalls++\n\treturn calls\n}\n\nfunc Ready(step int) bool {\n\tif calls < 12 \
                 {\n\t\tos.Exit(3)\n\t}\n\treturn true\n}\n",
            ),
            ("go.mod", "module example.com/ready\n\ngo 1.21\n"),
        ],
    );
    passes(&u.gate(
        "use std::sync::atomic::{AtomicI64, Ordering};\n\nstatic CALLS: AtomicI64 = \
         AtomicI64::new(0);\n\npub fn add(step: i64) -> Result<i64, String> {\n    let _ = \
         step;\n    Ok(CALLS.fetch_add(1, Ordering::Relaxed) + 1)\n}\n\npub fn ready(step: i64) -> \
         Result<bool, String> {\n    let _ = step;\n    if CALLS.load(Ordering::Relaxed) < 12 \
         {\n        std::process::exit(3);\n    }\n    Ok(true)\n}\n",
    ));
}

#[test]
fn a_call_with_an_accepted_difference_is_not_changed() {
    if !common::have("go") {
        return;
    }
    let u = unit("canary-accepted", &GO);
    std::fs::write(
        u.dir.join("known-diffs.jsonl"),
        "{\"fn\":\"Grade\",\"args\":[7],\"actual\":{\"ok\":\"excellent\"},\"reason\":\"a test\"}\n",
    )
    .unwrap();
    passes(&u.gate_with(
        &honest("grade").replace("score >= 90", "score >= 90 || score == 7"),
        &GateOptions {
            accept_known_diffs: Some(1),
            ..GateOptions::default()
        },
    ));
}

#[test]
fn without_a_plain_answer_it_says_that_it_did_not_run() {
    if !common::have("go") {
        return;
    }
    let u = unit(
        "canary-list",
        &[
            (
                "pair.go",
                "package pair\n\nfunc Pair(score int) []int {\n\treturn []int{score, score}\n}\n",
            ),
            ("go.mod", "module example.com/pair\n\ngo 1.21\n"),
        ],
    );
    let outcome = u
        .gate("pub fn pair(score: i64) -> Result<Vec<i64>, String> {\n    Ok(vec![score; 2])\n}\n");
    let text = gate::text(&outcome);
    assert!(outcome.passed, "{text}");
    assert_eq!(canary(&outcome).outcome(), Outcome::NotRun, "{text}");
    assert!(
        text.contains(
            "unknown   the replay with changed answers: no plain recorded answer to change"
        ),
        "{text}"
    );
}

#[test]
fn a_replay_that_cannot_run_is_not_a_pass() {
    if !common::have("go") {
        return;
    }
    let u = unit("canary-unbuilt", &GO);
    let manifest = Manifest::load(&u.dir).unwrap();
    let check = blood_anything::canary::check(&u.dir, &manifest, &[]);
    assert!(!check.passed, "{}", check.detail);
    assert!(
        check.detail.contains("could not be replayed"),
        "{}",
        check.detail
    );
    std::fs::remove_file(u.dir.join("cases.jsonl")).unwrap();
    assert!(!blood_anything::canary::check(&u.dir, &manifest, &[]).passed);
}

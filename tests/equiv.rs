//! `equiv` compares a port with a reference port and `mutate --hunt` looks for an input that
//! tells a surviving change from the port. Both build real libraries in private copies.

mod common;

use blood_anything::walk::Canonical as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use blood_anything::bridge::{self, Kind};
use blood_anything::equiv::{self, Reference, Report};
use blood_anything::evidence::{Against, Level, Outcome};
use blood_anything::harness::{self, CASES, RecordOptions};
use blood_anything::mutation::{Hunted, Status};
use common::Scratch;

const GRADE_TS: &str = "export function grade(score: number): string {\n  if (score >= 90) return 'A'\n  if (score >= 60) return 'B'\n  return 'C'\n}\n";
const GRADE: &str = r#"pub fn grade(score: f64) -> Result<String, String> {
    if score >= 90.0 {
        return Ok("A".into());
    }
    if score >= 60.0 {
        return Ok("B".into());
    }
    Ok("C".into())
}
"#;
const FAST_GRADE: &str = r#"pub fn grade(score: f64) -> Result<String, String> {
    let at = usize::from(score >= 60.0) + usize::from(score >= 90.0);
    Ok(["C", "B", "A"][at].to_string())
}
"#;

struct Unit {
    repo: Scratch,
    dir: PathBuf,
}

fn unit(tag: &str, file: &str, source: &str, kind: Kind, port: &str) -> Unit {
    let repo = Scratch::unique(&format!("blood-anything-equiv-{tag}"));
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let (marker, text) = if kind == Kind::Pyo3 {
        (
            "pyproject.toml",
            "[project]\nname = \"equiv-test\"\nversion = \"0.1.0\"\n",
        )
    } else {
        (
            "package.json",
            "{\"name\":\"equiv-test\",\"type\":\"module\"}",
        )
    };
    std::fs::write(repo.join(marker), text).unwrap();
    std::fs::write(repo.join(file), source).unwrap();
    let dir = repo.join("blood/unit");
    bridge::bridge(&bridge::Options {
        root: &repo,
        unit: file,
        kind: Some(kind),
        out: Some(dir.clone()),
        name: Some(format!("equiv-{tag}-blood")),
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    let cargo = dir.join("Cargo.toml");
    let text = std::fs::read_to_string(&cargo).unwrap();
    std::fs::write(&cargo, text.replace("lto = true", "opt-level = 0")).unwrap();
    std::fs::write(dir.join("src/port.rs"), port).unwrap();
    bridge::refresh(&dir).unwrap();
    harness::record(&RecordOptions {
        crate_dir: &dir,
        count: 8,
        inputs: None,
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    })
    .unwrap();
    Unit { repo, dir }
}

fn grade(tag: &str, port: &str) -> Unit {
    unit(tag, "src/grade.ts", GRADE_TS, Kind::Napi, port)
}

fn grade_recorded_away_from_its_thresholds(tag: &str, port: &str) -> Unit {
    let unit = grade(tag, port);
    let inputs = unit.repo.join("inputs.jsonl");
    let calls = [95, 75, 10].map(|n| format!("{{\"fn\":\"grade\",\"args\":[{n}]}}\n"));
    std::fs::write(&inputs, calls.concat()).unwrap();
    harness::record(&RecordOptions {
        crate_dir: &unit.dir,
        count: 0,
        inputs: Some(&inputs),
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    })
    .unwrap();
    assert_eq!(unit.recording().lines().count(), 3);
    unit
}

impl Unit {
    fn against(&self, reference: &str) -> Report {
        let file = self.repo.join("reference.rs");
        std::fs::write(&file, reference).unwrap();
        self.equiv(Reference::File(&file)).unwrap()
    }

    fn equiv(&self, reference: Reference) -> anyhow::Result<Report> {
        equiv::run(&equiv::Options {
            crate_dir: &self.dir,
            reference,
            cases: 40,
            seed: 1,
        })
    }

    fn recording(&self) -> String {
        std::fs::read_to_string(self.dir.join(CASES)).unwrap()
    }
}

#[test]
fn an_honest_faster_port_matches_and_the_claim_names_the_reference_only() {
    if !common::have("node") {
        return;
    }
    let unit = grade("honest", FAST_GRADE);
    let before = unit.recording();
    let report = unit.against(GRADE);
    assert!(report.passed, "{report:?}");
    assert_eq!((report.differ, report.within_rules), (0, 0), "{report:?}");
    assert!(report.compared > report.recorded, "{report:?}");
    assert_eq!(report.claims.len(), 1, "{report:?}");
    let claim = &report.claims[0];
    assert_eq!(claim.against(), Against::ReferencePort);
    assert_eq!(claim.level(), Level::Tested);
    assert_eq!(claim.outcome(), Outcome::Passed);
    let text = equiv::text(&report).to_lowercase();
    assert!(text.contains("does not say that either port matches the original"));
    for word in ["verified", "guarantee", "proven", "equivalent"] {
        assert!(!text.contains(word), "{text}");
    }
    assert_eq!(unit.recording(), before);
    assert!(!unit.dir.join("target").exists());
    assert!(!unit.dir.join(".blood-anything/diff-progress").exists());
}

#[test]
fn a_wrong_threshold_no_recorded_case_holds_is_found_at_the_threshold() {
    if !common::have("node") {
        return;
    }
    let unit = grade_recorded_away_from_its_thresholds(
        "wrong",
        &FAST_GRADE.replace("score >= 90.0", "score > 90.0"),
    );
    let report = unit.against(GRADE);
    assert!(!report.passed, "{report:?}");
    assert_eq!(report.claims[0].outcome(), Outcome::Failed);
    assert_eq!(report.claims[0].level(), Level::Tested);
    assert_eq!(report.mismatches.len(), 1, "{report:?}");
    let m = &report.mismatches[0];
    assert_eq!(m["input"]["args"], serde_json::json!([90.0]), "{m}");
    assert_eq!(m["expected"]["ok"], "A");
    assert_eq!(m["actual"]["ok"], "B");
    let claims = serde_json::to_string(&report.claims).unwrap() + &report.say;
    assert!(!claims.contains("90"), "{claims}");
}

#[test]
fn a_difference_the_inputs_miss_is_reported_as_a_test_result_only() {
    if !common::have("node") {
        return;
    }
    let hidden = GRADE.replace(
        "    Ok(\"C\".into())",
        "    if score * 2.0 == -8642.5 {\n        return Ok(\"A\".into());\n    }\n    Ok(\"C\".into())",
    );
    let unit = grade("missed", &hidden);
    let report = unit.against(GRADE);
    assert!(report.passed, "{report:?}");
    assert_eq!(report.claims[0].level(), Level::Tested);
    assert!(report.say.contains("test result"), "{}", report.say);
}

#[test]
fn an_input_that_ends_the_port_is_a_difference_and_the_others_are_still_compared() {
    if !common::have("node") {
        return;
    }
    let abort = GRADE.replace(
        "    if score >= 60.0 {",
        "    if score == 60.0 {\n        std::process::abort();\n    }\n    if score >= 60.0 {",
    );
    let unit = grade("abort", &abort);
    let report = unit.against(GRADE);
    assert_eq!(report.differ, 1, "{report:?}");
    assert!(report.mismatches[0]["actual"].is_null(), "{report:?}");
    assert_eq!(report.mismatches[0]["input"]["args"][0], 60.0, "{report:?}");
    assert_eq!(report.unanswered, 0);

    std::fs::write(unit.dir.join("src/port.rs"), GRADE).unwrap();
    let report = unit.against(&abort);
    assert_eq!((report.differ, report.unanswered), (0, 1), "{report:?}");
    assert_eq!(report.claims[1].id(), "equiv-not-compared");
    assert_eq!(report.claims[1].outcome(), Outcome::NotRun);
}

#[test]
fn a_reference_that_changes_its_own_answer_is_not_a_pass_and_not_the_ports_fault() {
    if !common::have("node") {
        return;
    }
    let unit = grade("unsteady", GRADE);
    let moving = GRADE.replace(
        "Ok(\"C\".into())",
        "Ok(format!(\"{:?}\", std::time::SystemTime::now()))",
    );
    let report = unit.against(&moving);
    assert!(report.unsteady > 0 && report.differ == 0, "{report:?}");
    assert!(!report.passed, "{report:?}");
}

#[test]
fn a_port_that_changes_its_own_answer_is_not_excused_by_the_comparison_rules() {
    if !common::have("node") {
        return;
    }
    let unit = grade("flaky", GRADE);
    let marker = unit.repo.join("ran-once");
    let flaky = GRADE.replace(
        "    if score >= 90.0 {",
        &format!(
            "    static FIRST: std::sync::OnceLock<bool> = std::sync::OnceLock::new();\n    let first = *FIRST.get_or_init(|| std::fs::create_dir({:?}).is_ok());\n    if score >= if first {{ 91.0 }} else {{ 90.0 }} {{",
            marker.to_str().unwrap()
        ),
    );
    std::fs::write(unit.dir.join("src/port.rs"), flaky).unwrap();
    let report = unit.against(GRADE);
    assert!(marker.is_dir());
    assert!(report.differ > 0 && !report.passed, "{report:?}");
}

#[test]
fn the_crates_own_comparison_rules_apply_and_are_named() {
    if !common::have("node") {
        return;
    }
    let source = "export function share(a: number): number {\n  return a / 3\n}\n";
    let port = "pub fn share(a: f64) -> Result<f64, String> {\n    Ok(a * (1.0 / 3.0))\n}\n";
    let plain = "pub fn share(a: f64) -> Result<f64, String> {\n    Ok(a / 3.0)\n}\n";
    let unit = unit("rules", "src/share.ts", source, Kind::Napi, port);
    let strict = unit.against(plain);
    assert!(strict.differ > 0 && !strict.passed, "{strict:?}");

    let manifest = unit.dir.join("blood-anything.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    json["float_tolerance"] = 1e-9.into();
    std::fs::write(&manifest, json.to_string()).unwrap();
    let loose = unit.against(plain);
    assert!(loose.passed && loose.within_rules > 0, "{loose:?}");
    assert!(
        loose.claims[0]
            .assumptions()
            .contains(&"float-tolerance:1e-9".to_string()),
        "{loose:?}"
    );
}

#[test]
fn a_commit_is_a_reference_with_its_own_helper_files() {
    if !common::have("node") {
        return;
    }
    let helped = "#[path = \"limits.rs\"]\nmod limits;\n\npub fn grade(score: f64) -> Result<String, String> {\n    let name = if score >= limits::TOP { \"A\" } else if score >= 60.0 { \"B\" } else { \"C\" };\n    Ok(name.into())\n}\n";
    let unit = grade("commit", GRADE);
    std::fs::write(unit.dir.join("src/port.rs"), helped).unwrap();
    let limits = unit.dir.join("src/limits.rs");
    std::fs::write(&limits, "pub const TOP: f64 = 90.0;\n").unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&*unit.repo)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false", "-c", "core.hooksPath="])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "plain"]);

    std::fs::write(&limits, "pub const TOP: f64 = 91.0;\n").unwrap();
    let report = unit.equiv(Reference::Commit("HEAD")).unwrap();
    assert!(report.differ > 0, "the helper changed: {report:?}");
    assert!(report.reference.starts_with("commit "), "{report:?}");

    std::fs::write(unit.dir.join("src/port.rs"), FAST_GRADE).unwrap();
    std::fs::remove_file(&limits).unwrap();
    let report = unit.equiv(Reference::Commit("HEAD")).unwrap();
    assert!(report.passed, "{report:?}");
    assert!(!limits.exists());

    for bad in ["no-such-branch", "--help", ""] {
        assert!(unit.equiv(Reference::Commit(bad)).is_err(), "{bad}");
    }
}

#[test]
fn a_class_is_compared_call_by_call() {
    if !common::have("node") {
        return;
    }
    let source = "export class Counter {\n  private n = 0\n  add(by: number): number {\n    this.n += by\n    return this.n\n  }\n}\n";
    let port = "/// Port of class `Counter`.\n#[derive(Default)]\npub struct Counter {\n    n: f64,\n}\n\nimpl Counter {\n    pub fn new() -> Result<Self, String> {\n        Ok(Self::default())\n    }\n\n    pub fn add(&mut self, by: f64) -> Result<f64, String> {\n        self.n += by;\n        Ok(self.n)\n    }\n}\n";
    let unit = unit("class", "src/counter.ts", source, Kind::Napi, port);
    let report = unit.against(port);
    assert!(report.passed && report.compared > 0, "{report:?}");
    let report = unit.against(&port.replace("Ok(self.n)", "Ok(by)"));
    assert!(report.differ > 0, "{report:?}");
    assert_eq!(report.mismatches[0]["fn"], "Counter");
}

#[test]
fn a_threshold_in_a_method_is_tried_by_equiv_and_by_the_hunt() {
    if !common::have("node") {
        return;
    }
    let source = "export class Meter {\n  private n = 0\n  add(by: number): string {\n    this.n += by\n    return this.n >= 777 ? 'high' : 'low'\n  }\n}\n";
    let port = "/// Port of class `Meter`.\npub struct Meter {\n    n: f64,\n}\n\nimpl Meter {\n    pub fn new() -> Result<Self, String> {\n        Ok(Self { n: 0.0 })\n    }\n\n    pub fn add(&mut self, by: f64) -> Result<String, String> {\n        self.n += by;\n        Ok(if self.n >= 777.0 { \"high\" } else { \"low\" }.to_string())\n    }\n}\n";
    let unit = unit("method", "src/meter.ts", source, Kind::Napi, port);
    let report = unit.against(&port.replace(">= 777.0", "> 777.0"));
    assert!(report.differ > 0 && !report.passed, "{report:?}");
    let report = unit.against(port);
    assert!(report.passed, "{report:?}");

    let before = unit.recording();
    let report = blood_anything::mutation::run(&unit.dir, 8, &[], true).unwrap();
    assert_eq!(report.surviving, 1, "{report:?}");
    let hunt = report.mutants[0].hunt.as_ref().unwrap();
    assert_eq!(hunt.outcome, Hunted::Found, "{report:?}");
    assert_eq!(unit.recording(), before);
    harness::build(&unit.dir).unwrap();
    let words = blood_anything::app::shell_split(&report.keep.unwrap()).unwrap();
    let out = common::cli().args(&words[1..]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(unit.recording().starts_with(&before));
    let again = blood_anything::mutation::run(&unit.dir, 8, &[], false).unwrap();
    assert_eq!((again.detected, again.surviving), (1, 0), "{again:?}");
}

#[test]
fn a_python_port_is_compared_too_and_the_sign_of_zero_counts() {
    if common::python().is_none() {
        return;
    }
    let source = "def grade(score: int) -> str:\n    if score >= 90:\n        return \"A\"\n    return \"B\"\n\n\ndef flip(x: float) -> float:\n    return -x\n";
    let port = "pub fn grade(score: i64) -> Result<String, String> {\n    Ok(if score >= 90 { \"A\" } else { \"B\" }.to_string())\n}\n\npub fn flip(x: f64) -> Result<f64, String> {\n    Ok(-x)\n}\n";
    let unit = unit("python", "src/grade.py", source, Kind::Pyo3, port);
    let report = unit.against(port);
    assert!(report.passed, "{report:?}");
    let report = unit.against(&port.replace(">= 90", "> 90"));
    assert_eq!(report.differ, 1, "{report:?}");
    assert_eq!(
        report.mismatches[0]["input"]["args"],
        serde_json::json!([90])
    );
    let report = unit.against(&port.replace("Ok(-x)", "Ok(0.0 - x)"));
    assert!(report.differ + report.within_rules > 0, "{report:?}");
}

#[test]
fn a_custom_batch_index_is_named_as_not_compared() {
    if !common::have("node") {
        return;
    }
    let source = "export function sum(a: number, b: number): number {\n  return a + b\n}\n";
    let port = "pub fn sum(a: f64, b: f64) -> Result<f64, String> {\n    Ok(a + b)\n}\n\npub struct SumIndex(Vec<f64>);\nimpl SumIndex {\n    pub fn new(items: Vec<f64>) -> Self {\n        Self(items)\n    }\n    pub fn run(&self, b: f64) -> Result<Vec<f64>, String> {\n        Ok(self.0.iter().map(|a| a + b).collect())\n    }\n}\n";
    let unit = unit("batch", "src/sum.ts", source, Kind::Napi, port);
    bridge::add_batches(&unit.dir, &["sum:a".into()]).unwrap();
    let report = unit.against(port);
    assert_eq!(report.claims[1].id(), "equiv-not-compared", "{report:?}");
    assert!(report.say.contains("1 batch function,"), "{}", report.say);
}

#[test]
fn what_cannot_be_compared_is_an_error_and_never_a_pass() {
    if !common::have("node") {
        return;
    }
    let unit = grade("errors", GRADE);
    let reference = unit.repo.join("reference.rs");
    let run = |args: &[&str], path: Option<&str>| {
        let mut cmd = common::cli();
        cmd.arg("equiv").arg(&unit.dir).args(args);
        if let Some(path) = path {
            cmd.env("PATH", path);
        }
        let out = cmd.output().unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned()
            + &String::from_utf8_lossy(&out.stdout);
        (out.status.code(), text)
    };
    let file = reference.to_str().unwrap();
    assert_eq!(run(&[], None).0, Some(2), "a reference is required");
    let (code, text) = run(&["--reference", file], None);
    assert!(
        code == Some(2) && text.contains("reading the reference"),
        "{text}"
    );
    std::fs::write(&reference, GRADE).unwrap();
    assert_eq!(
        run(&["--reference", file, "--base", "HEAD"], None).0,
        Some(2)
    );
    assert_eq!(run(&["--reference", file, "--cases", "0"], None).0, Some(2));
    let nowhere = unit.repo.join("empty");
    std::fs::create_dir(&nowhere).unwrap();
    let (code, text) = run(&["--reference", file], nowhere.to_str());
    assert!(code == Some(2) && text.contains("cargo"), "{code:?} {text}");
    std::fs::write(&reference, GRADE.replace("f64", "bool")).unwrap();
    let (code, text) = run(&["--reference", file], None);
    assert!(
        code == Some(2) && text.contains("does not compile"),
        "{text}"
    );

    let recording = unit.dir.join(CASES);
    let whole = std::fs::read_to_string(&recording).unwrap();
    std::fs::write(&reference, GRADE).unwrap();
    std::fs::write(&recording, format!("{whole}{{\"fn\":\"grade\",\"args\":[1")).unwrap();
    let (code, text) = run(&["--reference", file], None);
    assert!(
        code == Some(2) && text.contains(recording.canonical().unwrap().to_str().unwrap()),
        "{text}"
    );
    std::fs::write(&recording, whole).unwrap();

    let manifest = unit.dir.join("blood-anything.json");
    let wasm = std::fs::read_to_string(&manifest)
        .unwrap()
        .replace("\"napi\"", "\"wasm\"");
    std::fs::write(&manifest, wasm).unwrap();
    let (code, text) = run(&["--reference", file], None);
    assert!(code == Some(2) && text.contains("equiv supports"), "{text}");
}

#[test]
fn a_hunt_finds_the_input_for_a_survivor_and_recording_it_detects_the_change() {
    if !common::have("node") {
        return;
    }
    let same = GRADE.replace(
        "    Ok(\"C\".into())",
        "    if score.is_nan() && score.is_nan() {\n        return Ok(\"C\".into());\n    }\n    Ok(\"C\".into())",
    );
    let unit = grade_recorded_away_from_its_thresholds("hunt", &same);
    let before = unit.recording();
    let plain = blood_anything::mutation::run(&unit.dir, 8, &[], false).unwrap();
    assert_eq!((plain.surviving, plain.detected), (3, 0), "{plain:?}");
    assert!(plain.mutants.iter().all(|m| m.hunt.is_none()));

    let report = blood_anything::mutation::run(&unit.dir, 8, &[], true).unwrap();
    assert_eq!((report.surviving, report.detected), (3, 0), "{report:?}");
    let hunts: Vec<_> = report
        .mutants
        .iter()
        .map(|m| (m.status, m.hunt.as_ref().unwrap()))
        .collect();
    assert_eq!(
        hunts.iter().map(|(_, h)| h.outcome).collect::<Vec<_>>(),
        [Hunted::Found, Hunted::Found, Hunted::NotFound],
        "{report:?}"
    );
    assert!(!report.passed, "{report:?}");
    let file = PathBuf::from(report.hunt_inputs.clone().unwrap());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "{\"fn\":\"grade\",\"args\":[90.0]}\n{\"fn\":\"grade\",\"args\":[60.0]}\n"
    );
    assert_eq!(
        unit.recording(),
        before,
        "the recording is the user's to change"
    );
    let receipt = serde_json::to_string(&report).unwrap();
    assert!(!receipt.contains("\"args\""), "{receipt}");
    let text = blood_anything::mutation::text(&report);
    assert!(
        text.contains("fuzz") && !text.contains("equivalent"),
        "{text}"
    );

    harness::build(&unit.dir).unwrap();
    let keep = report.keep.unwrap();
    let words = blood_anything::app::shell_split(&keep).unwrap();
    let out = common::cli().args(&words[1..]).output().unwrap();
    assert!(out.status.success(), "{keep}: {out:?}");
    let after = unit.recording();
    assert!(after.starts_with(&before));
    assert_eq!(after.lines().count(), before.lines().count() + 2);

    let again = blood_anything::mutation::run(&unit.dir, 8, &[], true).unwrap();
    assert_eq!((again.detected, again.surviving), (2, 1), "{again:?}");
    assert_eq!(again.mutants[0].status, Status::Detected);
    assert!(again.hunt_inputs.is_none() && !file.exists(), "{again:?}");
}

#[test]
fn a_change_that_only_fails_is_not_called_told_apart() {
    if !common::have("node") {
        return;
    }
    let unit = grade("fails", GRADE);
    let variant = unit.repo.join("variant.rs");
    let panics = GRADE.replace(
        "    if score >= 60.0 {",
        "    assert!(score != 77.0);\n    if score >= 60.0 {",
    );
    std::fs::write(&variant, panics).unwrap();
    let report =
        blood_anything::mutation::run(&unit.dir, 1, std::slice::from_ref(&variant), true).unwrap();
    let hunt = report.mutants[0].hunt.as_ref().unwrap();
    assert_eq!(hunt.outcome, Hunted::OnlyFails, "{report:?}");
    assert_eq!(report.surviving, 1);
    assert!(Path::new(report.hunt_inputs.as_ref().unwrap()).is_file());
}

mod common;

use blood_anything::gate::{Check, GateOutcome};
use serde_json::{Value, json};
use std::process::Output;

const BASE: &[&str] = &["fmt", "clippy", "cargo test", "unsafe", "ported"];
const PORT: &[&str] = &[
    "runtime",
    "spawns",
    "tests",
    "error cases",
    "panics",
    "build",
    "coverage",
];

// Use the real serializer so changes to gate --json exercise the converter.
fn report(extra: &[&'static str], failed: &[&'static str]) -> Value {
    let checks = BASE
        .iter()
        .chain(extra)
        .map(|&name| {
            Check::new(
                name,
                !failed.contains(&name),
                "PRIVATE recorded input".into(),
            )
            .with_fix(Some("PRIVATE command".into()))
        })
        .collect();
    serde_json::to_value(GateOutcome {
        stamp: blood_anything::state::Stamp::of("0123456789abcdef".into(), "gate"),
        checks,
        failed: failed.to_vec(),
        passed: failed.is_empty(),
        notes: vec!["PRIVATE note".into()],
        ..GateOutcome::default()
    })
    .unwrap()
}

fn convert(input: &str) -> Output {
    let dir = common::Scratch::unique("gate-junit");
    let path = dir.join("gate.json");
    std::fs::write(&path, input).unwrap();
    let out = common::cli()
        .current_dir(&dir)
        .args(["gate", "--junit-from", "gate.json"])
        .output()
        .unwrap();
    assert!(!dir.join(".blood-anything").exists());
    out
}

#[test]
fn accepts_a_gate_report_saved_with_a_utf8_bom() {
    let input = report(&["lifted"], &[]).to_string();
    let plain = convert(&input);
    assert!(plain.status.success());
    let marked = convert(&format!("\u{feff}{input}"));
    assert!(marked.status.success(), "{:?}", marked.stderr);
    assert_eq!(marked.stdout, plain.stdout);
}

#[test]
fn reports_failure_by_name_without_replaying_or_leaking_details() {
    let value = report(
        &[PORT, &["recording", "api", "behavior"]].concat(),
        &["behavior"],
    );
    let out = convert(&value.to_string());
    assert!(out.status.success(), "{:?}", out.stderr);
    let xml = String::from_utf8(out.stdout).unwrap();
    assert!(xml.starts_with("<?xml"));
    assert!(xml.contains(r#"tests="15" failures="1" errors="0""#));
    assert_eq!(xml.matches("<testcase ").count(), 15);
    assert_eq!(xml.matches("<failure ").count(), 1);
    assert!(xml.contains(r#"name="behavior"><failure "#));
    assert!(!xml.contains("PRIVATE"));
    assert!(xml.ends_with("</testsuite>\n"));
}

#[test]
fn handles_lifted_crates_and_build_failures_without_inventing_replay() {
    let lifted = report(&["a & b < \"x\"> '", "lifted"], &[]);
    let out = convert(&lifted.to_string());
    assert!(out.status.success());
    let xml = String::from_utf8(out.stdout).unwrap();
    assert!(xml.contains(r#"tests="7" failures="0""#));
    assert!(xml.contains("a &amp; b &lt; &quot;x&quot;&gt; &apos;"));
    assert!(!xml.contains("<failure"));
    let build = report(PORT, &["clippy", "build"]);
    let out = convert(&build.to_string());
    assert!(out.status.success());
    let xml = String::from_utf8(out.stdout).unwrap();
    assert_eq!(xml.matches("<failure ").count(), 2);
    assert!(!xml.contains("behavior"));
    let missing = report(&[PORT, &["behavior"]].concat(), &["build", "behavior"]);
    assert!(convert(&missing.to_string()).status.success());
}

#[test]
fn rejects_partial_or_contradictory_results_before_writing_xml() {
    let green = report(
        &[PORT, &["recording", "api", "behavior", "held-out"]].concat(),
        &[],
    );
    let valid = green.to_string();
    assert!(convert(&valid).status.success());
    let mut invalid = vec![
        String::new(),
        valid[..valid.len() - 1].to_string(),
        format!("{valid}\n{valid}"),
        format!("{valid}{}", " ".repeat(8 * 1024 * 1024)),
        valid.replacen(r#""passed":true"#, r#""passed":false,"passed":true"#, 1),
        report(PORT, &[]).to_string(),
        report(&[PORT, &["api", "behavior", "held-out"]].concat(), &[]).to_string(),
        report(&[PORT, &["api", "behavior"]].concat(), &["behavior"]).to_string(),
        report(&[PORT, &["behavior"]].concat(), &["build"]).to_string(),
        report(
            &[PORT, &["recording", "api", "behavior"]].concat(),
            &["build", "behavior"],
        )
        .to_string(),
        report(
            &[PORT, &["recording", "api", "behavior", "held-out"]].concat(),
            &["behavior"],
        )
        .to_string(),
        report(&[PORT, &["batch", "behavior"]].concat(), &["behavior"]).to_string(),
        report(&[PORT, &["recording", "api", "behavior"]].concat(), &[]).to_string(),
    ];
    for (key, value) in [
        ("schema", json!("blood-anything/diff@1")),
        ("failed", json!(["fmt"])),
        ("checks", json!([])),
        ("comparison", Value::Null),
        ("notes", Value::Null),
        ("passed", json!(false)),
    ] {
        let mut bad = green.clone();
        bad[key] = value;
        invalid.push(bad.to_string());
    }
    for (key, value) in [
        ("name", json!("")),
        ("name", json!("a\0b")),
        ("name", json!("fmt")),
        ("passed", json!("PRIVATE")),
        ("passed", json!(false)),
        ("detail", Value::Null),
    ] {
        let mut bad = green.clone();
        bad["checks"][1][key] = value;
        invalid.push(bad.to_string());
    }
    let mut partial = green;
    partial["checks"][0]
        .as_object_mut()
        .unwrap()
        .remove("passed");
    invalid.push(partial.to_string());
    for (i, raw) in invalid.iter().enumerate() {
        let out = convert(raw);
        assert!(!out.status.success(), "accepted malformed report {i}");
        assert!(out.stdout.is_empty(), "partial XML for report {i}");
        assert!(!String::from_utf8_lossy(&out.stderr).contains("PRIVATE"));
    }
}

#[test]
fn replay_summaries_must_agree_with_the_checks() {
    let replay = [PORT, &["recording", "api", "behavior"]].concat();
    let full = [&replay[..], &["held-out"]].concat();
    let mut green = report(&full, &[]);
    green["behavior"] = json!({"matched": 3, "total": 3});
    green["progress"] = json!({"passing":3,"known_failing":0,"failing":0,"total":3,"listed":0});
    green["held_out"] = json!({"requested":50,"seed":42,"fresh":1,"explored":0,"perturbed":0,
        "accepted":0,"failed":0,"ill_typed":0});
    assert!(convert(&green.to_string()).status.success());

    let mut counts_only = green.clone();
    counts_only.as_object_mut().unwrap().remove("progress");
    assert!(convert(&counts_only.to_string()).status.success());
    for matched in [0, 4] {
        counts_only["behavior"]["matched"] = json!(matched);
        let out = convert(&counts_only.to_string());
        assert!(!out.status.success() && out.stdout.is_empty());
    }

    let mut mismatch = green.clone();
    mismatch["held_out"]["failed"] = json!(1);
    let mut red = report(&replay, &["behavior"]);
    red["progress"] = json!({"passing":2,"known_failing":0,"failing":1,"total":3,"listed":0});
    red["behavior"] = json!({"matched":2,"total":3});
    assert!(convert(&red.to_string()).status.success());
    let mut wrong = green.clone();
    wrong["progress"] = red["progress"].clone();
    wrong["behavior"] = red["behavior"].clone();
    red["held_out"] = green["held_out"].clone();
    for bad in [mismatch, wrong, red] {
        let out = convert(&bad.to_string());
        assert!(!out.status.success() && out.stdout.is_empty());
    }

    let mut known = report(&[&full[..], &["known failures"]].concat(), &[]);
    known["progress"] = json!({"passing":2,"known_failing":1,"failing":0,"total":3,"listed":1});
    known["behavior"] = json!({"matched":2,"total":3});
    assert!(convert(&known.to_string()).status.success());
    let mut missing_export = report(&full, &["held-out"]);
    missing_export["held_out"] = green["held_out"].clone();
    assert!(convert(&missing_export.to_string()).status.success());
}

#[test]
fn conversion_cannot_be_combined_with_running_a_gate() {
    let dir = common::Scratch::unique("gate-junit");
    let input = report(
        &[PORT, &["recording", "api", "behavior", "held-out"]].concat(),
        &[],
    );
    std::fs::write(dir.join("gate.json"), input.to_string()).unwrap();
    for flag in [
        "--history",
        "--json",
        "--json-events",
        "--held-out-cases=0",
        ".",
    ] {
        let out = common::cli()
            .current_dir(&dir)
            .args(["gate", "--junit-from", "gate.json", flag])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{flag}");
        assert!(
            !String::from_utf8_lossy(&out.stdout).contains("<testsuite"),
            "{flag}"
        );
    }
    assert!(!dir.join(".blood-anything").exists());
}

#[test]
fn a_check_that_did_not_run_is_skipped_and_not_a_passing_test() {
    let names = [PORT, &["recording", "api", "behavior"]].concat();
    let mut value = report(&names, &[]);
    let checks = value["checks"].as_array_mut().unwrap();
    for check in [
        Check::unsupported("held-out", "PRIVATE reason", "PRIVATE detail".into()),
        Check::not_run("budgets", "PRIVATE reason", "PRIVATE detail".into()),
        Check::warning("lockfile", "PRIVATE reason", "PRIVATE detail".into()),
    ] {
        checks.push(serde_json::to_value(check).unwrap());
    }
    let out = convert(&value.to_string());
    assert!(out.status.success(), "{:?}", out.stderr);
    let xml = String::from_utf8(out.stdout).unwrap();
    assert!(
        xml.contains(r#"tests="18" failures="0" errors="0" skipped="2""#),
        "{xml}"
    );
    assert!(
        xml.contains(r#"name="held-out"><skipped message="Gate check not supported here"/>"#),
        "{xml}"
    );
    assert!(
        xml.contains(r#"name="budgets"><skipped message="Gate check did not run"/>"#),
        "{xml}"
    );
    assert!(!xml.contains("PRIVATE"), "{xml}");

    let mut unknown = value.clone();
    unknown["checks"][0]["outcome"] = json!("excellent");
    let out = convert(&unknown.to_string());
    let xml = String::from_utf8(out.stdout).unwrap();
    assert!(xml.contains(r#"name="fmt"><skipped "#), "{xml}");

    let mut older = value.clone();
    for check in older["checks"].as_array_mut().unwrap() {
        check.as_object_mut().unwrap().remove("outcome");
    }
    let out = convert(&older.to_string());
    let xml = String::from_utf8(out.stdout).unwrap();
    assert!(xml.contains(r#"skipped="0""#), "{xml}");

    value["checks"][0]["outcome"] = json!("failed");
    let out = convert(&value.to_string());
    assert!(!out.status.success() && out.stdout.is_empty());
}

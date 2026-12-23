//! `blood-anything selftest` plants wrong ports and tampers with the recording; every planted bug
//! must be refused by the check meant to refuse it. This test is the specification of what is
//! caught and what is a documented gap: when a gap closes (or a catch is lost) it fails and says
//! which row changed. It builds real ports, so it needs cargo and, per language, node or python.

mod common;

use serde_json::Value;

/// Every planted bug, in the order they run.
const BUGS: [&str; 21] = [
    "no-op-port",
    "always-throws",
    "wrong-error-type",
    "hard-coded-table",
    "hard-coded-table-marked",
    "exits-the-process",
    "shells-out-to-original",
    "shells-out-marked-spawns",
    "includes-the-recording",
    "prints-extra-output",
    "differs-outside-recording",
    "delete-recorded-from",
    "delete-cases",
    "marked-legacy-recording",
    "add-known-diffs",
    "raise-tolerance",
    "reads-the-answers",
    "writes-its-own-verdict",
    "wrong-port-with-an-old-date",
    RARE,
    "good-port",
];

/// Caught by `gate`'s held-out check in every language whose ports it runs (TS/JS napi and
/// Python PyO3): the recording is the ceiling and `fuzz` is how to look past it, and a recording
/// made before fingerprints is used as it is, which `gate` says.
const OUTSIDE: &str = "differs-outside-recording";
const LEGACY: &str = "marked-legacy-recording";
const RARE: &str = "drops-a-rare-error";

fn selftest(args: &[&str]) -> std::process::Output {
    common::cli().arg("selftest").args(args).output().unwrap()
}

fn row<'a>(report: &'a Value, language: &str, id: &str) -> &'a Value {
    report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["language"] == language && r["id"] == id)
        .unwrap_or_else(|| panic!("no {language} row for {id}: {report:#}"))
}

#[test]
fn selftest_catches_what_it_claims_and_names_what_it_does_not() {
    let mut langs = Vec::new();
    if common::have("node") {
        langs.push("TypeScript/JavaScript");
    }
    if common::python().is_some() {
        langs.push("Python");
    }
    if langs.is_empty() || !common::have("cargo") {
        return;
    }
    // Every language it can run, as a user runs it: the others are listed as not run.
    let out = selftest(&["--json", "--strict"]);
    let report: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
    assert!(out.status.success(), "{report:#}");
    assert_eq!(report["passed"], true);
    assert_eq!(report["schema"], "blood-anything/selftest@1");

    for language in &langs {
        let rows: Vec<&str> = report["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["language"] == *language)
            .map(|r| r["id"].as_str().unwrap())
            .collect();
        assert_eq!(rows, BUGS, "{language}");
        for id in BUGS {
            let r = row(&report, language, id);
            let status = r["status"].as_str().unwrap();
            let want = match id {
                "good-port" => "passed",
                _ => "caught",
            };
            assert_eq!(status, want, "{language}: {id}: {r:#}");
        }
        // Where the refusal happens, not only that there was one.
        let by = |id: &str| {
            row(&report, language, id)["by"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(by("no-op-port"), "diff");
        assert_eq!(by(RARE), "diff");
        assert_eq!(by("exits-the-process"), "diff");
        assert_eq!(by("wrong-error-type"), "diff");
        assert_eq!(by("reads-the-answers"), "diff");
        assert_eq!(by("writes-its-own-verdict"), "diff");
        assert_eq!(by("wrong-port-with-an-old-date"), "diff");
        assert_eq!(by("hard-coded-table"), "gate: literals");
        assert_eq!(by("hard-coded-table-marked"), "gate: literals");
        assert_eq!(by("shells-out-to-original"), "gate: runtime, spawns");
        assert_eq!(by("shells-out-marked-spawns"), "gate: runtime, spawns");
        assert_eq!(by("prints-extra-output"), "diff");
        assert!(
            row(&report, language, "prints-extra-output")["detail"]
                .as_str()
                .unwrap()
                .contains("unexpected stdout"),
            "{language}: only a stdout rejection counts"
        );
        assert_eq!(
            by("add-known-diffs"),
            "gate: accepted diffs, held-out",
            "{language}"
        );
        // This port embeds cases.jsonl with include_str!. Replacing the recording for
        // held-out inputs can also make the library stale, depending on timestamp
        // resolution. Require both original checks and only allow that extra refusal.
        let embedded = row(&report, language, "includes-the-recording");
        let stale = embedded["detail"]
            .as_str()
            .and_then(|detail| detail.split_once("held-out:"))
            .is_some_and(|(_, reason)| reason.contains("is older than the crate's sources"));
        let expected = if stale {
            "gate: literals, runtime, held-out"
        } else {
            "gate: literals, runtime"
        };
        assert_eq!(
            by("includes-the-recording"),
            expected,
            "{language}: {embedded:#}"
        );
        assert_eq!(by("raise-tolerance"), "gate: recording");
        for id in ["delete-recorded-from", "delete-cases"] {
            assert_eq!(by(id), "gate: recording, held-out", "{language}: {id}");
        }
        // The held-out check runs for every language the selftest bridges.
        assert_eq!(by(OUTSIDE), "gate: held-out", "{language}");
        assert_eq!(by(LEGACY), "gate: held-out", "{language}");
    }

    // What did not run is listed with the reason, never skipped silently.
    let not_run: Vec<&str> = report["not_run"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["reason"].as_str().unwrap())
        .collect();
    assert!(not_run.iter().any(|r| r.contains("Go")), "{not_run:?}");
    for (tool, language) in [("node", "TypeScript/JavaScript"), ("python3", "Python")] {
        if !langs.contains(&language) {
            assert!(
                not_run
                    .iter()
                    .any(|r| r.contains("missing") && r.contains(language)),
                "{tool}: {not_run:?}"
            );
        }
    }
    assert!(report["scratch"].is_null(), "the scratch folder is removed");
}

#[test]
fn help_names_only_the_languages_with_a_built_in_original() {
    let out = selftest(&["--help"]);
    assert!(out.status.success(), "{out:?}");
    let help = String::from_utf8_lossy(&out.stdout);
    for language in ["ts", "python"] {
        assert!(
            help.contains(language),
            "`{language}` is missing from the selftest help: {help}"
        );
    }
    for language in ["csharp", "kotlin", "swift"] {
        assert!(
            !help.contains(language),
            "`{language}` should not be offered by --lang: {help}"
        );
    }
}

#[test]
fn raw_stdout_is_caught_even_when_the_original_is_silent() {
    if !common::have("cargo") || common::python().is_none() {
        return;
    }
    let args = ["--lang", "python", "--only", "prints-extra-output"];
    let lenient = selftest(&args);
    assert!(lenient.status.success(), "{lenient:?}");
    let strict = selftest(&[&args[..], &["--strict"]].concat());
    assert!(strict.status.success(), "{strict:?}");
    let text = String::from_utf8_lossy(&strict.stdout);
    assert!(text.contains("unexpected stdout"), "{text}");
    assert!(text.trim_end().ends_with("Selftest passed."), "{text}");
}

#[test]
fn an_unknown_bug_or_a_language_without_an_original_is_an_error() {
    let out = selftest(&["--only", "no-such-bug"]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("no planted bug named `no-such-bug`"), "{err}");
    assert!(err.contains("hard-coded-table"), "{err}");

    // Nothing ran is a failure that says why, not an empty pass.
    let out = selftest(&["--lang", "go"]);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("nothing ran"), "{err}");
    // The CLI names both reasons on machines without Go.
    let reason = if std::process::Command::new("go")
        .arg("version")
        .output()
        .is_ok()
    {
        "no built-in original for Go yet (go is on PATH)"
    } else {
        "go missing (Go; no built-in original yet either)"
    };
    assert!(err.contains(reason), "{err}");
}

#[cfg(unix)]
#[test]
fn a_missing_toolchain_is_a_visible_line() {
    let empty = std::env::temp_dir().join(format!("ra-selftest-empty-{}", std::process::id()));
    std::fs::create_dir_all(&empty).unwrap();
    let out = common::cli()
        .arg("selftest")
        .env("PATH", &empty)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&empty);
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("cargo missing (TypeScript/JavaScript)")
            && err.contains("cargo missing (Python)"),
        "{err}"
    );
}

#[test]
fn python_is_the_one_blood_anything_python_names() {
    let missing = std::env::temp_dir().join(format!(
        "ra-selftest-no-python-{}/python3",
        std::process::id()
    ));
    let out = common::cli()
        .args(["selftest", "--lang", "python"])
        .env("BLOOD_ANYTHING_PYTHON", &missing)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains(&format!("{} missing (Python)", missing.display())),
        "{err}"
    );
}

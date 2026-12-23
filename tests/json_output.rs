//! What tools read from `--json`: results carry the time and the port version where applicable,
//! `map` says which units are on, `clean` says why it removed nothing, a failure under `--json` is
//! JSON on stdout, and `--version --json` lists the schemas. The gate's saved result, its events
//! and `report.json` need a recorded port; they are checked where one is built, in `tests/fuzz.rs`
//! and `tests/report.rs`.

mod common;

use std::path::{Path, PathBuf};
use std::process::Output;

use blood_anything::walk::Canonical;
use blood_anything::{bridge, state};
use serde_json::Value;

fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            copy_tree(&path, &to.join(entry.file_name()));
        } else {
            std::fs::copy(&path, to.join(entry.file_name())).unwrap();
        }
    }
}

fn bridged(name: &str) -> (PathBuf, PathBuf) {
    let repo =
        std::env::temp_dir().join(format!("blood-anything-json-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    copy_tree(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mini"),
        &repo,
    );
    let repo = repo.canonical().unwrap();
    let crate_dir = repo.join("blood/util-blood");
    bridge::bridge(&bridge::Options {
        root: &repo,
        unit: "packages/a/src/util.ts",
        kind: None,
        out: Some(crate_dir.clone()),
        name: None,
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    // A stand-in for the built module: `enable` loads it before it edits a file.
    std::fs::write(
        crate_dir.join("index.cjs"),
        "exports.rangeOf = () => 0\nexports.words = () => 0\nexports.count = () => 0\n",
    )
    .unwrap();
    (repo, crate_dir)
}

fn run(args: &[&str], path: Option<&Path>) -> Output {
    let mut cmd = common::cli();
    cmd.args(args);
    if let Some(p) = path {
        cmd.arg(p);
    }
    cmd.output().unwrap()
}

fn json(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stdout)))
}

fn map(repo: &Path) -> Value {
    let out = run(&["map", "--json"], Some(repo));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    json(&out)
}

fn is_time(v: &Value) -> bool {
    regex::Regex::new(r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
        .unwrap()
        .is_match(v.as_str().unwrap_or_default())
}

#[test]
fn version_json_lists_the_schema_of_every_output() {
    let out = run(&["--version", "--json"], None);
    assert!(out.status.success());
    let v = json(&out);
    assert_eq!(v["name"], "blood-anything");
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    let schemas = v["schemas"].as_object().expect("schema map");
    for command in state::SCHEMAS {
        assert_eq!(schemas[command], state::schema(command), "{command}");
    }
    assert_eq!(
        schemas.get("worth-it").and_then(|v| v.as_str()),
        Some("blood-anything/worth-it@1"),
        "`worth-it --json` prints a schema and `--version --json` must advertise it"
    );

    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mini");
    let analysis = run(&["analyze", "--json"], Some(&fixture));
    assert!(
        analysis.status.success(),
        "{}",
        String::from_utf8_lossy(&analysis.stderr)
    );
    let analysis = json(&analysis);
    let analysis_schema = analysis["schema"].as_str().expect("analyze schema");
    assert_eq!(schemas["analyze"], analysis_schema);
    assert_eq!(schemas.len(), state::SCHEMAS.len());

    for args in [["-V", "--json"], ["--json", "-V"]] {
        let short = run(&args, None);
        assert!(
            short.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&short.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&short.stdout),
            String::from_utf8_lossy(&out.stdout),
            "{args:?}"
        );
    }

    for flag in ["--version", "-V"] {
        let plain = run(&[flag], None);
        assert!(plain.status.success(), "{flag}");
        assert_eq!(
            String::from_utf8_lossy(&plain.stdout).trim(),
            format!("blood-anything {}", env!("CARGO_PKG_VERSION")),
            "{flag}"
        );
    }
}

#[test]
fn spec_approve_json_uses_its_advertised_schema() {
    let root = common::Scratch::new(std::env::temp_dir().join(format!(
        "blood-anything-json-spec-approve-{}",
        std::process::id()
    )));
    let app = root.join("greet");
    let new = run(&["new"], Some(&app));
    assert!(new.status.success(), "{new:?}");

    let out = run(&["spec", "approve", "--json"], Some(&app));
    assert!(out.status.success(), "{out:?}");
    let approval = json(&out);
    let version = json(&run(&["--version", "--json"], None));
    assert_eq!(approval["schema"], "blood-anything/spec-approve@1");
    assert_eq!(approval["schema"], version["schemas"]["spec-approve"]);

    let saved: Value =
        serde_json::from_slice(&std::fs::read(app.join(blood_anything::spec::APPROVED)).unwrap())
            .unwrap();
    assert_eq!(saved["schema"], "blood-anything/spec-approved@1");
    assert_eq!(saved["schema"], version["schemas"]["spec-approved"]);
}

#[test]
fn map_says_which_units_are_on_and_which_port_version_it_saw() {
    let (repo, crate_dir) = bridged("map");
    let before = map(&repo);
    assert_eq!(before["schema"], "blood-anything/map@1");
    let port = &before["ports"][0];
    assert_eq!(port["language"], "ts");
    assert_eq!(port["language_name"], "TypeScript/JavaScript");
    assert_eq!(port["enabled"], false);
    let version = port["port"].as_str().unwrap().to_string();
    assert_eq!(version.len(), 16);
    assert!(port.get("last_gate").is_none());

    // `enable` loads the module before it says On: a stand-in takes the place of the build.
    std::fs::write(
        crate_dir.join("index.cjs"),
        "exports.rangeOf = () => 0\nexports.words = () => 0\nexports.count = () => 0\n",
    )
    .unwrap();
    let on = run(&["enable", "--force", "--json"], Some(&crate_dir));
    assert!(
        on.status.success(),
        "{}",
        String::from_utf8_lossy(&on.stderr)
    );
    let on = json(&on);
    assert_eq!(on["schema"], "blood-anything/enable@1");
    assert!(is_time(&on["at"]), "{on}");
    assert_eq!(map(&repo)["ports"][0]["enabled"], true);

    let port_rs = crate_dir.join("src/port.rs");
    let text = std::fs::read_to_string(&port_rs).unwrap();
    std::fs::write(&port_rs, text + "\n// changed\n").unwrap();
    let after = map(&repo);
    assert_ne!(
        after["ports"][0]["port"], version,
        "editing port.rs is a new port version"
    );

    let off = json(&run(&["disable", "--json"], Some(&crate_dir)));
    assert_eq!(off["schema"], "blood-anything/disable@1");
    assert_eq!(map(&repo)["ports"][0]["enabled"], false);
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn a_failure_under_json_from_usage_is_json_on_stdout() {
    for args in [
        vec!["gate", "--json", "--held-out-cases", "many"],
        vec!["analyze", ".", "--json", "--lang", "klingon"],
    ] {
        let out = run(&args, None);
        assert_eq!(out.status.code(), Some(2));
        let v = json(&out);
        assert_eq!(v["schema"], "blood-anything/error@1");
        assert_eq!(v["error"]["code"], "usage");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(
            v["error"]["message"],
            stderr
                .lines()
                .next()
                .unwrap()
                .strip_prefix("error: ")
                .unwrap()
        );
        let plain: Vec<_> = args.into_iter().filter(|arg| *arg != "--json").collect();
        let out = run(&plain, None);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty(), "without --json stdout stays empty");
    }

    let out = run(&["app", "wire", "--json"], None);
    assert_eq!(out.status.code(), Some(2));
    let v = json(&out);
    assert_eq!(v["schema"], "blood-anything/error@1");
    assert_eq!(v["error"]["code"], "usage");
    let message = v["error"]["message"].as_str().unwrap();
    assert!(message.contains("<REPO>"), "{message}");
    assert!(message.contains("<UNIT>"), "{message}");
    let plain = run(&["app", "wire"], None);
    assert_eq!(plain.status.code(), Some(2));
    assert!(plain.stdout.is_empty(), "without --json stdout stays empty");
}

#[test]
fn a_failure_under_json_is_json_on_stdout() {
    for args in [["gate", "--json"], ["diff", "--json"], ["cases", "--json"]] {
        let out = run(&args, Some(Path::new("/no/such/blood-anything-crate")));
        assert_eq!(out.status.code(), Some(2));
        let v = json(&out);
        assert_eq!(v["schema"], "blood-anything/error@1");
        assert_eq!(v["error"]["code"], "not_bridged", "{args:?}: {v}");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("blood-anything bridge")
        );
        assert!(String::from_utf8_lossy(&out.stderr).starts_with("error: "));
    }
    let plain = run(&["gate"], Some(Path::new("/no/such/blood-anything-crate")));
    assert!(plain.stdout.is_empty(), "without --json stdout stays empty");
}

/// `clean` leaves a folder `CARGO_TARGET_DIR` names alone and asks for `--force` in words. The
/// JSON said `"removed": false` with nothing saying why, so a refused run and a `--dry-run`
/// measurement came out byte for byte the same and both exited 0 (#1613).
#[test]
fn clean_json_says_why_it_removed_nothing() {
    let scratch = common::Scratch::new(
        std::env::temp_dir().join(format!("blood-anything-json-clean-{}", std::process::id())),
    );
    let shared = scratch.join("shared");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("file"), "x").unwrap();

    // `CARGO_TARGET_DIR` in the child only: it decides the folder `clean` works on.
    let clean = |flags: &[&str]| -> Output {
        let mut cmd = common::cli();
        cmd.arg("clean")
            .args(flags)
            .env("CARGO_TARGET_DIR", &shared);
        cmd.output().unwrap()
    };

    let out = clean(&["--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let refused = json(&out);
    assert_eq!(refused["removed"], false, "{refused}");
    assert_eq!(refused["from_env"], true, "{refused}");
    assert_eq!(refused["dry_run"], false, "{refused}");
    assert_eq!(refused["next"], "blood-anything clean --force", "{refused}");
    assert!(shared.join("file").is_file(), "the file was left alone");

    let out = clean(&[]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    let bytes = refused["bytes"].as_u64().unwrap();
    assert_eq!(
        text.trim_end_matches('\n'),
        format!(
            "{} ({}) is CARGO_TARGET_DIR, which other cargo projects may share; pass --force to remove it",
            shared.display(),
            blood_anything::cache::human(bytes)
        ),
        "the text names the reason the JSON now carries"
    );

    let measured = json(&clean(&["--dry-run", "--json"]));
    assert_eq!(measured["dry_run"], true, "{measured}");
    assert!(measured.get("next").is_none(), "{measured}");
    let text = clean(&["--dry-run"]);
    assert!(text.status.success());
    assert_eq!(
        String::from_utf8_lossy(&text.stdout).trim_end_matches('\n'),
        format!(
            "would remove {} ({})",
            shared.display(),
            blood_anything::cache::human(bytes)
        ),
    );
    assert!(shared.join("file").is_file(), "a dry run removes nothing");

    let forced = json(&clean(&["--force", "--json"]));
    assert_eq!(forced["removed"], true, "{forced}");
    assert!(forced.get("next").is_none(), "removed, so nothing is next");
    assert!(!shared.join("file").exists(), "the file is gone");
}

#[test]
fn result_failures_emit_error_json_on_stdout() {
    let usage = run(&["result"], None);
    assert_eq!(usage.status.code(), Some(2));
    let v = json(&usage);
    assert_eq!(v["schema"], "blood-anything/error@1");
    assert_eq!(v["error"]["code"], "usage");

    let scratch = common::Scratch::new(
        std::env::temp_dir().join(format!("blood-anything-json-result-{}", std::process::id())),
    );
    let mut cmd = common::cli();
    cmd.args(["result", &"c".repeat(64)])
        .env("HOME", &scratch.0)
        .env("XDG_CACHE_HOME", &scratch.0)
        .env("LOCALAPPDATA", &scratch.0)
        .env("USERPROFILE", &scratch.0);
    let missing = cmd.output().unwrap();
    assert_eq!(missing.status.code(), Some(2));
    let v = json(&missing);
    assert_eq!(v["schema"], "blood-anything/error@1");
    assert_eq!(v["error"]["code"], "result_not_kept", "{v}");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("no kept result"),
        "{v}"
    );

    let help = run(&["result", "--help"], None);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("delivery.result_id"));
}

#[test]
fn cases_summarizes_a_recording_per_function() {
    let dir = std::env::temp_dir().join(format!("blood-anything-cases-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("cases.jsonl"),
        concat!(
            "{\"fn\":\"f\",\"args\":[\"a\",1],\"ok\":2}\n",
            "{\"fn\":\"f\",\"args\":[{\"$utf16\":[55357]},1],\"error\":\"boom\"}\n",
        ),
    )
    .unwrap();
    let out = run(&["cases", "--json", "--stats"], Some(&dir));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v = json(&out);
    assert_eq!(v["cases"], 2);
    let f = &v["functions"][0];
    assert_eq!(
        (f["name"].as_str(), f["threw"].as_u64()),
        (Some("f"), Some(1))
    );
    assert_eq!(
        v["stats"][0]["args"][0],
        serde_json::json!({"string": 1, "$utf16": 1})
    );
    let text = run(&["cases"], Some(&dir));
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("f: 2 cases, 1 threw (50%)"), "{text}");
    let text = run(&["cases", "--stats"], Some(&dir));
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(text.contains("args[0]: $utf16 1, string 1"), "{text}");
    assert_eq!(f["sources"], serde_json::json!({"unknown": 2}));
    let out = run(&["cases", "--minimize", "--json"], Some(&dir));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v = json(&out);
    assert_eq!(v["schema"], "blood-anything/minimize@1");
    assert_eq!(
        (v["cases"].as_u64(), v["written"].as_bool()),
        (Some(2), Some(false))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn analyze_json_warns_about_a_ported_function_that_logs_or_warns() {
    let repo = std::env::temp_dir().join(format!(
        "blood-anything-json-logging-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(repo.join("py/pkg")).unwrap();
    std::fs::create_dir_all(repo.join("ts/src")).unwrap();
    std::fs::write(
        repo.join("py/pkg/conf.py"),
        "import logging\nimport os\nimport warnings\n\n\
         logger = logging.getLogger(__name__)\n\n\n\
         def parse_config(text: str) -> dict:\n    logging.info('parsing %s', text)\n    return {'k': text}\n\n\n\
         def via_logger(n: int) -> int:\n    logger.debug('n=%d', n)\n    return n * 2\n\n\n\
         def deprecated(n: int) -> int:\n    warnings.warn('old', DeprecationWarning)\n    return n - 1\n\n\n\
         def logs_and_reads_env(n: int) -> str:\n    logger.info('n')\n    return os.environ['HOME']\n\n\n\
         def plain(n: int) -> int:\n    return n\n",
    )
    .unwrap();
    std::fs::write(
        repo.join("ts/package.json"),
        r#"{"name":"warns","version":"1.0.0","type":"module"}"#,
    )
    .unwrap();
    std::fs::write(
        repo.join("ts/src/sum.ts"),
        "export function deprecatedSum(a: number, b: number): number {\n  \
         process.emitWarning('deprecatedSum is deprecated', 'DeprecationWarning');\n  return a + b;\n}\n\n\
         export function plain(n: number): number {\n  return n;\n}\n",
    )
    .unwrap();
    let notes = |dir: &str| -> Vec<String> {
        let out = run(&["analyze", "--json"], Some(&repo.join(dir)));
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        json(&out)["units"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|u| u["notes"].as_array().unwrap().clone())
            .map(|n| n.as_str().unwrap().to_string())
            .collect()
    };
    let py = notes("py");
    let about = |notes: &[String], name: &str| -> Vec<String> {
        notes
            .iter()
            .filter(|n| n.starts_with(&format!("`{name}` ")))
            .cloned()
            .collect()
    };
    for name in ["parse_config", "via_logger"] {
        assert_eq!(
            about(&py, name),
            [format!(
                "`{name}` logs through `logging`: the port's log lines won't reach Python's \
                 logging handlers unless you forward them."
            )],
            "{py:?}"
        );
    }
    let deprecated = about(&py, "deprecated");
    assert_eq!(deprecated.len(), 1, "{py:?}");
    assert!(deprecated[0].contains("`warnings.warn`") && deprecated[0].contains("`-W error`"));
    assert!(about(&py, "logs_and_reads_env").is_empty(), "{py:?}");
    assert!(about(&py, "plain").is_empty(), "{py:?}");

    let ts = notes("ts");
    let sum = about(&ts, "deprecatedSum");
    assert_eq!(sum.len(), 1, "{ts:?}");
    assert!(sum[0].contains("`process.emitWarning`") && sum[0].contains("`--throw-deprecation`"));
    assert!(about(&ts, "plain").is_empty(), "{ts:?}");

    let text = run(&["analyze"], Some(&repo.join("py")));
    assert!(
        String::from_utf8_lossy(&text.stdout)
            .contains("- `parse_config` logs through `logging`: the port's log lines"),
        "{}",
        String::from_utf8_lossy(&text.stdout)
    );

    let py_root = repo.join("py");
    let outcome = bridge::bridge(&bridge::Options {
        root: &py_root,
        unit: "pkg/conf.py",
        kind: None,
        out: Some(repo.join("py-blood")),
        name: None,
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    assert!(
        outcome.exports.iter().any(|e| e == "via_logger"),
        "{:?}",
        outcome.exports
    );
    assert!(
        !outcome.exports.iter().any(|e| e == "logs_and_reads_env"),
        "{:?}",
        outcome.exports
    );
    assert_eq!(
        about(&outcome.notes, "via_logger").len(),
        1,
        "{:?}",
        outcome.notes
    );
    assert!(
        about(&outcome.notes, "plain").is_empty(),
        "{:?}",
        outcome.notes
    );
    let _ = std::fs::remove_dir_all(&repo);
}

#[test]
fn bench_compare_joins_saved_reports_without_a_crate() {
    let dir = common::Scratch::unique("bench-compare");
    let compare = |args: &[&str]| {
        common::cli()
            .current_dir(&dir)
            .args(["bench", "--compare", "old.json", "new.json"])
            .args(args)
            .output()
            .unwrap()
    };
    let old = r#"[
        {"fn":"gone","cases":1,"original_ns":50,"rust_ns":20,"speedup":2.5},
        {"fn":"parse","cases":3,"original_ns":160,"rust_ns":80,"speedup":2}
    ]"#;
    std::fs::write(dir.join("old.json"), old).unwrap();
    let after = dir.join("new.json");
    std::fs::write(
        &after,
        r#"[
        {"fn":"parse","cases":3,"original_ns":200,"rust_ns":100,"speedup":2},
        {"fn":"new","cases":3,"original_ns":100,"rust_ns":50,"speedup":2}
    ]"#,
    )
    .unwrap();
    let out = compare(&["--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rows = json(&out);
    assert_eq!(rows[0]["status"], "removed");
    assert_eq!(rows[1]["status"], "added");
    assert_eq!(rows[2]["fn"], "parse");
    assert_eq!(rows[2]["change_pct"], 25.0);
    assert_eq!(rows[2]["before"]["original_ns"], 160.0);
    assert_eq!(rows[2]["after"]["rust_ns"], 100.0);
    assert!(rows[0].get("change_pct").is_none());
    let text = String::from_utf8(compare(&[]).stdout).unwrap();
    assert!(text.contains("+25.0%") && text.contains("parse"), "{text}");
    assert!(!dir.join(".blood-anything").exists());
    for arg in [
        "--baseline",
        "--counts",
        "--explain",
        "--instructions",
        "--min-ms=50",
        ".",
    ] {
        assert!(!compare(&[arg]).status.success(), "{arg}");
    }
    // A non-finite timing is saved as null. Keep the unaffected function
    // comparable and preserve the original null for machine readers.
    for field in ["rust_ns", "original_ns", "speedup"] {
        let mut saved: Value = serde_json::from_str(old).unwrap();
        saved[0][field] = Value::Null;
        std::fs::write(&after, saved.to_string()).unwrap();
        let rows = json(&compare(&["--json"]));
        assert_eq!(rows[0]["status"], "invalid_time");
        assert!(rows[0]["after"][field].is_null());
        assert!(rows[0].get("change_pct").is_none());
        assert_eq!(rows[1]["status"], "compared");
        saved[0].as_object_mut().unwrap().remove(field);
        std::fs::write(&after, saved.to_string()).unwrap();
        assert!(!compare(&["--json"]).status.success());
    }
    // A benchmark can skip every function if the port exports none of them.
    std::fs::write(&after, "[]").unwrap();
    let one_empty = compare(&["--json"]);
    let warning = String::from_utf8_lossy(&one_empty.stderr);
    assert!(warning.contains("after benchmark report contains no functions"));
    assert!(!warning.contains("before benchmark report"));
    let removed = json(&one_empty);
    assert_eq!(removed[0]["status"], "removed");
    assert_eq!(removed[1]["status"], "removed");
    std::fs::write(dir.join("old.json"), "[]").unwrap();
    let both_empty = compare(&["--json"]);
    assert_eq!(json(&both_empty), serde_json::json!([]));
    let warnings = String::from_utf8_lossy(&both_empty.stderr);
    assert!(warnings.contains("before benchmark report"));
    assert!(warnings.contains("after benchmark report"));

    let named = old.replace("gone", r"load\nextra\u001b[0m");
    std::fs::write(&after, named).unwrap();
    let added = json(&compare(&["--json"]));
    assert_eq!(added[0]["status"], "added");
    assert_eq!(added[0]["fn"], "load\nextra\u{1b}[0m");
    assert_eq!(added[1]["status"], "added");
    let text = String::from_utf8(compare(&[]).stdout).unwrap();
    assert!(text.contains(r"load\nextra"));
    assert!(!text.contains('\u{1b}'));

    for bad in [
        "broken",
        r#"[{"fn":"x","cases":1,"original_ns":42}]"#,
        &old.replace("gone", "parse"),
    ] {
        std::fs::write(&after, bad).unwrap();
        let out = compare(&["--json"]);
        assert_eq!(out.status.code(), Some(2));
        assert!(
            json(&out)["error"]["message"]
                .as_str()
                .unwrap()
                .contains("new.json")
        );
    }
}

#[test]
fn bench_compare_names_a_one_case_function_in_the_singular() {
    let dir = common::Scratch::unique("bench-compare-one-case");
    let row = r#"[{"fn":"parse","cases":1,"original_ns":10,"rust_ns":5,"speedup":2}]"#;
    std::fs::write(dir.join("old.json"), row).unwrap();
    std::fs::write(dir.join("new.json"), row).unwrap();
    let out = common::cli()
        .current_dir(&dir)
        .args(["bench", "--compare", "old.json", "new.json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("1 case, Blood 5.00 ns, original 10.00 ns"),
        "{text}"
    );
    assert!(!text.contains("1 cases"), "{text}");
}

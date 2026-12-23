use super::*;
use crate::bridge;
use serde_json::json;

#[test]
fn changes_one_expression_at_a_time_in_source_order() {
    let src = r#"
// Π is a multibyte character. Ignore comments like x != y.
fn compute(a: f64, b: f64) -> bool {
    println!("a + b");
    a + b <= b && a != b
}
#[cfg(test)] mod tests { fn dummy() -> bool { true } }
#[test] fn test() { let _ = 1 - 2; }
"#;
    let changes = edits::plan("src/port.rs", src, 64, &[]).unwrap();
    assert_eq!(changes.len(), 4);
    for (change, expected) in changes.iter().zip([
        "a - b <= b && a != b",
        "a + b < b && a != b",
        "a + b <= b || a != b",
        "a + b <= b && a == b",
    ]) {
        assert_eq!(
            change.apply(src),
            src.replace("a + b <= b && a != b", expected)
        );
    }
    let bounded = edits::plan("src/port.rs", src, 1, &[]).unwrap();
    assert_eq!(bounded.len(), 1);
    assert_eq!(bounded[0].apply(src), changes[0].apply(src));
    assert!(edits::plan("src/port.rs", src, 0, &[]).is_err());
    assert!(edits::plan("src/port.rs", src, 65, &[]).is_err());
    assert!(edits::plan("src/port.rs", "fn f() { /* a + b */ }", 1, &[]).is_err());
}

#[test]
fn chained_calls_spend_the_budget_on_the_receiver_before_the_method_and_arguments() {
    let src = "fn f(x:f64,y:f64)->f64 { x.min(y.floor()).ceil() }";
    let expected = [
        "x.max(y.floor()).ceil()",
        "x.min(y.ceil()).ceil()",
        "x.min(y.floor()).floor()",
    ];
    for limit in 1..=expected.len() {
        let changes = edits::plan("src/port.rs", src, limit, &[]).unwrap();
        assert_eq!(changes.len(), limit);
        for (change, wanted) in changes.iter().zip(expected) {
            assert_eq!(
                change.apply(src),
                src.replace("x.min(y.floor()).ceil()", wanted)
            );
        }
    }
}

#[test]
fn the_budget_skips_test_only_conditions_and_type_level_expressions() {
    let src = r#"
#[cfg(all(test, unix))] mod tests { fn ignored() { let _ = 9 - 2; } }
#[cfg(any(test, all(windows, test)))] fn helper() { let _ = 2 * 3; }
struct S;
#[cfg(not(not(test)))] impl S { fn ignored() { let _ = 3 / 2; } }
#[cfg(any(test, unix))]
fn production(x: usize) -> usize {
    let _: [u8; 1 + 1] = [0, 0];
    let _ = std::mem::size_of::<[u8; 2 + 2]>();
    x + 1
}
#[cfg(not(test))] fn other(y: usize) -> usize { y + 2 }
"#;
    let first = edits::plan("src/port.rs", src, 1, &[]).unwrap();
    assert_eq!(first[0].apply(src), src.replace("x + 1", "x - 1"));
    let all = edits::plan("src/port.rs", src, 64, &[]).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].apply(src), src.replace("y + 2", "y - 2"));
}

#[test]
fn test_only_initializers_and_traits_leave_the_budget_for_production_code() {
    let src = r#"
#[cfg(test)] const TEST: bool = true;
#[cfg(all(unix, test))] static DEBUG: bool = false;
#[cfg(test)] trait TestOnly {
    const FLAG: bool = true;
    fn value() -> i32 { 8 + 4 }
}
trait Mixed {
    #[cfg(test)] const OTHER: bool = false;
    #[cfg(test)] fn helper() -> i32 { 2 + 3 }
}
struct S;
impl S { #[cfg(test)] const DEBUG: bool = true; }
#[cfg(test)] enum Debug { Code = 1 + 1 }
enum Mode { #[cfg(test)] Debug = 4 + 2, Release }
fn production(x: i32) -> i32 { x + 1 }
"#;
    for limit in [1, 64] {
        let changes = edits::plan("src/port.rs", src, limit, &[]).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].apply(src), src.replace("x + 1", "x - 1"));
    }
    assert!(
        edits::plan(
            "src/port.rs",
            "#![cfg(test)]\nconst TEST: bool = true;",
            1,
            &[]
        )
        .is_err()
    );
}

#[test]
fn production_initializers_and_trait_defaults_remain_eligible() {
    let src = r#"
#[cfg(not(test))] const FLAG: bool = true;
static ENABLED: bool = false;
trait T {
    const BASE: i32 = 1 + 2;
    fn value() -> i32 { 8 - 4 }
}
struct S;
impl S { const SCORE: i32 = 4 * 2; }
"#;
    let changes = edits::plan("src/port.rs", src, 64, &[]).unwrap();
    let expected = [
        ("true", "false"),
        ("false", "true"),
        ("1 + 2", "1 - 2"),
        ("8 - 4", "8 + 4"),
        ("4 * 2", "4 / 2"),
    ];
    assert_eq!(changes.len(), expected.len());
    for (change, (before, after)) in changes.iter().zip(expected) {
        assert_eq!(change.apply(src), src.replace(before, after));
    }
}

#[test]
fn conditional_statements_arguments_fields_and_match_arms_skip_test_only_edits() {
    let src = r#"
struct Row { #[cfg(test)] debug: bool, value: usize }
fn consume(#[cfg(test)] _x: usize, _y: usize) {}
fn production(x: usize, y: usize) -> usize {
    #[cfg(test)] let debug = 3 - 2;
    #[cfg(test)] { let _ = 1 + 2; }
    #[cfg(test)] consume(x, y);
    consume(#[cfg(test)] x, y);
    let row = Row { #[cfg(test)] debug: true, value: y };
    match row {
        Row { #[cfg(test)] debug: true, value: 1 } => 1,
        _ => 0,
    };
    match row.value {
        #[cfg(test)] 0 => 2 * 4,
        _ => x + 1,
    }
}
"#;
    let changes = edits::plan("src/port.rs", src, 64, &[]).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].apply(src), src.replace("x + 1", "x - 1"));
}

#[test]
fn wrappers_have_swapped_arguments_without_changing_the_real_dependency() {
    let src = "fn f(x:f64,y:f64)->f64 { dep::calc(x, y) }";
    let changes = edits::plan("src/port.rs", src, 8, &[]).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0].apply(src),
        src.replace("calc(x, y)", "calc(y, x)")
    );
}

#[test]
fn qualified_test_attributes_are_skipped() {
    let src = r#"
#[tokio::test]
async fn async_test() { let _ = 1 + 2; }
#[tokio::test(flavor = "multi_thread")]
async fn flavored() { let _ = 3 - 4; }
fn production(x: i32) -> i32 { x + 1 }
"#;
    let changes = edits::plan("src/port.rs", src, 64, &[]).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].apply(src), src.replace("x + 1", "x - 1"));
}

#[test]
fn string_contains_mutates_only_literal_character_or_string_patterns() {
    for needle in ["'@'", r#""abc""#, r#"r"🌿""#] {
        let src = format!(
            "pub fn has_at(text: &str) -> Result<bool, String> {{ Ok(text.contains({needle})) }}"
        );
        let changes = edits::plan("src/port.rs", &src, 8, &[]).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(
            changes[0].apply(&src),
            src.replace("contains", "starts_with")
        );
        assert!(!changes[0].label.contains(needle));
    }
    for args in ["&key", "needle", "42", "b'@'", "'a', 'b'"] {
        let src = format!("fn f() {{ set.contains({args}); }}");
        assert!(edits::plan("src/port.rs", &src, 8, &[]).is_err());
    }
}

#[test]
fn unchanged_class_errors_do_not_hide_a_different_return() {
    let recorded = json!({"error": "bad input", "error_type": "RangeError"});
    let expected = json!([{"ok":true}, recorded, {"ok":1}]);
    let replay = |actual: Value| harness::DiffOutcome {
        total: 1,
        failed: 1,
        mismatches: vec![json!({"expected":expected, "actual":actual})],
        ..Default::default()
    };
    let changed = json!([{"ok":true}, recorded, {"ok":2}]);
    assert_eq!(classify(replay(changed), 1).unwrap(), (Status::Detected, 1));
    assert!(!returned(&expected, &expected));
    for error in [
        json!({"error": "different", "error_type": "RangeError"}),
        json!({"error": "bad input", "error_type": "TypeError"}),
        json!({"error": "Blood trap: broken"}),
        json!({"missing":true}),
    ] {
        let actual = json!([{"ok":true}, error, {"ok":2}]);
        assert!(classify(replay(actual), 1).is_err());
    }
    assert!(classify(replay(json!([{"ok":true}, recorded])), 1).is_err());
    let panic = json!([{"ok":true}, {"error":"Blood trap: broken"}, {"ok":1}]);
    let changed = json!([{"ok":true}, {"error":"Blood trap: broken"}, {"ok":2}]);
    assert!(!returned(&panic, &changed));
}

#[test]
fn incomplete_batches_cannot_pass_or_detect_mutations() {
    let complete = crate::batch_check::BatchDiff {
        groups: 1,
        cases: 1,
        passed: 1,
        ..Default::default()
    };
    for bad in [
        crate::batch_check::BatchDiff {
            failed: 1,
            ..complete.clone()
        },
        crate::batch_check::BatchDiff {
            rank_failed: 1,
            ..complete.clone()
        },
        crate::batch_check::BatchDiff {
            left_out: 1,
            ..complete.clone()
        },
        crate::batch_check::BatchDiff {
            not_decoded: 1,
            ..complete.clone()
        },
        crate::batch_check::BatchDiff {
            error: Some("timeout".into()),
            ..complete.clone()
        },
        crate::batch_check::BatchDiff::default(),
    ] {
        let diff = |failed| harness::DiffOutcome {
            total: 1,
            passed: 1 - failed,
            failed,
            mismatches: vec![json!({"actual":{"ok":1}}); failed],
            batches: vec![bad.clone()],
            ..Default::default()
        };
        assert!(classify(diff(0), 1).is_err());
        assert!(classify(diff(1), 1).is_err());
    }
}

#[test]
fn incomplete_replays_and_panics_never_count_as_detections() {
    let replay = |actual: Value| harness::DiffOutcome {
        total: 2,
        passed: 1,
        failed: 1,
        mismatches: vec![json!({"actual": actual})],
        ..Default::default()
    };
    assert_eq!(
        classify(replay(json!({"ok":false})), 2).unwrap(),
        (Status::Detected, 1)
    );
    for actual in [
        json!({"error":"Blood trap: bad"}),
        json!([{"ok": 1}, {"error":"bad"}]),
        json!({"missing":true}),
    ] {
        assert!(classify(replay(actual), 2).is_err());
    }
    let mut missing = replay(json!({"ok":0}));
    missing.missing.push("calc".into());
    assert!(classify(missing, 2).is_err());
    assert!(classify(replay(json!({"ok":0})), 3).is_err());
    let mut skipped = replay(json!({"ok":0}));
    skipped.not_rerun = 1;
    assert!(classify(skipped, 2).is_err());
    assert!(classify(harness::DiffOutcome::default(), 0).is_err());
}

#[test]
fn concurrent_trials_get_distinct_private_directories() {
    let barrier = std::sync::Barrier::new(8);
    let dirs = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    stage::scratch(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap()
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .collect::<Vec<_>>()
    });
    let paths = dirs
        .iter()
        .map(|dir| dir.path())
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(paths.len(), dirs.len());
}

#[test]
fn a_pending_restore_is_left_for_the_command_that_recovers_recordings() {
    let scratch = stage::scratch(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let dir = scratch.path();
    let restore = dir.join(".blood-anything/fuzz-restore");
    fs::create_dir_all(&restore).unwrap();
    fs::write(dir.join("cases.jsonl"), "temporary").unwrap();
    let error = run(dir, 2, &[], false).unwrap_err();
    assert!(error.to_string().contains("recover"));
    assert_eq!(
        fs::read_to_string(dir.join("cases.jsonl")).unwrap(),
        "temporary"
    );
    assert!(restore.is_dir());
}

#[test]
fn reviewed_variants_must_be_distinct_and_within_the_limit() {
    let scratch = stage::scratch(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let variant = scratch.path().join("wrong.rs");
    fs::write(&variant, "wrong").unwrap();
    assert!(edits::plan("src/port.rs", "wrong", 8, std::slice::from_ref(&variant)).is_err());
    let repeated = [variant.clone(), variant];
    assert!(edits::plan("src/port.rs", "correct", 8, &repeated).is_err());
    assert!(edits::plan("src/port.rs", "correct", 1, &repeated).is_err());
}

#[test]
fn a_local_dependency_uses_a_private_copy_even_with_a_transitive_path() {
    let scratch = stage::scratch(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let root = scratch.path();
    let src = root.join("unit");
    let dest = root.join("staged");
    for name in ["unit", "helper", "leaf", "staged"] {
        fs::create_dir(root.join(name)).unwrap();
    }
    fs::write(
        src.join("Cargo.toml"),
        "[dependencies]\nhelper = {path = '../helper'}",
    )
    .unwrap();
    fs::write(
        root.join("helper/Cargo.toml"),
        "[build-dependencies.leaf]\npath = '../leaf'",
    )
    .unwrap();
    fs::write(root.join("leaf/Cargo.toml"), "[package]\nname = 'leaf'").unwrap();
    let copied = stage::prepare(&src, &dest).unwrap();
    let dep = |directory: &Path, group: &str, name: &str| {
        let doc = fs::read_to_string(directory.join("Cargo.toml"))
            .unwrap()
            .parse::<toml_edit::DocumentMut>()
            .unwrap();
        PathBuf::from(doc[group][name]["path"].as_str().unwrap())
    };
    let helper = dep(&copied, "dependencies", "helper");
    let leaf = dep(&helper, "build-dependencies", "leaf");
    assert!(helper.starts_with(&dest) && leaf.starts_with(&dest));
    assert!(leaf.join("Cargo.toml").is_file());
    assert!(
        fs::read_to_string(root.join("helper/Cargo.toml"))
            .unwrap()
            .contains("../leaf")
    );
}

#[test]
fn staged_sources_are_relative_and_only_cargo_dependencies_are_rebased() {
    let scratch = stage::scratch(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let root = scratch.path();
    let src = root.join("unit");
    let dest = root.join("staged");
    fs::create_dir_all(src.join("src")).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::create_dir(root.join("helper")).unwrap();
    fs::write(root.join("helper/Cargo.toml"), "[package]\nname = 'helper'").unwrap();
    let lib = src.join("src/entry.rs");
    fs::write(&lib, "mod port;").unwrap();
    let manifest = format!(
        r#"[package]
name = "unit"
[lib]
path = {lib:?}
[package.metadata.tool]
path = "does-not-exist"
[package.metadata.tool.dependencies.thing]
path = "also-missing"
[target.'cfg(unix)'.dependencies]
helper = {{ path = "../helper" }}
[target.'cfg(windows)'.build-dependencies.helper]
path = "../helper"
[dev-dependencies]
helper = {{ path = "../helper" }}
"#
    );
    fs::write(src.join("Cargo.toml"), &manifest).unwrap();
    let copied = stage::prepare(&src, &dest).unwrap();
    let doc = fs::read_to_string(copied.join("Cargo.toml"))
        .unwrap()
        .parse::<toml_edit::DocumentMut>()
        .unwrap();
    let relative = Path::new(doc["lib"]["path"].as_str().unwrap());
    assert_eq!(relative, Path::new("src/entry.rs"));
    assert!(copied.join(relative).is_file());
    let tool = &doc["package"]["metadata"]["tool"];
    assert_eq!(tool["path"].as_str(), Some("does-not-exist"));
    assert_eq!(
        tool["dependencies"]["thing"]["path"].as_str(),
        Some("also-missing")
    );
    let helper = Path::new(doc["dev-dependencies"]["helper"]["path"].as_str().unwrap());
    assert!(helper.starts_with(dest) && helper.join("Cargo.toml").is_file());
    for (target, group) in [
        ("cfg(unix)", "dependencies"),
        ("cfg(windows)", "build-dependencies"),
    ] {
        assert_eq!(
            doc["target"][target][group]["helper"]["path"].as_str(),
            helper.to_str()
        );
    }
    assert_eq!(
        fs::read_to_string(src.join("Cargo.toml")).unwrap(),
        manifest
    );
}

#[test]
fn inherited_package_fields_point_to_the_crate_that_needs_a_standalone_manifest() {
    for field in [
        "edition.workspace = true",
        "license = { workspace = true }",
        "workspace = '..'",
        "[dependencies]\nserde.workspace = true",
        "[lints]\nworkspace = true",
    ] {
        let scratch = stage::scratch(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        let root = scratch.path();
        for name in ["unit", "helper", "staged"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        fs::write(
            root.join("unit/Cargo.toml"),
            "[dependencies]\nhelper = {path = '../helper'}",
        )
        .unwrap();
        fs::write(
            root.join("helper/Cargo.toml"),
            format!("[package]\nname = 'helper'\n{field}\n"),
        )
        .unwrap();
        let error = stage::prepare(&root.join("unit"), &root.join("staged"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("helper") && error.contains("standalone manifest"),
            "{error}"
        );
    }
}

#[cfg(unix)]
#[test]
fn refuses_linked_sources_before_building() {
    let scratch = stage::scratch(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let root = scratch.path();
    let src = root.join("unit");
    let dest = root.join("staged");
    fs::create_dir_all(src.join("src")).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(root.join("real.rs"), "unchanged").unwrap();
    std::os::unix::fs::symlink(root.join("real.rs"), src.join("src/port.rs")).unwrap();
    assert!(stage::prepare(&src, &dest).is_err());
    assert_eq!(
        fs::read_to_string(root.join("real.rs")).unwrap(),
        "unchanged"
    );
}

fn recorded_sum(root: &Path) -> PathBuf {
    let dir = root.join("blood/unit");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("package.json"),
        r#"{"name":"mutation-test","type":"module"}"#,
    )
    .unwrap();
    fs::write(
        root.join("src/calc.ts"),
        "export function sum(a: number, b: number): number { return a + b }\n",
    )
    .unwrap();
    bridge::bridge(&bridge::Options {
        root,
        unit: "src/calc.ts",
        kind: Some(Kind::Napi),
        out: Some(dir.clone()),
        name: None,
        force: false,
        keep: vec![],
        lang: None,
        batch: vec![],
        as_json: vec![],
        allocator: Default::default(),
    })
    .unwrap();
    let inputs = root.join("inputs.jsonl");
    fs::write(&inputs, "{\"fn\":\"sum\",\"args\":[2,3]}\n").unwrap();
    harness::record(&harness::RecordOptions {
        crate_dir: &dir,
        count: 1,
        inputs: Some(&inputs),
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    })
    .unwrap();

    dir
}

#[test]
#[ignore = "builds and replays real native libraries with Cargo and Node"]
fn real_napi_trials_are_independent() {
    let scratch = stage::scratch(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let root = scratch.path();
    let dir = recorded_sum(root);
    let helper = root.join("blood/helper");
    fs::create_dir_all(helper.join("src")).unwrap();
    fs::write(
        helper.join("Cargo.toml"),
        "[package]\nname='helper'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(
        helper.join("src/lib.rs"),
        "pub fn sum(a:f64,b:f64)->f64 { a + b }",
    )
    .unwrap();
    let cargo = dir.join("Cargo.toml");
    let text = fs::read_to_string(&cargo)
        .unwrap()
        .replace(
            "[lib]",
            &format!("[lib]\npath = {:?}", dir.join("src/lib.rs")),
        )
        .replace("lto = true", "lto = false\nopt-level = 0");
    fs::write(
        &cargo,
        format!("{text}\n[dependencies.helper]\npath = '../helper'\n"),
    )
    .unwrap();
    fs::create_dir_all(dir.join("fixtures")).unwrap();
    fs::write(dir.join("fixtures/required.txt"), "fixture").unwrap();
    let src = r#"const _: &str = include_str!("../fixtures/required.txt");
pub fn sum(a:f64,b:f64) -> Result<f64,String> {
    Ok(if a > b { helper::sum(a,b) } else { a+b })
}
"#;
    fs::write(dir.join("src/port.rs"), src).unwrap();
    let artifact = dir.join(format!("{}.node", Manifest::load(&dir).unwrap().lib_name()));
    fs::write(&artifact, "stale native library").unwrap();
    let original = state::evidence_id(&dir).unwrap();
    let mut replacements = edits::plan("src/port.rs", src, 8, &[])
        .unwrap()
        .iter()
        .map(|edit| edit.apply(src))
        .collect::<Vec<_>>();
    replacements.push(src.replace("a+b", "panic!(\"secret\")"));
    replacements.push(src.replace("a+b", "no_such_symbol"));
    let variants = replacements
        .iter()
        .enumerate()
        .map(|(i, code)| {
            let file = root.join(format!("secret-{i}.rs"));
            fs::write(&file, code).unwrap();
            file
        })
        .collect::<Vec<_>>();
    let result = run(&dir, 8, &variants, false).unwrap();
    assert_eq!(
        (
            result.detected,
            result.surviving,
            result.invalid,
            result.inconclusive
        ),
        (1, 2, 1, 1),
        "{result:?}"
    );
    assert!(!result.passed);
    assert!(!result.saved);
    let mut legacy = serde_json::to_value(&result).unwrap();
    legacy.as_object_mut().unwrap().remove("saved");
    assert!(!serde_json::from_value::<Report>(legacy).unwrap().saved);
    assert!(!serde_json::to_string(&result).unwrap().contains("secret"));
    assert_eq!(original, state::evidence_id(&dir).unwrap());
    assert_eq!(fs::read(&artifact).unwrap(), b"stale native library");
    assert!(!helper.join("Cargo.lock").exists());
    assert!(!dir.join("target").exists());

    // Stop at the baseline, even though one generated edit would correct it.
    fs::write(dir.join("src/port.rs"), src.replace("a+b", "a-b")).unwrap();
    let error = run(&dir, 8, &[], false).unwrap_err();
    assert!(error.to_string().contains("baseline differs"), "{error:#}");
}

#[test]
#[ignore = "builds and replays a custom batch with Cargo and Node"]
fn real_custom_batch_failures_block_the_baseline_and_are_inconclusive_for_variants() {
    let scratch = stage::scratch(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let root = scratch.path();
    let dir = recorded_sum(root);
    let source = r#"pub fn sum(a: f64, b: f64) -> Result<f64, String> {
    Ok(a + b)
}

pub struct SumIndex(Vec<f64>);
impl SumIndex {
    pub fn new(items: Vec<f64>) -> Self { Self(items) }
    pub fn run(&self, b: f64) -> Result<Vec<f64>, String> {
        Ok(self.0.iter().map(|a| a + b).collect())
    }
}
"#;
    let bad = source.replace("|a| a + b", "|a| a - b");
    let port = dir.join("src/port.rs");
    fs::write(&port, source).unwrap();
    bridge::add_batches(&dir, &["sum:a".into()]).unwrap();
    let cargo = dir.join("Cargo.toml");
    let text = fs::read_to_string(&cargo)
        .unwrap()
        .replace("lto = true", "lto = false\nopt-level = 0");
    fs::write(&cargo, text).unwrap();
    let variant = root.join("variant.rs");
    fs::write(&variant, &bad).unwrap();
    let report = run(&dir, 1, &[variant], false).unwrap();
    assert_eq!(report.inconclusive, 1, "{report:?}");
    assert!(
        report.mutants[0].detail.contains("custom batch"),
        "{report:?}"
    );
    assert!(!report.passed);
    assert!(!dir.join(crate::batch_check::TEST_FILE).exists());
    assert!(!dir.join("target").exists());

    fs::write(port, bad).unwrap();
    let error = run(&dir, 1, &[], false).unwrap_err();
    assert!(format!("{error:#}").contains("custom batch"), "{error:#}");
    assert!(error.to_string().contains("baseline"), "{error:#}");
}

#[test]
#[ignore = "cancels an active native replay with Cargo and Node"]
fn cancellation_in_the_final_trial_does_not_return_partial_evidence() {
    let scratch = stage::scratch(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let root = scratch.path();
    let dir = recorded_sum(root);
    let cargo = dir.join("Cargo.toml");
    let text = fs::read_to_string(&cargo)
        .unwrap()
        .replace("lto = true", "lto = false\nopt-level = 0");
    fs::write(cargo, text).unwrap();
    let src = "pub fn sum(a:f64, b:f64) -> Result<f64,String> { Ok(a+b) }";
    fs::write(dir.join("src/port.rs"), src).unwrap();
    let marker = root.join("last-trial-running");
    let variant = root.join("variant.rs");
    let body = format!(
        r#"
        std::fs::write({marker:?}, "").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(5));
        Ok(a-b)
    "#
    );
    fs::write(&variant, src.replace("Ok(a+b)", &body)).unwrap();

    // The marker is emitted by the replacement function itself. Cancel only
    // when Node has loaded and called the single mutant, never its baseline.
    let call = crate::mcp::as_call();
    let cancel = call.canceller();
    let (done, closed) = std::sync::mpsc::channel::<()>();
    let monitor = std::thread::spawn(move || {
        while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) =
            closed.recv_timeout(std::time::Duration::from_millis(10))
        {
            if marker.exists() {
                cancel();
                break;
            }
        }
    });
    let result = run(&dir, 1, &[variant], false);
    drop(done);
    monitor.join().unwrap();
    let error = result.unwrap_err();
    assert!(error.to_string().contains("cancelled"), "{error:#}");
}

#[test]
fn blood_edits_change_operators_and_calls_but_not_types_or_tests() {
    let src = "namespace a\n// x + y\nfn f(a: Vec<i64>, b: i64) -> bool {\n    \
               g(a, b) && !(b <= -3) || \"x + ${b * 2}\".contains(\"x\")\n}\n\
               test \"t\" { assert 1 + 1 == 2 }\n";
    let edits = edits::plan(crate::blood::PORT, src, 64, &[]).unwrap();
    let changed: Vec<String> = edits
        .iter()
        .map(|e| e.apply(src).lines().nth(3).unwrap().trim().to_string())
        .collect();
    assert_eq!(
        changed,
        [
            "g(b, a) && !(b <= -3) || \"x + ${b * 2}\".contains(\"x\")",
            "g(a, b) || !(b <= -3) || \"x + ${b * 2}\".contains(\"x\")",
            "g(a, b) && (b <= -3) || \"x + ${b * 2}\".contains(\"x\")",
            "g(a, b) && !(b < -3) || \"x + ${b * 2}\".contains(\"x\")",
            "g(a, b) && !(b <= 3) || \"x + ${b * 2}\".contains(\"x\")",
            "g(a, b) && !(b <= -3) && \"x + ${b * 2}\".contains(\"x\")",
            "g(a, b) && !(b <= -3) || \"x + ${b / 2}\".contains(\"x\")",
            "g(a, b) && !(b <= -3) || \"x + ${b * 2}\".starts_with(\"x\")",
        ]
    );
}

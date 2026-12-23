//! Exercise the user-facing diagnosis loop. A JS stand-in lets us replace the
//! loaded implementation independently of the recording and the Rust sources.
use blood_anything::walk::Canonical as _;
mod common;

use blood_anything::{bridge, state};
use serde_json::{Value, json};
use std::path::Path;

fn run(dir: &Path, command: &str, args: &[&str], status: i32) -> Value {
    let out = common::cli()
        .arg(command)
        .arg(dir)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(status), "{command} {out:?}");
    serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{command} {out:?}"))
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn write(path: &Path, data: &Value) {
    std::fs::write(path, serde_json::to_vec(data).unwrap()).unwrap();
}

#[test]
fn diagnosis_does_not_execute_suggestions_or_reinterpret_broken_bridges_as_repositories() {
    let scratch = common::Scratch::new(
        std::env::temp_dir().join(format!("next $(echo nope) {}", std::process::id())),
    );
    let dir = scratch.canonical().unwrap();
    let next = run(&dir, "next", &[], 0);
    assert_eq!(next["schema"], "blood-anything/next@1");
    assert_eq!(
        next["argv"],
        json!(["blood-anything", "analyze", "--json", dir])
    );
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    std::fs::write(dir.join(bridge::MANIFEST), "{").unwrap();
    assert_eq!(
        run(&dir, "next", &[], 2)["schema"],
        "blood-anything/error@1"
    );
}

#[test]
fn a_replay_is_bound_to_the_inputs_build_and_local_dependency() {
    if !common::have_with(
        "node",
        &[
            "-e",
            "process.exit(Number(process.versions.node.split('.')[0]) >= 23 ? 0 : 1)",
        ],
        "Node with TypeScript support is needed",
    ) {
        return;
    }
    let scratch = common::Scratch::new(
        std::env::temp_dir().join(format!("confidence test {}", std::process::id())),
    );
    let repo = scratch.canonical().unwrap();
    let unit = repo.join("blood").join("check-blood");
    let next = || run(&unit, "next", &[], 0);
    let inspect = || run(&unit, "confidence", &[], 0);
    let original = repo.join("check.ts");
    std::fs::write(
        &original,
        "export function add(a: number, b: number): number { return a+b }\n",
    )
    .unwrap();
    let inputs = repo.join("inputs.jsonl");
    std::fs::write(
        &inputs,
        r#"{"fn":"add","args":[1,2]}
{"fn":"add","args":[2,3]}
"#,
    )
    .unwrap();
    let made = common::cli()
        .current_dir(&repo)
        .args(["bridge", ".", "check.ts", "--kind", "napi"])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    assert_eq!(next()["code"], "record");
    for tool in ["confidence", "next"] {
        let err = run(&unit, tool, &["--interval", "add:0:0:5"], 2);
        assert!(
            err.to_string()
                .contains("intervals require a verified recording")
        );
    }
    let record = common::cli()
        .arg("record")
        .arg(&unit)
        .args(["--count", "0", "--inputs"])
        .arg(&inputs)
        .output()
        .unwrap();
    assert!(record.status.success(), "{record:?}");
    assert_eq!(next()["code"], "implement");
    let audit = run(&unit, "coverage", &["--interval", "add:0:0:5"], 0);
    assert_eq!(audit["schema"], "blood-anything/coverage@1");
    assert_eq!(audit["scope"], "recorded_inputs");
    let data = unit.join("data.txt");
    std::fs::write(&data, "0").unwrap();
    std::fs::write(unit.join("table.inc"), r#"include_str!("data.txt")"#).unwrap();
    std::fs::write(
        unit.join("src/port.rs"),
        r#"pub fn add(a:f64,b:f64)->Result<f64,String>{ Ok(a+b+include!("../table.inc").parse::<f64>().unwrap()) }"#,
    )
    .unwrap();
    assert_eq!(next()["code"], "build");
    let dep = repo.join("blood/dep");
    std::fs::create_dir_all(dep.join("src")).unwrap();
    let src = dep.join("src/lib.rs");
    std::fs::write(&src, "pub const X: i32 = 1;").unwrap();
    std::fs::write(
        dep.join("Cargo.toml"),
        "[package]\nname='dep'\nversion='0.1.0'\n",
    )
    .unwrap();
    let cargo = unit.join("Cargo.toml");
    let manifest = std::fs::read_to_string(&cargo).unwrap();
    std::fs::write(
        cargo,
        format!("{manifest}\n[dependencies.dep]\npath = \"../dep\"\n"),
    )
    .unwrap();
    let loader = unit.join("index.cjs");
    std::fs::write(&loader, "exports.add = () => 'secret payload'").unwrap();
    common::mark_built(&unit);
    assert_eq!(next()["code"], "diff");
    run(&unit, "diff", &[], 1);
    let bad = inspect();
    assert_eq!(bad["assessment"], "blocked");
    assert_eq!(bad["next"]["code"], "fix_replay");
    assert!(!bad.to_string().contains("secret payload"));
    run(&unit, "diff", &["--ignore-key-order"], 1);
    assert_eq!(inspect()["replay"], bad["replay"]);
    assert!(
        !std::fs::read_to_string(unit.join(".blood-anything/last-default-diff.json"))
            .unwrap()
            .contains("secret payload")
    );
    std::fs::write(&loader, "exports.add = (a,b) => a+b").unwrap();
    assert_eq!(inspect()["replay"]["status"], "stale");
    run(&unit, "diff", &[], 0);
    let good = inspect();
    assert_eq!(good["replay"]["data"]["matched"], 2);
    assert_eq!(good["next"]["code"], "gate");
    let saved = unit.join(state::LAST_DIFF);
    let host = read(&saved);
    run(&unit, "diff", &["--float-tolerance", "1e-9"], 0);
    assert!(read(&saved).get("replay_id").is_none());
    assert_eq!(inspect()["replay"], good["replay"]);
    run(&unit, "diff", &["--ignore-key-order"], 0);
    assert_eq!(inspect()["replay"], good["replay"]);
    write(&saved, &host);
    let receipt = read(&saved);
    let mut legacy = receipt.clone();
    legacy.as_object_mut().unwrap().remove("replay_id");
    write(&saved, &legacy);
    assert_eq!(inspect()["replay"]["status"], "stale");
    write(&saved, &receipt);
    let flagged = common::cli()
        .env("RUSTFLAGS", "-Cdebuginfo=1")
        .arg("confidence")
        .arg(&unit)
        .arg("--json")
        .output()
        .unwrap();
    let flagged: Value = serde_json::from_slice(&flagged.stdout).unwrap();
    assert_eq!(flagged["replay"]["status"], "stale");
    assert!(
        flagged["replay"]["reason"]
            .as_str()
            .unwrap()
            .contains("another blood-anything")
    );
    assert_eq!(inspect()["replay"], good["replay"]);
    let gate = unit.join(state::LAST_GATE);
    let mut g = json!({
        "schema":state::schema("gate"), "port":receipt["port"], "at":receipt["at"],
        "replay_id":receipt["replay_id"],"verifier_id":receipt["verifier_id"],"passed":true,"failed":[],
        "behavior":{"matched":2,"total":2},
        "checks":(["build","recording","behavior","api","held-out"].map(|name| json!({"name":name,"passed":true})))
    });
    write(&gate, &g);
    assert_eq!(next()["code"], "held_out_missing");
    g["held_out"] = json!({"seed":187,"requested":3,"fresh":4,"perturbed":1,"explored":0,"failed":1,"ill_typed":0,"accepted":0});
    write(&gate, &g);
    assert_eq!(inspect()["gate"]["status"], "invalid");
    g["passed"] = false.into();
    g["failed"] = json!(["held-out"]);
    g["checks"][4]["passed"] = false.into();
    write(&gate, &g);
    let retry = next();
    assert_eq!(
        retry["argv"],
        json!([
            "blood-anything",
            "gate",
            "--held-out-seed",
            "187",
            "--held-out-cases",
            "3",
            "--json",
            unit
        ])
    );
    assert_eq!(retry["review_required"], true);
    g["passed"] = true.into();
    g["checks"][4]["passed"] = true.into();
    g["failed"] = json!([]);
    g["held_out"]["failed"] = 0.into();
    write(&gate, &g);
    assert_eq!(next()["code"], "mutate");
    std::fs::write(&data, "1").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&data)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
        .unwrap();
    let changed = inspect();
    assert_eq!(changed["next"]["code"], "build");
    assert!(
        run(&unit, "diff", &[], 2)
            .to_string()
            .contains("older than the crate's sources")
    );
    common::mark_built(&unit);
    // With the artifact marked fresh, the content fingerprint alone must
    // still invalidate both receipts.
    std::fs::File::options()
        .write(true)
        .open(&data)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
        .unwrap();
    let changed = inspect();
    assert_eq!(changed["build"], "present");
    assert_eq!(changed["gate"]["status"], "stale");
    assert_eq!(changed["replay"]["status"], "stale");
    std::fs::write(&data, "0").unwrap();
    common::mark_built(&unit);
    let restored = inspect();
    assert_eq!(restored["gate"]["status"], "current", "{restored:#}");
    // The compiler chooses an include path at a macro's call site. A failed
    // scan must never silently fall back to the .rs files alone.
    let port = unit.join("src/port.rs");
    let saved_port = std::fs::read_to_string(&port).unwrap();
    std::fs::write(
        &port,
        r#"macro_rules! text { () => { include_str!("../data.txt") }; }
           pub fn add(a:f64,b:f64)->Result<f64,String>{ Ok(a+b+text!().parse::<f64>().unwrap()) }"#,
    )
    .unwrap();
    common::mark_built(&unit);
    std::fs::write(&data, "1").unwrap();
    let unknown = inspect();
    assert_eq!(unknown["build"], "unverified");
    assert_eq!(unknown["next"]["code"], "review_build_inputs");
    assert_eq!(unknown["next"]["review_required"], true);
    assert_eq!(unknown["replay"]["status"], "stale");
    assert!(
        run(&unit, "diff", &[], 2)
            .to_string()
            .contains("cannot verify build inputs")
    );
    run(&unit, "diff", &["--module", loader.to_str().unwrap()], 0);
    assert_ne!(inspect()["replay"]["status"], "current");
    std::fs::write(&port, saved_port).unwrap();
    std::fs::write(&data, "0").unwrap();
    common::mark_built(&unit);
    let gap = run(&unit, "next", &["--interval", "add:0:0:100"], 0);
    assert_eq!(gap["code"], "expand_coverage");
    assert!(
        gap["argv"]
            .as_array()
            .unwrap()
            .contains(&json!("add:0:0:100"))
    );
    let settings = unit.join("gate-settings.json");
    std::fs::write(&settings, "{}").unwrap();
    assert_eq!(inspect()["gate"]["status"], "stale");
    std::fs::remove_file(settings).unwrap();
    let artifact = unit.join(format!(
        "{}.node",
        bridge::Manifest::load(&unit).unwrap().lib_name()
    ));
    std::fs::write(&artifact, "swapped").unwrap();
    assert_eq!(inspect()["replay"]["status"], "stale");
    std::fs::write(&artifact, "x").unwrap();
    assert_eq!(inspect()["gate"]["status"], "current");
    std::fs::write(&src, "pub const X: i32 = 2;").unwrap();
    common::mark_built(&unit);
    assert_eq!(inspect()["replay"]["status"], "stale");
    std::fs::write(
        &original,
        "export function add(a: number, b: number): number { return a-b }",
    )
    .unwrap();
    assert_eq!(next()["code"], "verify_recording");
}

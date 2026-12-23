use blood_anything::walk::Canonical as _;
mod common;

use std::path::Path;
use std::process::Output;

use serde_json::Value;

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        let skipped = ["target", ".blood-anything", "node_modules"];
        if skipped.iter().any(|skip| name == *skip) {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to.join(name));
        } else {
            std::fs::copy(entry.path(), to.join(name)).unwrap();
        }
    }
}

fn build_and_diff(unit: &Path) -> (Output, Value) {
    let build = common::cli().arg("build").arg(unit).output().unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let diff = common::cli()
        .args(["diff", "--json"])
        .arg(unit)
        .output()
        .unwrap();
    let json = serde_json::from_slice(&diff.stdout)
        .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&diff.stderr)));
    (diff, json)
}

#[test]
fn a_case_sensitive_port_of_npm_ignore_is_caught() {
    if !common::have("node") || !common::have("cargo") {
        return;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch = common::Scratch::unique("ts-ignore");
    let repo = scratch.canonical().unwrap();
    let unit = repo.join("demo/fixtures/ts-ignore-blood");
    copy(&root.join("demo/fixtures/ts-ignore-blood"), &unit);
    copy(
        &root.join("tests/fixtures/ts-ignore"),
        &repo.join("tests/fixtures/ts-ignore"),
    );

    let (right, json) = build_and_diff(&unit);
    assert!(right.status.success(), "{json:#}");

    let port = unit.join("src/port.rs");
    let source = std::fs::read_to_string(&port).unwrap();
    let wrong = source.replace(".case_insensitive(true)", ".case_insensitive(false)");
    assert_ne!(source, wrong);
    std::fs::write(&port, wrong).unwrap();
    let (wrong, json) = build_and_diff(&unit);
    assert_eq!(wrong.status.code(), Some(1), "{json:#}");
    assert!(json.to_string().contains("Foo.TXT"), "{json:#}");
}

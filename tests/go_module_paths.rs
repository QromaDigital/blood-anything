mod common;

use std::path::Path;

use blood_anything::lang::Lang;
use blood_anything::{bridge, harness};

#[test]
fn record_resolves_versioned_go_modules_in_directories_with_spaces() {
    if !common::have("go") {
        return;
    }

    let temp = std::env::temp_dir().join(format!(
        "blood-anything go module paths {}",
        std::process::id()
    ));
    let result = ["example.com/textkit/v2", "gopkg.in/textkit.v1"]
        .into_iter()
        .enumerate()
        .try_for_each(|(i, module)| record(&temp.join(i.to_string()), module));
    std::fs::remove_dir_all(temp).unwrap();
    result.unwrap();
}

#[test]
fn a_go_package_is_one_unit_and_a_file_sees_its_siblings_types() {
    let dir =
        std::env::temp_dir().join(format!("blood-anything go package {}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("go.mod"), "module example.com/demo\n\ngo 1.22\n").unwrap();
    std::fs::write(
        dir.join("types.go"),
        "package demo\n\ntype Point struct {\n    X int `json:\"x\"`\n    Y int `json:\"y\"`\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("api.go"),
        "package demo\n\nfunc Move(p Point, dx int) Point {\n    p.X += dx\n    return p\n}\n",
    )
    .unwrap();

    let report = blood_anything::analyze::analyze_lang(&dir, Lang::Go).unwrap();
    let ids: Vec<&str> = report.units.iter().map(|u| u.id.as_str()).collect();
    assert_eq!(
        ids,
        ["."],
        "one Go package is one unit, not one unit per file"
    );

    let outcome = bridge::bridge(&bridge::Options {
        root: &dir,
        unit: "api.go",
        kind: None,
        out: Some(dir.join("port")),
        name: Some("demo-blood".into()),
        force: false,
        keep: Vec::new(),
        lang: Some(Lang::Go),
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    assert!(
        outcome.exports.iter().any(|name| name == "Move"),
        "Move takes Point from types.go: {:?}",
        outcome.exports
    );

    let _ = std::fs::remove_dir_all(&dir);
}

fn record(root: &Path, module: &str) -> anyhow::Result<()> {
    std::fs::create_dir_all(root)?;
    std::fs::write(root.join("go.mod"), format!("module {module}\n\ngo 1.21\n"))?;
    std::fs::write(
        root.join("textkit.go"),
        "package textkit\n\nfunc Upper(s string) string { return s }\n",
    )?;
    let out = root.join("port");
    bridge::bridge(&bridge::Options {
        root,
        unit: "textkit.go",
        kind: None,
        out: Some(out.clone()),
        name: Some("textkit-blood".into()),
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })?;
    let recording = harness::record(&harness::RecordOptions {
        crate_dir: &out,
        count: 2,
        inputs: None,
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    })?;
    assert!(recording.cases > 0);
    assert_eq!(recording.errors, 0);
    Ok(())
}

#[test]
fn go_file_scope_uses_siblings_and_force_names_skipped_sources() {
    use blood_anything::{
        analyze::{Scope, analyze_scoped},
        lang::Lang,
    };
    let dir = std::env::temp_dir().join(format!("ra-go-scope-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("go.mod"), "module example.com/demo\n\ngo 1.21\n").unwrap();
    std::fs::write(
        dir.join("api.go"),
        "package p\nfunc Echo(x ID) ID {return x}\nfunc Keep() int {return 1}",
    )
    .unwrap();
    std::fs::write(
        dir.join("types.go"),
        "package p\ntype ID string\nfunc Other() int {return 3}",
    )
    .unwrap();
    std::fs::write(
        dir.join("ignore.go"),
        "//go:build ignore\n\npackage p\ntype ID int",
    )
    .unwrap();
    let scope = Scope {
        include: vec!["api.go".into()],
        ..Scope::default()
    };
    let report = analyze_scoped(&dir, Some(Lang::Go), &scope).unwrap();
    assert_eq!(report.units[0].files, ["api.go"]);
    assert_eq!(report.units[0].bridgeable, 2);
    std::fs::write(
        dir.join("ignore.go"),
        b"//go:build ignore\n\npackage p\n// \xff",
    )
    .unwrap();
    assert_eq!(
        analyze_scoped(&dir, Some(Lang::Go), &scope)
            .unwrap()
            .summary
            .parse_errors,
        0
    );
    let utf16 = "\u{feff}package p\ntype ID string\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    for bytes in [
        b"package p\nfunc Broken(".to_vec(),
        b"//go:build gc ||\n\npackage p\ntype ID string".to_vec(),
        utf16,
        vec![0xff, 0xfe, 0xff],
    ] {
        std::fs::write(dir.join("types.go"), bytes).unwrap();
        for filter in [&scope, &Scope::default()] {
            let report = analyze_scoped(&dir, Some(Lang::Go), filter).unwrap();
            assert_eq!(report.units[0].parse_error_files, ["types.go"]);
            assert_eq!(report.units[0].parse_errors, 1);
            assert_eq!(report.summary.parse_errors, 1);
            assert!(report.start_here.is_empty(), "{:?}", report.start_here);
        }
    }
    let mut opts = bridge::Options {
        root: &dir,
        unit: "api.go",
        kind: None,
        out: Some(dir.join("port")),
        name: Some("demo-blood".into()),
        force: false,
        keep: vec![],
        lang: Some(Lang::Go),
        batch: vec![],
        as_json: vec![],
        allocator: Default::default(),
    };
    assert!(bridge::bridge(&opts).is_err());
    opts.force = true;
    let outcome = bridge::bridge(&opts).unwrap();
    assert_eq!(outcome.exports, ["Keep"]);
    assert!(outcome.notes.iter().any(|s| s.contains("types.go")));
    let _ = std::fs::remove_dir_all(&dir);
}

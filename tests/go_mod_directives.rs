mod common;

use std::path::Path;

use blood_anything::{bridge, harness};

#[test]
fn record_reads_tabbed_go_mod_directives_with_comments() {
    if !common::have("go") {
        return;
    }

    let temp = std::env::temp_dir().join(format!(
        "blood-anything-go-mod-directives {}",
        std::process::id()
    ));
    let result = record(&temp, &temp, false);
    std::fs::remove_dir_all(temp).unwrap();
    result.unwrap();
}

#[test]
fn go_package_root_uses_the_enclosing_module_for_verification() -> anyhow::Result<()> {
    if !common::have("go") {
        return Ok(());
    }
    let dir = common::Scratch::new(
        std::env::temp_dir().join(format!("ra-go-subpackage-{}", std::process::id())),
    );
    record(&dir.join("sub"), &dir, false)
}

#[test]
fn go_fingerprint_follows_escaped_imports() -> anyhow::Result<()> {
    if !common::have("go") {
        return Ok(());
    }
    let dir = common::Scratch::new(
        std::env::temp_dir().join(format!("ra-go-escaped-{}", std::process::id())),
    );
    record(&dir, &dir, true)
}

fn record(root: &Path, module: &Path, escaped: bool) -> anyhow::Result<()> {
    std::fs::create_dir_all(root)?;
    std::fs::write(
        module.join("go.mod"),
        "module\t\"example.com/textkit\" // module comment\n\ngo\t1.22 // version comment\n",
    )?;
    std::fs::write(
        root.join("textkit.go"),
        "package textkit\n\nfunc Upper(s string) string { return echo(s) }\n",
    )?;
    std::fs::write(module.join("go.sum"), "")?;
    let helper = root.join("helper.go");
    std::fs::create_dir_all(module.join("internal/norm"))?;
    let nested = module.join("internal/norm/norm.go");
    let nested_source = "package norm\n\nfunc Apply(s string) string { return s }\n";
    std::fs::write(&nested, nested_source)?;
    let source = "package textkit\nimport \"example.com/textkit/internal/norm\"\nfunc echo(s string) string { return norm.Apply(s) }\n";
    let source = if escaped {
        source.replace("internal/norm", r"internal/\x6eorm")
    } else {
        source.to_string()
    };
    std::fs::write(&helper, &source)?;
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
    let manifest = bridge::Manifest::load(&out)?;
    assert_eq!(
        blood_anything::harness_go::import_path(&manifest)?,
        if root == module {
            "example.com/textkit"
        } else {
            "example.com/textkit/sub"
        }
    );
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
    let driver_mod = std::fs::read_to_string(out.join(".blood-anything/go-original/go.mod"))?;
    assert!(
        driver_mod.lines().any(|line| line == "go 1.22"),
        "{driver_mod}"
    );
    assert_eq!(recording.errors, 0);
    let receipt = blood_anything::contract::check(&out, None)?;
    // Linux filesystems permit arbitrary bytes in names. Adding, editing and
    // removing a sibling in an imported package must change the fingerprint.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let path = module
            .join("internal/norm")
            .join(std::ffi::OsStr::from_bytes(b"h\xff.go"));
        std::fs::write(&path, "package norm\nconst x = 1\n")?;
        assert!(blood_anything::contract::check(&out, None).is_err());
        let before = blood_anything::recording::snapshot(&manifest).unwrap();
        std::fs::write(&path, "package norm\nconst x = 2\n")?;
        let after = blood_anything::recording::snapshot(&manifest).unwrap();
        assert_ne!(before.digests, after.digests);
        assert_ne!(before.hash, after.hash);
        std::fs::remove_file(&path)?;
        assert!(blood_anything::contract::check(&out, None).is_ok());
    }
    for name in ["go.mod", "go.sum"] {
        let path = module.join(name);
        let metadata = std::fs::read_to_string(&path)?;
        std::fs::write(&path, format!("{metadata}\n"))?;
        assert!(
            blood_anything::contract::check(&out, None).is_err(),
            "missed {name}"
        );
        std::fs::write(path, metadata)?;
    }
    std::fs::write(root.join("helper_test.go"), "package textkit\n")?;
    assert_eq!(
        blood_anything::contract::check(&out, None)?.sha256,
        receipt.sha256
    );
    std::fs::write(&nested, nested_source.replace("return s", "return s + s"))?;
    assert!(
        blood_anything::contract::check(&out, None).is_err(),
        "the sibling's local import must be tracked too"
    );
    std::fs::write(&nested, nested_source)?;
    std::fs::write(
        &helper,
        source.replace("norm.Apply(s)", "norm.Apply(s + s)"),
    )?;
    assert!(
        blood_anything::contract::check(&out, None).is_err(),
        "sibling edit must invalidate a recording of one file"
    );
    std::fs::write(&helper, source)?;
    assert_eq!(
        blood_anything::contract::check(&out, None)?.sha256,
        receipt.sha256
    );
    Ok(())
}

#[test]
fn contract_replays_go_sentinels_after_the_original_module_is_removed() -> anyhow::Result<()> {
    if !common::have("go") {
        return Ok(());
    }
    let dir = common::Scratch::new(
        std::env::temp_dir().join(format!("ra-go-contract-{}", std::process::id())),
    );
    let root = dir.join("original");
    let out = dir.join("port");
    std::fs::create_dir(&root)?;
    std::fs::write(root.join("go.mod"), "module example.com/shop\n\ngo 1.22\n")?;
    std::fs::write(
        root.join("shop.go"),
        r#"package shop

import "errors"
import "fmt"
var ErrLimit = errors.New(`ErrLimit: <BS>`)
var ErrEmpty = errors.New("empty\uFEFF")
var ErrBusy = errors.New(busyMessage())
func busyMessage() string { return "not available" }
func Echo(s string) (string,error) {
    if s == "" { return "", ErrEmpty }
    if s == "busy" { return "", ErrBusy }
    if s == "retry" { return "", fmt.Errorf("retry: %w", ErrBusy) }
    if s == "limit" { return "", fmt.Errorf("context: %w", ErrLimit) }
    return s, nil
}
"#
        .replace("<BS>", "\u{8}"),
    )?;
    bridge::bridge(&bridge::Options {
        root: &root,
        unit: "shop.go",
        kind: None,
        out: Some(out.clone()),
        name: Some("shop-blood".into()),
        force: false,
        keep: vec![],
        lang: None,
        batch: vec![],
        as_json: vec![],
        allocator: Default::default(),
    })?;
    let calls = dir.join("calls.jsonl");
    std::fs::write(
        &calls,
        r#"{"fn":"Echo","args":[""]}
{"fn":"Echo","args":["busy"]}
{"fn":"Echo","args":["retry"]}
{"fn":"Echo","args":["limit"]}
{"fn":"Echo","args":["order"]}
"#,
    )?;
    let recorded = harness::record(&harness::RecordOptions {
        crate_dir: &out,
        count: 2,
        inputs: Some(&calls),
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    })?;
    assert!(recorded.errors > 0);
    let recording = std::fs::read_to_string(out.join("cases.jsonl"))?;
    assert!(recording.contains("ErrEmpty"));
    assert!(recording.contains("ErrBusy"));
    assert!(recording.contains("context: ErrLimit"));
    let original = blood_anything::contract::check(&out, None)?;
    let port = r#"pub fn echo(s: String) -> Result<String, String> {
    match s.as_str() {
        "" => Err("ErrEmpty".into()),
        "busy" => Err("ErrBusy".into()),
        "retry" => Err("ErrBusy".into()),
        "limit" => Err("ErrLimit".into()),
        _ => Ok(s),
    }
}
"#;
    let implementation = out.join("src/port.rs");
    std::fs::write(&implementation, port)?;
    harness::build(&out)?;
    std::fs::rename(&root, dir.join("removed"))?;
    // An escaped literal in the generated wrapper is still a static error.
    // The sentinel name alone must not excuse dropping its wrapping context.
    let wrong = blood_anything::contract::check(&out, Some(&original.sha256))?;
    assert!(!wrong.passed, "bare sentinels lost the original context");
    assert_eq!(wrong.matched, Some(recorded.cases - 2));
    std::fs::write(
        &implementation,
        port.replace("ErrLimit", r"context: ErrLimit: \u{8}")
            .replace(
                r#""retry" => Err("ErrBusy""#,
                r#""retry" => Err("ErrBusy: retry: not available""#,
            ),
    )?;
    harness::build(&out)?;
    let checked = blood_anything::contract::check(&out, Some(&original.sha256))?;
    assert_eq!(checked.matched, Some(recorded.cases));
    assert!(checked.passed);
    let module = std::fs::read_to_string(out.join(".blood-anything/go-rust/go.mod"))?;
    assert!(module.lines().any(|l| l == "go 1.21"), "{module}");
    assert!(!module.contains("example.com/shop"));
    Ok(())
}

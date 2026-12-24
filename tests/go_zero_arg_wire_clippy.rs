//! A zero-argument Go export on the binary wire must generate a crate that passes
//! `cargo clippy --all-targets -- -D warnings`.
//!
//! The wrapper has no argument list to decode, so binding the wire reader would leave an
//! unused variable in the generated `src/lib.rs` and fail the lint gate.

mod common;

use blood_anything::bridge;
use blood_anything::process;
use std::process::Command;

const SOURCE: &str = "package counts

func Numbers() []int { return []int{1, 2} }

// Add keeps the JSON dispatcher's `args` used, so the zero-argument wrapper's unused
// bindings are the only diagnostic this crate can produce.
func Add(x int) int { return x + 1 }
";

const PORT: &str = "#![forbid(unsafe_code)]

pub fn numbers() -> Result<Vec<i64>, String> {
    Ok(vec![1, 2])
}

pub fn add(x: i64) -> Result<i64, String> {
    Ok(x + 1)
}
";

/// Bounded tool check: a stalled probe times out instead of hanging the test. A missing
/// executable (launch error saying it was not found) or an unsuccessful version check skips with
/// a note, or fails when `BLOOD_ANYTHING_REQUIRE` names the runtime; other runner errors fail.
fn tool_available(
    runtime: &str,
    program: &str,
    args: &[&str],
    dir: Option<&std::path::Path>,
) -> bool {
    let required = std::env::var("BLOOD_ANYTHING_REQUIRE").is_ok_and(|list| {
        list.split(',')
            .any(|r| r.trim().eq_ignore_ascii_case(runtime))
    });
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = dir {
        cmd.current_dir(dir);
    }
    let available = match process::output(&mut cmd, process::QUICK) {
        Ok(out) => out.status.success(),
        Err(e) if format!("{e:#}").contains("not found") => false,
        Err(e) => panic!("running {program} {}: {e}", args.join(" ")),
    };
    if available {
        return true;
    }
    assert!(
        !required,
        "{runtime} is required (BLOOD_ANYTHING_REQUIRE) but {program} {} was not found",
        args.join(" ")
    );
    eprintln!("skipped: {runtime} was not found");
    false
}

#[test]
fn a_zero_argument_go_export_passes_clippy() {
    if !tool_available("go", "go", &["version"], None)
        || !tool_available("cargo", "cargo", &["--version"], None)
    {
        return;
    }
    let root = common::Scratch::unique("blood-anything-go-zero-arg");
    std::fs::write(
        root.join("go.mod"),
        "module example.com/counts\n\ngo 1.21\n",
    )
    .unwrap();
    std::fs::write(root.join("counts.go"), SOURCE).unwrap();
    let out = root.join("port");
    bridge::bridge(&bridge::Options {
        root: &root,
        unit: "counts.go",
        kind: None,
        out: Some(out.clone()),
        name: Some("go-counts-rs".into()),
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    let lib = std::fs::read_to_string(out.join("src/lib.rs")).unwrap();
    assert!(
        lib.contains("pub unsafe extern \"C\" fn blood_anything_w_Numbers("),
        "Numbers did not take the wire path:\n{lib}"
    );
    std::fs::write(out.join("src/port.blood"), PORT).unwrap();
    if !tool_available("clippy", "cargo", &["clippy", "--version"], Some(&out)) {
        return;
    }
    let output = process::output(
        Command::new("cargo")
            .args(["clippy", "--all-targets", "--", "-D", "warnings"])
            .current_dir(&out),
        process::BUILD,
    )
    .unwrap();
    assert!(output.status.success(), "{}", output.stderr_text());
}

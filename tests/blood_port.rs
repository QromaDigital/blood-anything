//! A port written in Blood, from `bridge` to `gate`: the example of `docs/examples/first-port.md`,
//! once wrong and once right.

mod common;

use std::path::Path;

fn run(args: &[&str], dir: &Path) -> (Option<i32>, String) {
    let out = common::cli()
        .args(args)
        .current_dir(dir)
        .env_remove("BLOOD_ANYTHING_TEST_RUST")
        .output()
        .unwrap();
    let text = [out.stdout, out.stderr].map(|b| String::from_utf8_lossy(&b).into_owned());
    (out.status.code(), text.concat())
}

#[test]
fn a_wrong_blood_port_is_caught_and_the_right_one_passes() {
    if !common::have("blood") || !common::have("node") {
        return;
    }
    let dir = std::env::temp_dir().join(format!("blood-anything-port-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("check.ts"),
        "export function hasAt(text: string): boolean {\n  return text.includes('@')\n}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("inputs.jsonl"),
        "{\"fn\":\"hasAt\",\"args\":[\"a@b\"]}\n{\"fn\":\"hasAt\",\"args\":[\"plain\"]}\n",
    )
    .unwrap();
    let port = |call: &str| {
        std::fs::write(
            dir.join("blood/check-blood/src/port.blood"),
            format!(
                "namespace check_port\n\npub fn has_at(text: str) -> bool fails {{ Fail }} {{\n    \
                 text.{call}(\"@\")\n}}\n"
            ),
        )
        .unwrap();
        run(&["build", "blood/check-blood"], &dir)
    };

    let (code, text) = run(
        &[
            "bridge",
            ".",
            "check.ts",
            "--kind",
            "napi",
            "--batch",
            "hasAt:text",
        ],
        &dir,
    );
    assert_eq!(code, Some(0), "{text}");
    let (code, text) = run(
        &[
            "record",
            "blood/check-blood",
            "--count",
            "0",
            "--inputs",
            "inputs.jsonl",
        ],
        &dir,
    );
    assert_eq!(code, Some(0), "{text}");

    let (code, text) = port("starts_with");
    assert_eq!(code, Some(0), "{text}");
    let (code, text) = run(&["diff", "blood/check-blood"], &dir);
    assert!(
        code == Some(1) && text.contains("1/2 cases match") && text.contains("hasAt(\"a@b\")"),
        "{text}"
    );

    let (code, text) = port("contains");
    assert_eq!(code, Some(0), "{text}");
    let (code, text) = run(&["gate", "blood/check-blood"], &dir);
    assert!(code == Some(0) && text.contains("Gate passed."), "{text}");

    // One Blood call takes a whole chunk, so the answers have to keep their order across chunks.
    let script = "const { HasAtBatch } = require('./blood/check-blood/index.cjs')\n\
                  const texts = Array.from({ length: 5000 }, (_, i) => (i % 3 ? 'é' + i : i + '@😀'))\n\
                  const got = new HasAtBatch(texts).run()\n\
                  process.exit(got.length === 5000 && texts.every((t, i) => Boolean(got[i]) === t.includes('@')) ? 0 : 1)";
    let out = std::process::Command::new("node")
        .args(["-e", script])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

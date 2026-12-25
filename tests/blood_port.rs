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

/// Small calls from Node run in WebAssembly and the others in the native library. Both have to give
/// one answer, whichever took the call, and the native one takes what the other cannot.
#[test]
fn small_calls_skip_the_native_library_and_answer_the_same() {
    if !common::have("blood") || !common::have("node") {
        return;
    }
    let dir = std::env::temp_dir().join(format!("blood-anything-quick-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("small.ts"),
        "export function half(a: number, up: boolean): number { if (a < 0) throw new RangeError('below zero'); return up ? Math.ceil(a / 2) : a / 2 }\n\
         export function same(a: string, b: string): boolean { return a === b }\n\
         export function twice(text: string): string { return text + text }\n\
         export function fill(n: number): string { return 'x'.repeat(n) }\n\
         export function pick(xs: number[], at: number): number { return xs[at] }\n\
         export function back(xs: number[]): number[] { return xs.slice().reverse() }\n\
         export function count(n: number): number { let sum = 0; for (let i = 0; i < n; i++) sum += i % 7; return sum }\n",
    )
    .unwrap();
    let (code, text) = run(&["bridge", ".", "small.ts", "--kind", "napi"], &dir);
    assert_eq!(code, Some(0), "{text}");
    let port = dir.join("blood/small-blood/src/port.blood");
    let blood = r#"namespace small_port

pub fn half(a: f64, up: bool) -> f64 fails { Fail } {
    if a < 0.0 { fail Fail.new("RangeError: below zero") }
    if up { (a / 2.0).ceil() } else { a / 2.0 }
}

pub fn same(a: str, b: str) -> bool fails { Fail } { a == b }

pub fn twice(text: str) -> str fails { Fail } {
    let out = std.bytes.Bytes.with_capacity(text.len() * 2)
    let src: [u8] = text
    for c in src { out.push_byte(c) }
    for c in src { out.push_byte(c) }
    out.into_str_lossy()
}

pub fn fill(n: f64) -> str fails { Fail } {
    let out = std.bytes.Bytes.with_capacity(16)
    let i: f64 = 0.0
    while i < n {
        out.push_byte(120)
        i += 1.0
    }
    out.into_str_lossy()
}

pub fn pick(xs: Vec<f64>, at: f64) -> f64 fails { Fail } {
    let i: u64 = 0
    let left = at
    while left > 0.0 {
        left -= 1.0
        i += 1
    }
    xs[i]
}

pub fn back(xs: Vec<f64>) -> Vec<f64> fails { Fail } {
    let out: Vec<f64> = []
    for i in 0..xs.len() { out.push(xs[xs.len() - 1 - i]) }
    out
}

pub fn count(n: f64) -> f64 fails { Fail } {
    let sum: f64 = 0.0
    let i: f64 = 0.0
    while i < n {
        sum += i % 7.0
        i += 1.0
    }
    sum
}
"#;
    std::fs::write(&port, blood).unwrap();
    let (code, text) = run(&["build", "blood/small-blood"], &dir);
    assert_eq!(code, Some(0), "{text}");
    let script = r#"
const assert = require('node:assert')
const native = require('./blood/small-blood/small_blood.node')
let calls = 0
for (const name of Object.keys(native).filter(name => name.endsWith('Wire'))) {
  const call = native[name]
  native[name] = (...args) => { calls++; return call(...args) }
}
const port = require('./blood/small-blood/index.cjs')
// How many of the calls reached the native library.
const reached = run => { calls = 0; run(); return calls }
const quick = process.argv[1] === 'quick'
const small = reached(() => {
  assert.strictEqual(port.half(5, false), 2.5)
  assert.strictEqual(port.half(5, true), 3)
  assert.ok(Object.is(port.half(-0, false), -0))
  assert.ok(Number.isNaN(port.half(NaN, false)))
  assert.strictEqual(port.same('a', 'a'), true)
  assert.strictEqual(port.same('', 'a'), false)
  assert.strictEqual(port.twice(''), '')
  assert.strictEqual(port.twice('y'.repeat(32)), 'y'.repeat(64))
  assert.strictEqual(port.fill(3000), 'x'.repeat(3000))
  assert.deepStrictEqual(port.back([]), [])
  assert.deepStrictEqual(port.back([1, -0, Infinity, 0.1]), [0.1, Infinity, -0, 1])
  assert.strictEqual(port.pick([1, 2], 1), 2)
})
assert.strictEqual(small, quick ? 0 : 12)
const large = reached(() => {
  assert.strictEqual(port.twice('é😀'), 'é😀é😀')
  assert.strictEqual(port.twice('y'.repeat(33)), 'y'.repeat(66))
  assert.deepStrictEqual(port.back(Array(17).fill(2)), Array(17).fill(2))
  assert.strictEqual(port.fill(5000), 'x'.repeat(5000))
})
assert.strictEqual(large, 4)
assert.throws(() => port.half(-1, false), e => e instanceof RangeError && e.message === 'below zero')
assert.throws(() => port.twice(5))
// A trap is the native error, and the next call is as quick as before.
assert.throws(() => port.pick([1, 2], 9), /trap/i)
assert.strictEqual(reached(() => assert.strictEqual(port.half(9, true), 5)), quick ? 0 : 1)
// Long work moves to the native library, which runs it faster.
for (let i = 0; i < 8; i++) assert.strictEqual(port.count(1e6), 2999997)
assert.strictEqual(reached(() => port.count(1)), 1)
"#;
    let check = |route: &str| {
        let out = std::process::Command::new("node")
            .args(["-e", script, route])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "{route}: {out:?}");
    };
    check("quick");

    // A port that names anything outside itself leaves every call to the native library.
    std::fs::write(&port, format!("{blood}\n// std.os\n")).unwrap();
    let (code, text) = run(&["build", "blood/small-blood"], &dir);
    assert_eq!(code, Some(0), "{text}");
    check("native");
    std::fs::remove_dir_all(&dir).unwrap();
}

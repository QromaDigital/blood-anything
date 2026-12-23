//! `record` names the outcomes of the original's conditions no recorded input reached, and
//! searches for inputs that reach them. A port that is wrong only there must fail `diff`.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use blood_anything::bridge::{self, Kind};
use blood_anything::harness::{self, DiffOptions, RecordOptions, RecordOutcome};
use serde_json::{Value, json};

struct Unit {
    repo: PathBuf,
    dir: PathBuf,
}

impl Drop for Unit {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.repo);
    }
}

fn unit(name: &str, file: &str, source: &str) -> Unit {
    let repo = std::env::temp_dir().join(format!("blood-anything-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).unwrap();
    let python = file.ends_with(".py");
    if !python {
        let package = format!(r#"{{ "name": "{name}", "private": true, "type": "module" }}"#);
        std::fs::write(repo.join("package.json"), package).unwrap();
    }
    std::fs::write(repo.join(file), source).unwrap();
    let dir = repo.join("blood/unit");
    bridge::bridge(&bridge::Options {
        root: &repo,
        unit: file,
        kind: Some(if python { Kind::Pyo3 } else { Kind::Napi }),
        out: Some(dir.clone()),
        name: Some(format!("{name}-blood")),
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    Unit { repo, dir }
}

fn record(dir: &Path, count: usize) -> RecordOutcome {
    harness::record(&RecordOptions {
        crate_dir: dir,
        count,
        inputs: None,
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    })
    .unwrap()
}

fn cases(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("cases.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn matches(u: &Unit, port: &str) -> (usize, usize) {
    std::fs::write(u.dir.join("src/port.rs"), port).unwrap();
    bridge::refresh(&u.dir).unwrap();
    harness::build(&u.dir).unwrap();
    let d = harness::diff(&DiffOptions {
        crate_dir: &u.dir,
        module: None,
        ignore_key_order: false,
        node_args: &[],
        float_tolerance: None,
    })
    .unwrap();
    (d.passed, d.failed)
}

const FEE_TS: &str = "export function fee(amount: number): number {\n  \
    if (amount > 500000 && amount % 9973 === 5) throw new TypeError('frozen amount')\n  \
    return amount > 10000 ? amount * 2 : 25\n}\n";
const FEE_PORT: &str = "pub fn fee(amount: f64) -> Result<f64, String> {\n    \
    if amount > 500000.0 && amount % 9973.0 == 5.0 {\n        \
    return Err(\"TypeError: frozen amount\".to_string());\n    }\n    \
    Ok(if amount > 10000.0 { amount * 2.0 } else { 25.0 })\n}\n";

#[test]
fn a_port_without_a_rare_throw_on_one_line_fails_and_a_correct_one_passes() {
    if !common::have("node") {
        return;
    }
    let u = unit("reach-fee", "fee.ts", FEE_TS);
    let reach = record(&u.dir, 20).reach.unwrap();
    assert_eq!(reach.complete(), Some(true), "{reach:?}");
    assert!(reach.kept > 0 && reach.tried >= reach.kept, "{reach:?}");
    let frozen = cases(&u.dir)
        .into_iter()
        .find(|c| c["error"].as_str().is_some_and(|e| e.contains("frozen")))
        .expect("a recorded case reaches the throw");
    assert_eq!(frozen["from"], json!({ "source": "search" }));
    assert!(frozen.get("reach").is_none(), "{frozen}");
    let (passed, failed) = matches(&u, FEE_PORT);
    assert!(passed > 20 && failed == 0, "{passed} {failed}");
    let wrong = FEE_PORT.replace("amount % 9973.0 == 5.0", "amount < 0.0");
    assert!(matches(&u, &wrong).1 > 0);
}

const CREDIT_PY: &str = "def credit(income: int, dependents: int, status: str) -> int:\n    \
    return dependents * 500 if status == \"joint\" and dependents >= 3 and income > 75000 else 0\n";

#[test]
fn the_search_reaches_the_functions_of_a_commonjs_module() {
    if !common::have("node") {
        return;
    }
    let source = "module.exports = function (amount) {\n  \
        if (amount > 500000 && amount % 9973 === 5) throw new TypeError('frozen amount')\n  \
        return amount\n}\n\
        module.exports.fee = function (amount) {\n  \
        return amount > 700000 && amount % 9967 === 7 ? 1 : 0\n}\n";
    let u = unit("reach-cjs", "fee.cjs", source);
    let reach = record(&u.dir, 20).reach.unwrap();
    assert_eq!(reach.complete(), Some(true), "{reach:?}");
    let searched: Vec<Value> = cases(&u.dir)
        .into_iter()
        .filter(|c| c["from"]["source"] == "search")
        .collect();
    let has = |name: &str| searched.iter().any(|c| c["fn"] == name);
    assert!(has("default") && has("fee"), "{searched:?}");
}

#[test]
fn a_python_port_wrong_behind_three_joined_conditions_fails_and_a_correct_one_passes() {
    if common::python().is_none() {
        return;
    }
    let u = unit("reach-credit", "credit.py", CREDIT_PY);
    std::fs::write(
        u.dir.join(blood_anything::recording::KNOWN_DIFFS),
        r#"{"fn":"credit","when":"int-beyond-i64","reason":"this fixture checks branch coverage for i64 callers"}"#,
    )
    .unwrap();
    let reach = record(&u.dir, 20).reach.unwrap();
    assert_eq!(reach.complete(), Some(true), "{reach:?}");
    let port = "pub fn credit(income: i64, dependents: i64, status: String) -> Result<i64, String> {\n    \
        if status == \"joint\" && dependents >= 3 && income > 75000 {\n        \
        return Ok(dependents * 500);\n    }\n    Ok(0)\n}\n";
    assert_eq!(matches(&u, port).1, 0);
    assert!(matches(&u, &port.replace("* 500", "* 400")).1 > 0);
}

#[test]
fn the_same_source_gives_the_same_recording() {
    if !common::have("node") {
        return;
    }
    let u = unit("reach-same", "fee.ts", FEE_TS);
    record(&u.dir, 20);
    let first = std::fs::read_to_string(u.dir.join("cases.jsonl")).unwrap();
    record(&u.dir, 20);
    let second = std::fs::read_to_string(u.dir.join("cases.jsonl")).unwrap();
    assert_eq!(first, second);
}

#[test]
fn what_no_input_reaches_is_named_with_its_place() {
    if !common::have("node") {
        return;
    }
    let source = "export function half(n: number): number {\n  \
        if (n > 3 && n < 2) return 0\n  return n / 2\n}\n";
    let u = unit("reach-named", "half.ts", source);
    let outcome = record(&u.dir, 20);
    let reach = outcome.reach.unwrap();
    assert_eq!(reach.complete(), Some(false));
    assert_eq!(reach.unreached.len(), 1, "{reach:?}");
    let one = &reach.unreached[0];
    assert_eq!(
        (one.file.as_str(), one.line, one.column),
        ("half.ts", 2, 16)
    );
    assert_eq!(one.line(), "half.ts:2:16 `n < 2` was never true");
    assert!(reach.lines().iter().any(|l| l.contains(&one.line())));
    assert_eq!(blood_anything::reach::saved(&u.dir), Some(reach));
    assert_eq!(outcome.coverage.unwrap()["reached"], 4);
}

#[test]
fn every_python_branch_form_is_watched_and_the_answers_do_not_change() {
    let Some(python) = common::python() else {
        return;
    };
    let matching = common::have_with(
        python,
        &["-c", "import sys; sys.exit(sys.version_info < (3, 10))"],
        "3.10 or newer was not found",
    );
    let mut source = "import re\n\n\ndef kind(text: str, n: int) -> str:\n    \
        \"\"\"Kinds, n > 3 in a docstring.\"\"\"\n    \
        try:\n        x = int(text)\n    except ValueError:\n        x = -1\n    \
        if not (n > 3 or text.startswith((\"a\", \"b\"))):\n        return f\"{x > 3}\"\n    \
        if re.match(r\"^[0-9]{4}-[0-9]{2}$\", text):\n        return \"month\"\n    \
        small = [i for i in range(n % 5) if i in (1, 3)]\n    \
        assert len(small) < 9, \"small\"\n    \
        return \"same\" if text == str(n) else \"other\"\n"
        .to_string();
    if matching {
        source += "\n\ndef name(code: int) -> str:\n    match code:\n        case 4711:\n            \
            return \"four\"\n        case _:\n            return \"none\"\n";
    }
    let u = unit("reach-forms", "forms.py", &source);
    let reach = record(&u.dir, 20).reach.unwrap();
    assert!(
        reach.unknown.is_none() && reach.unread.is_empty(),
        "{reach:?}"
    );
    let missing: Vec<String> = reach.lines();
    assert_eq!(reach.unreached.len(), 1, "{missing:?}");
    assert_eq!(reach.unreached[0].condition, "len(small) < 9");
    assert!(cases(&u.dir).iter().any(|c| c["ok"] == "month"));
    if matching {
        assert!(cases(&u.dir).iter().any(|c| c["ok"] == "four"));
    }
}

#[test]
fn every_js_branch_form_is_watched() {
    if !common::have("node") {
        return;
    }
    let source = "const PLACES = new Map([['MT', 1], ['IS', 2]])\n\
        export function kind(text: string, n: number, on?: boolean): string {\n  \
        const same = text === String(n)\n  \
        const at = on ?? false\n  \
        if (!(same || at) && PLACES.has(text)) return 'place'\n  \
        switch (text.slice(0, 2)) {\n    case 'zq': return 'zq'\n    case 'wy':\n    case 'wx': return 'w'\n    default: break\n  }\n  \
        try { if (/^\\d{4}-\\d{2}$/.test(text)) return 'month'; if (n === 77123) throw new Error('x') } catch { return 'caught' }\n  \
        const list = [1, 2].filter(x => x > n)\n  \
        return list?.includes(2) ? 'two' : `${same}`\n}\n";
    let u = unit("reach-js-forms", "forms.ts", source);
    let reach = record(&u.dir, 20).reach.unwrap();
    assert_eq!(reach.complete(), Some(true), "{:?}", reach.lines());
    for wanted in ["place", "zq", "w", "month", "caught", "two", "true"] {
        assert!(cases(&u.dir).iter().any(|c| c["ok"] == wanted), "{wanted}");
    }
}

fn cli(dir: &Path, time: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_blood-anything"))
        .args(["record", dir.to_str().unwrap(), "--count", "20"])
        .env("BLOOD_ANYTHING_SEARCH_TIME", time)
        .output()
        .unwrap()
}

#[test]
fn a_search_that_is_off_says_unknown_and_never_complete() {
    if !common::have("node") {
        return;
    }
    let u = unit("reach-off", "fee.ts", FEE_TS);
    let out = cli(&u.dir, "0");
    assert!(out.status.success());
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        said.contains("conditions: unknown which outcomes"),
        "{said}"
    );
    let saved = blood_anything::reach::saved(&u.dir).unwrap();
    assert_eq!(saved.complete(), None);
    assert!(
        cases(&u.dir)
            .iter()
            .all(|c| c["from"]["source"] != "search")
    );
}

#[test]
fn a_file_whose_copy_cannot_be_watched_is_unknown_not_complete() {
    if !common::have("node") {
        return;
    }
    let source = "export function one(n: number): number {\n  return n > 1 ? 1 : 2\n}\n\
        globalThis.__ra = undefined\n";
    let u = unit("reach-unread", "one.ts", source);
    let reach = record(&u.dir, 20).reach.unwrap();
    assert_eq!(reach.complete(), None, "{reach:?}");
    assert!(
        !reach.lines().iter().any(|l| l.contains("reached 2 of 2")),
        "{reach:?}"
    );
}

#[test]
fn source_texts_stay_out_of_a_unit_that_reaches_outside() {
    if !common::have("node") {
        return;
    }
    let source = "import { existsSync } from 'node:fs'\n\
        export function look(path: string, n: number): number {\n  \
        if (path === 'secret-place') return 1\n  if (n === 81234) return 2\n  \
        return existsSync('/') ? 3 : 4\n}\n";
    let u = unit("reach-outside", "look.ts", source);
    let reach = record(&u.dir, 20).reach.unwrap();
    let text = std::fs::read_to_string(u.dir.join("cases.jsonl")).unwrap();
    assert!(!text.contains("secret-place"));
    assert!(
        reach
            .unreached
            .iter()
            .any(|r| r.condition.contains("secret-place"))
    );
}

#[test]
fn a_condition_that_holds_a_secret_is_named_without_it() {
    if !common::have("node") {
        return;
    }
    let source = "export function check(given: string, n: number): number {\n  \
        if (n === 81234 && given === 'hunter2!') return 0\n  \
        const password = given.trim()\n  \
        if (password === 'swordfish') return 1\n  \
        switch (given + n + given.length + given.length + given.length + given.length + given.length + password) {\n    \
        case 'opensesame': return 5\n  }\n  \
        if (given === 'sk_not_a_real_key_0123456789') return 2\n  \
        return given === 'plain word' ? 3 : 4\n}\n";
    let u = unit("reach-secret", "check.ts", source);
    record(&u.dir, 1);
    let saved = std::fs::read_to_string(u.dir.join(".blood-anything/recorded-from.json"))
        .or_else(|_| std::fs::read_to_string(u.dir.join("recorded-from.json")))
        .unwrap();
    for secret in ["hunter2", "swordfish", "opensesame", "sk_not_a_real"] {
        assert!(!saved.contains(secret), "{secret}: {saved}");
    }
}

const ONCE: &str = "class Once:\n    def __init__(self):\n        self.asked = 0\n\n    \
    def __bool__(self):\n        self.asked += 1\n        return self.asked == 1\n\n\n";

#[test]
fn a_python_value_is_asked_for_its_truth_once() {
    if common::python().is_none() {
        return;
    }
    for condition in ["box", "box and n > -99999", "(box and not n < -99999)"] {
        let source = format!(
            "{ONCE}def look(n: int) -> str:\n    box = Once()\n    if {condition}:\n        \
             return \"first %d\" % (n % 3)\n    if n < 0:\n        return \"minus\"\n    \
             return \"second\"\n"
        );
        let u = unit("reach-truth", "look.py", &source);
        let reach = record(&u.dir, 20).reach.unwrap();
        for asked in ["box", "self.asked == 1"] {
            assert!(
                reach
                    .unreached
                    .iter()
                    .any(|r| r.condition == asked && r.never == "false"),
                "{condition}: {asked}: {reach:?}"
            );
        }
    }
}

#[test]
fn a_python_value_that_is_returned_is_never_asked_by_the_search() {
    if common::python().is_none() {
        return;
    }
    let source = format!(
        "{ONCE}class Odd:\n    def __bool__(self):\n        raise ValueError(\"ambiguous\")\n\n    \
         def __gt__(self, other):\n        return Odd()\n\n\ndef look(n: int) -> str:\n    \
         box = Once() and n\n    odd = Odd() > 3\n    if n > 10:\n        \
         return type(odd).__name__\n    return str(box == n)\n"
    );
    let u = unit("reach-returned", "look.py", &source);
    let reach = record(&u.dir, 20).reach.unwrap();
    assert_eq!((reach.outcomes, reach.reached), (6, 4), "{reach:?}");
    assert!(
        reach
            .unreached
            .iter()
            .any(|r| r.condition == "self.asked == 1" && r.never == "false"),
        "{reach:?}"
    );
    assert_eq!(reach.unread, ["look.py:19:11", "look.py:20:11"]);
    assert_eq!(reach.complete(), Some(false));
}

#[test]
fn a_sample_the_original_does_not_take_never_changes_the_answer() {
    if !common::have("node") {
        return;
    }
    let source = "class Shy extends Set<number> {\n  \
        [Symbol.iterator](): any { throw new Error('not for you') }\n}\n\
        export function look(n: number): string {\n  \
        switch (new Shy() as any) { case 1: return 'one'; default: return n > 2 ? 'a' : 'b' }\n}\n";
    let u = unit("reach-sample", "look.ts", source);
    let reach = record(&u.dir, 20).reach.unwrap();
    assert_eq!((reach.outcomes, reach.reached), (4, 3), "{reach:?}");
    assert_eq!(reach.unreached[0].condition, "case 1");
}

#[test]
fn a_default_without_statements_is_watched() {
    if !common::have("node") {
        return;
    }
    let source = "export function look(flag: 0 | 1): number {\n  \
        switch (flag) { case 0: return 0; default: }\n  return 5\n}\n";
    let u = unit("reach-default", "look.ts", source);
    let reach = record(&u.dir, 20).reach.unwrap();
    assert_eq!((reach.outcomes, reach.reached), (2, 2), "{reach:?}");
}

#[test]
fn the_originals_own_global_does_not_stop_a_recording_without_a_search() {
    if !common::have("node") {
        return;
    }
    let source = "export function one(n: number): number {\n  return n > 1 ? 1 : 2\n}\n\
        ;(globalThis as any).__ra = {}\n";
    let u = unit("reach-own-global", "one.ts", source);
    let out = cli(&u.dir, "0");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!cases(&u.dir).is_empty());
}

#[test]
fn an_inherited_search_setting_does_not_reach_an_ordinary_recording() {
    for (file, source, runs) in [
        ("fee.ts", FEE_TS, common::have("node")),
        ("credit.py", CREDIT_PY, common::python().is_some()),
    ] {
        if !runs {
            continue;
        }
        let u = unit("reach-inherited", file, source);
        let out = Command::new(env!("CARGO_BIN_EXE_blood-anything"))
            .args(["record", u.dir.to_str().unwrap(), "--count", "5"])
            .env("BLOOD_ANYTHING_SEARCH_TIME", "0")
            .env("BLOOD_ANYTHING_REACH", "/nowhere/reach.json")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{file}: {said}");
        assert!(cases(&u.dir).iter().all(|c| c.get("reach").is_none()));
    }
}

#[test]
fn a_call_that_cannot_be_recorded_gives_its_conditions_to_no_other() {
    if !common::have("node") {
        return;
    }
    let source = "export function look(n: number): any {\n  if (n === 4242) {\n    \
        return { get broken() { throw new Error('no') } }\n  }\n  return 1\n}\n";
    let u = unit("reach-skipped", "look.ts", source);
    let inputs = u.repo.join("inputs.jsonl");
    let lines = "{\"fn\":\"look\",\"args\":[4242]}\n{\"fn\":\"look\",\"args\":[1]}\n";
    std::fs::write(&inputs, lines).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_blood-anything"))
        .args(["record", u.dir.to_str().unwrap(), "--count", "0"])
        .args(["--allow-dropped", "1", "--inputs"])
        .arg(&inputs)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let reach = blood_anything::reach::saved(&u.dir).unwrap();
    assert_eq!(reach.unreached[0].never, "true", "{reach:?}");
}

#[test]
fn the_same_input_twice_counts_for_each_call() {
    if common::python().is_none() {
        return;
    }
    let source = "import itertools\n\nturns = itertools.count(1)\n\n\ndef look(n: int) -> str:\n    \
        return \"second\" if next(turns) == 2 else \"other\"\n";
    let u = unit("reach-twice", "look.py", source);
    let inputs = u.repo.join("inputs.jsonl");
    std::fs::write(&inputs, "{\"fn\":\"look\",\"args\":[1]}\n".repeat(2)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_blood-anything"))
        .args([
            "record",
            u.dir.to_str().unwrap(),
            "--count",
            "0",
            "--inputs",
        ])
        .arg(&inputs)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(cases(&u.dir).len(), 2);
    let reach = blood_anything::reach::saved(&u.dir).unwrap();
    assert_eq!(reach.complete(), Some(true), "{reach:?}");
}

#[test]
fn a_file_that_cannot_be_read_as_text_is_unknown_without_any_condition() {
    if common::python().is_none() {
        return;
    }
    let u = unit(
        "reach-bytes",
        "look.py",
        "def look(n: int) -> int:\n    return n + 1\n",
    );
    assert_eq!(record(&u.dir, 5).reach, None);
    std::fs::write(
        u.repo.join("look.py"),
        b"# -*- coding: latin-1 -*-\n# caf\xe9\ndef look(n: int) -> int:\n    return n + 1\n",
    )
    .unwrap();
    let reach = record(&u.dir, 5).reach.unwrap();
    assert_eq!(reach.unread, ["look.py"]);
    assert_eq!(reach.complete(), None);
    assert!(
        reach.gate_line().starts_with("unknown"),
        "{}",
        reach.gate_line()
    );
}

#[test]
fn a_search_that_cannot_be_prepared_does_not_stop_the_recording() {
    if !common::have("node") {
        return;
    }
    let u = unit("reach-setup", "fee.ts", FEE_TS);
    std::fs::create_dir_all(u.dir.join(".blood-anything/reach.json")).unwrap();
    let reach = record(&u.dir, 20).reach.unwrap();
    assert!(reach.unknown.is_some(), "{reach:?}");
    assert!(!cases(&u.dir).is_empty());
}

#[test]
fn a_search_without_time_to_prepare_says_so_and_the_recording_goes_on() {
    if !common::have("node") {
        return;
    }
    let u = unit("reach-no-time", "fee.ts", FEE_TS);
    let out = cli(&u.dir, "0.000001");
    assert!(out.status.success());
    let reach = blood_anything::reach::saved(&u.dir).unwrap();
    assert!(
        reach
            .unknown
            .as_deref()
            .is_some_and(|why| why.contains("BLOOD_ANYTHING_SEARCH_TIME")),
        "{reach:?}"
    );
    assert!(!cases(&u.dir).is_empty());
}

#[test]
fn source_texts_stay_out_of_a_class_that_reaches_outside() {
    if !common::have("node") {
        return;
    }
    let source = "import { existsSync } from 'node:fs'\n\
        export class Files {\n  private n: number\n  constructor(n: number) { this.n = n }\n  \
        look(path: string): number {\n    if (path.startsWith('secret-place')) return 1\n    \
        return existsSync('/') ? this.n : 4\n  }\n}\n";
    let u = unit("reach-class", "files.ts", source);
    record(&u.dir, 20);
    let text = std::fs::read_to_string(u.dir.join("cases.jsonl")).unwrap();
    assert!(text.contains("Files") && !text.contains("secret-place"));
}

#[test]
fn source_texts_stay_out_of_lists_and_objects_too() {
    let ts = "import { existsSync } from 'node:fs'\n\
        export function clean(args: string[], to: { path: string }): string {\n  \
        if (args.includes('--purge-it')) { return existsSync('/nowhere-at-all') ? 'there' : 'purged' }\n  \
        if (to.path === '--purge-it') return 'same'\n  \
        return args.length > 3 ? 'many' : 'few'\n}\n";
    let py = "import os\n\n\ndef clean(args: list[str]) -> str:\n    \
        if \"--purge-it\" in args:\n        os.path.exists(\"/nowhere-at-all\")\n        return \"purged\"\n    \
        return \"many\" if len(args) > 3 else \"few\"\n";
    for (name, file, source, runs) in [
        ("reach-list-ts", "clean.ts", ts, common::have("node")),
        ("reach-list-py", "clean.py", py, common::python().is_some()),
    ] {
        if !runs {
            continue;
        }
        let u = unit(name, file, source);
        let reach = record(&u.dir, 20).reach.unwrap();
        let text = std::fs::read_to_string(u.dir.join("cases.jsonl")).unwrap();
        assert!(!text.contains("--purge-it"), "{file}");
        assert!(
            reach
                .unreached
                .iter()
                .any(|r| r.condition.contains("--purge-it")),
            "{reach:?}"
        );
        assert!(text.contains("many"), "{file}");
    }
}

#[test]
fn the_block_of_a_unit_that_is_on_is_not_the_original() {
    if !common::have("node") {
        return;
    }
    let source = "export function sign(n: number): string {\n  return n > 0 ? 'up' : 'down'\n}\n";
    let u = unit("reach-on", "sign.ts", source);
    let before = record(&u.dir, 20).reach.unwrap();
    std::fs::write(u.dir.join("index.cjs"), "exports.sign = () => 'rust'\n").unwrap();
    blood_anything::enable::enable(&u.dir).unwrap();
    assert_ne!(
        std::fs::read_to_string(u.repo.join("sign.ts")).unwrap(),
        source
    );
    let on = record(&u.dir, 20).reach.unwrap();
    assert_eq!(
        (on.outcomes, on.reached),
        (before.outcomes, before.reached),
        "{on:?}"
    );
    assert!(on.unread.is_empty() && on.unreached.is_empty(), "{on:?}");
}

#[test]
fn an_original_that_writes_files_is_not_run_an_extra_time() {
    let ts = "import { existsSync, writeFileSync } from 'node:fs'\n\
        export function once(p: string): boolean {\n  if (existsSync(p)) return false\n  \
        writeFileSync(p, 'x')\n  return true\n}\n";
    let py = "import os\n\ndef once(p: str) -> bool:\n    if os.path.exists(p):\n        \
        return False\n    os.mkdir(p)\n    return True\n";
    for (name, file, source) in [("once-ts", "once.ts", ts), ("once-py", "once.py", py)] {
        if !common::have("node") || common::python().is_none() {
            return;
        }
        let u = unit(name, file, source);
        let made = u.repo.join("made");
        let inputs = u.repo.join("in.jsonl");
        let line = serde_json::json!({ "fn": "once", "args": [made.to_str().unwrap()] });
        std::fs::write(&inputs, format!("{line}\n")).unwrap();
        let outcome = harness::record(&RecordOptions {
            crate_dir: &u.dir,
            count: 0,
            inputs: Some(&inputs),
            module: None,
            resolve_from: None,
            node_args: &[],
            sandbox: false,
        })
        .unwrap();
        assert_eq!(cases(&u.dir)[0]["ok"], true, "{name}");
        let why = outcome.reach.unwrap().unknown.unwrap();
        assert!(why.contains("changes files"), "{why}");
    }
}

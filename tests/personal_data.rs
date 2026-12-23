//! `record`, `app record` and `report` on inputs that hold likely personal data: the warning names
//! kinds and counts, and no value reaches the output, a case's file name or the report.

use std::path::Path;
use std::process::{Command, Output};

mod common;

const EMAIL: &str = "erika@corp-mail.com";
const CARD: &str = "4111 1111 1111 1111";

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn tool(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_blood-anything"))
        .args(args)
        .output()
        .unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn holds_no_value(text: &str) {
    for value in [EMAIL, CARD, "erika", "corp-mail", "4111-1111"] {
        assert!(!text.contains(value), "{value} in:\n{text}");
    }
}

#[test]
fn record_and_report_name_kinds_and_never_values() {
    if !common::have("node") {
        return;
    }
    let dir = common::Scratch::unique("blood-anything-personal-unit");
    let root: &Path = &dir;
    write(
        &root.join("package.json"),
        "{\"name\":\"shop\",\"version\":\"1.0.0\"}\n",
    );
    write(
        &root.join("src/size.ts"),
        "export function size(s: string): number { return s.length; }\n",
    );
    let path = |p: &str| root.join(p).to_string_lossy().into_owned();
    let (project, unit) = (path(""), path("blood/size"));
    let out = tool(&[
        "bridge",
        &project,
        "src/size.ts",
        "--kind",
        "napi",
        "--out",
        &unit,
    ]);
    assert!(out.status.success(), "{}", text(&out));

    write(
        &root.join("clean.jsonl"),
        "{\"fn\":\"size\",\"args\":[\"user@example.com 4111 1111 1111 1112\"]}\n",
    );
    let out = tool(&["record", &unit, "--inputs", &path("clean.jsonl")]);
    assert!(out.status.success(), "{}", text(&out));
    assert!(!text(&out).contains("personal data"), "{}", text(&out));

    write(
        &root.join("inputs.jsonl"),
        &format!(
            "{{\"fn\":\"size\",\"args\":[\"{EMAIL}\"]}}\n{{\"fn\":\"size\",\"args\":[\"{EMAIL} {CARD}\"]}}\n"
        ),
    );
    let out = tool(&[
        "record",
        &unit,
        "--count",
        "0",
        "--inputs",
        &path("inputs.jsonl"),
    ]);
    let shown = text(&out);
    assert!(out.status.success(), "{shown}");
    assert!(
        shown.contains("Warning: 2 cases recorded from the inputs you supplied hold")
            && shown.contains("an email address in 2, a card number in 1"),
        "{shown}"
    );
    holds_no_value(&shown);

    write(
        &root.join("blood/size/src/port.rs"),
        "pub fn size(s: String) -> Result<f64, String> {\n    Ok(s.encode_utf16().count() as f64 + 1.0)\n}\n",
    );
    write(
        &root.join("blood/size/known-diffs.jsonl"),
        &format!(
            "// reviewed\n{{\"fn\":\"size\",\"args\":[\"{EMAIL}\"],\"actual\":{{\"ok\":20}},\"reason\":\"counts the end\"}}\n{{\"fn\":\"size\",\"args\":[\"{EMAIL} {CARD}\"],\"actual\":{{\"ok\":40}},\"reason\":\"counts the end\"}}\n"
        ),
    );
    let out = tool(&["report", &unit, "--min-ms", "1"]);
    assert!(out.status.success(), "{}", text(&out));
    let page = std::fs::read_to_string(root.join("blood/size/report/REPORT.md")).unwrap();
    let json = std::fs::read_to_string(root.join("blood/size/report/report.json")).unwrap();
    holds_no_value(&page);
    holds_no_value(&json);
    assert!(page.contains("2 accepted as known differences"), "{page}");
    let card: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(card["accepted"], 2, "{json}");
    let first = &card["intended"][0];
    assert_eq!(first["function"], "size");
    assert_eq!(first["line"], 2);
    let id = first["args"].as_str().unwrap();
    assert_eq!(id.len(), 16, "{id}");
    assert!(
        page.contains(&format!("| `size` | `{id}` | 2 | counts the end |")),
        "{page}"
    );
}

#[test]
fn a_supplied_input_with_the_name_of_a_generated_case_is_read() {
    if !common::have("node") {
        return;
    }
    let dir = common::Scratch::unique("blood-anything-personal-name");
    let root: &Path = &dir;
    write(&root.join("app.mjs"), "console.log(process.argv.length);\n");
    let inputs = root.join("inputs.jsonl");
    write(
        &inputs,
        &format!("{{\"name\":\"trap-001-contact\",\"args\":[\"ask\",\"{EMAIL}\"]}}\n"),
    );
    let out = tool(&[
        "app",
        "record",
        root.to_str().unwrap(),
        "--inputs",
        inputs.to_str().unwrap(),
        "--",
        "node",
        "app.mjs",
    ]);
    let shown = text(&out);
    assert!(out.status.success(), "{shown}");
    assert!(shown.contains("an email address in 1"), "{shown}");
    holds_no_value(&shown);
}

#[test]
fn app_record_names_kinds_and_keeps_values_out_of_case_names() {
    if !common::have("node") {
        return;
    }
    let dir = common::Scratch::unique("blood-anything-personal-app");
    let root: &Path = &dir;
    write(
        &root.join("app.mjs"),
        "const n = process.argv.slice(2).join(' ').length;\nconsole.log(n);\n",
    );
    let inputs = root.join("inputs.jsonl");
    write(
        &inputs,
        &format!(
            "{{\"args\":[\"{EMAIL}\",\"--full\"]}}\n{{\"args\":[\"{EMAIL}\",\"--full\"]}}\n{{\"name\":\"ask {EMAIL}\",\"args\":[\"ask\"]}}\n{{\"args\":[\"pay\"],\"stdin\":\"{CARD}\"}}\n{{\"args\":[\"hello\",\"user@example.com\"]}}\n"
        ),
    );
    let run = |extra: &[&str]| {
        let mut args = vec!["app", "record", root.to_str().unwrap(), "--inputs"];
        args.push(inputs.to_str().unwrap());
        args.extend(extra);
        args.extend(["--", "node", "app.mjs"]);
        let out = tool(&args);
        assert!(out.status.success(), "{}", text(&out));
        text(&out)
    };
    let shown = run(&[]);
    assert!(
        shown.contains("Warning: 2 cases recorded from the inputs you supplied hold")
            && shown.contains("an email address in 1, a card number in 1"),
        "{shown}"
    );
    holds_no_value(&shown);
    let names: Vec<String> = std::fs::read_dir(root.join("blood/app-cases"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    holds_no_value(&names.join("\n"));
    for name in [
        "input-001.toml",
        "input-002-ask.toml",
        "input-003-pay.toml",
        "input-004-hello.toml",
    ] {
        assert!(names.iter().any(|n| n == name), "{name} in {names:?}");
    }

    let shown = run(&["--json"]);
    let json: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(json["personal_data"]["cases"], 2, "{shown}");
    assert_eq!(json["personal_data"]["kinds"]["card_number"], 1, "{shown}");
    holds_no_value(&shown);

    write(&inputs, "{\"args\":[\"hello\",\"user@example.com\"]}\n");
    let shown = run(&["--json"]);
    let json: serde_json::Value = serde_json::from_str(&shown).unwrap();
    assert!(json.get("personal_data").is_none(), "{shown}");
}

#[test]
fn http_record_names_kinds_and_keeps_values_out_of_case_names() {
    if !common::have("node") {
        return;
    }
    let dir = common::Scratch::unique("blood-anything-personal-http");
    let root: &Path = &dir;
    write(
        &root.join("server.js"),
        "require('http').createServer((q, s) => { q.resume(); s.end('ok'); }).listen(Number(process.env.PORT), '127.0.0.1');\n",
    );
    let inputs = root.join("inputs.jsonl");
    write(
        &inputs,
        "{\"path\":\"/erika%40corp-mail.com\"}\n{\"method\":\"POST\",\"path\":\"/pay\",\"body_base64\":\"NDExMSAxMTExIDExMTEgMTExMQ==\"}\n{\"path\":\"/health\"}\n",
    );
    let out = tool(&[
        "app",
        "record",
        root.to_str().unwrap(),
        "--http",
        "--no-traps",
        "--inputs",
        inputs.to_str().unwrap(),
        "--",
        "node",
        "server.js",
    ]);
    let shown = text(&out);
    assert!(out.status.success(), "{shown}");
    assert!(
        shown.contains("an email address in 1, a card number in 1"),
        "{shown}"
    );
    holds_no_value(&shown);
    let names: Vec<String> = std::fs::read_dir(root.join("blood/app-cases/http"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    holds_no_value(&names.join("\n"));
    for name in [
        "input-001-get.toml",
        "input-002-post-pay.toml",
        "input-003-get-health.toml",
    ] {
        assert!(names.iter().any(|n| n == name), "{name} in {names:?}");
    }
}

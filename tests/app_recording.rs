mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ra-app-recording-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

fn cli(repo: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_blood-anything"))
        .args(args)
        .current_dir(repo)
        .output()
        .unwrap()
}

fn record(repo: &Path, args: &[&str]) -> serde_json::Value {
    let out = cli(repo, &[&["app", "record", ".", "--json"], args].concat());
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn replay(repo: &Path, build: &str) -> (u64, u64) {
    let out = cli(repo, &["app", "replay", ".", "--json", "--build", build]);
    let outcome: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!("{e}: {}", String::from_utf8_lossy(&out.stderr));
    });
    (
        outcome["passed"].as_u64().unwrap(),
        outcome["total"].as_u64().unwrap(),
    )
}

fn text(path: PathBuf) -> String {
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

const NOTE: &str = r#"import os, sys, time
now = int(time.time()) + int(os.environ.get("CLOCK_AHEAD", "0"))
with open("notes.txt", "w") as f:
    f.write(f"at={now} {sys.argv[1]}\n")
print("saved", sys.argv[1])
"#;

#[test]
fn a_clock_in_whole_seconds_is_noise_in_every_case() {
    if !common::have("python3") {
        return;
    }
    let inputs: String = (0..12)
        .map(|i| format!("{{\"args\": [\"n{i}\"]}}\n"))
        .collect();
    let repo = folder(
        "clock",
        &[
            ("note.py", NOTE),
            ("wrong.py", &NOTE.replace("at={now}", "on={now}")),
            ("plain.py", &NOTE.replace("at={now}", "at")),
            ("inputs.jsonl", &inputs),
        ],
    );
    let args = ["--no-traps", "--inputs", "inputs.jsonl", "--", "python3"];
    let outcome = record(&repo, &[&args[..], &["note.py"]].concat());
    assert_eq!(outcome["cases"], 12, "{outcome}");
    assert_eq!(
        outcome["noisy"].as_array().unwrap().len(),
        12,
        "every case writes the clock: {outcome}"
    );
    assert_eq!(
        text(repo.join("blood/app-cases/input-001-n0.out/notes.txt")),
        "at=[..] n0\n"
    );
    assert_eq!(
        replay(&repo, "env CLOCK_AHEAD=90000000 python3 note.py"),
        (12, 12),
        "the original passes its own recording years later"
    );
    assert_eq!(
        replay(&repo, "env CLOCK_AHEAD=90000000 python3 wrong.py"),
        (0, 12),
        "only the clock is a wildcard"
    );

    let plain = record(&repo, &[&args[..], &["plain.py"]].concat());
    std::fs::remove_dir_all(&repo).unwrap();
    assert_eq!(plain["noise"], serde_json::json!([]), "{plain}");
}

const STORE: &str = r#"import os, sys
path = os.path.join(sys.argv[1], sys.argv[3] if len(sys.argv) > 3 else "none")
verb = sys.argv[2] if len(sys.argv) > 2 else ""
if verb == "set":
    open(path, "w").write(sys.argv[4])
    print("set")
elif verb == "get":
    print(open(path).read() if os.path.exists(path) else "nothing")
elif verb == "del":
    if not os.path.exists(path):
        sys.exit("nothing to delete")
    os.remove(path)
    print("deleted")
"#;

#[test]
fn a_read_after_a_write_in_a_shared_folder_records_what_the_write_left() {
    if !common::have("python3") {
        return;
    }
    let repo = folder(
        "shared",
        &[
            ("store.py", STORE),
            (
                "wrong.py",
                &STORE.replace("print(open(path).read()", "print(open(path).read()[1:]"),
            ),
            (
                "inputs.jsonl",
                concat!(
                    "{\"name\": \"a-write\", \"args\": [\"set\", \"k\", \"blue\"]}\n",
                    "{\"name\": \"b-read\", \"args\": [\"get\", \"k\"]}\n",
                    "{\"name\": \"c-delete\", \"args\": [\"del\", \"k\"]}\n",
                    "{\"name\": \"d-read\", \"args\": [\"get\", \"k\"], \"stdin\": \"again\"}\n",
                ),
            ),
        ],
    );
    let shared = folder("shared-data", &[]);
    let data = shared.to_str().unwrap();
    let outcome = record(
        &repo,
        &[
            "--no-traps",
            "--inputs",
            "inputs.jsonl",
            "--db-dump",
            &format!("ls {data}"),
            "--",
            "python3",
            "store.py",
            data,
        ],
    );
    assert_eq!(outcome["cases"], 4, "{outcome}");
    assert_eq!(outcome["noise"], serde_json::json!([]), "{outcome}");
    assert_eq!(outcome["unstable"], serde_json::json!([]), "{outcome}");
    let stdout = |case: &str| text(repo.join(format!("blood/app-cases/{case}.stdout")));
    assert_eq!(
        ["a-write", "b-read", "c-delete", "d-read"].map(stdout),
        ["set\n", "blue\n", "deleted\n", "nothing\n"]
    );
    assert_eq!(replay(&repo, &format!("python3 store.py {data}")), (4, 4));
    assert_eq!(replay(&repo, &format!("python3 wrong.py {data}")), (3, 4));
    std::fs::remove_dir_all(&repo).unwrap();
    std::fs::remove_dir_all(&shared).unwrap();
}

const SERVER: &str = r#"import os, time
from http.server import BaseHTTPRequestHandler, HTTPServer

def now():
    return int(time.time()) + int(os.environ.get("CLOCK_AHEAD", "0"))

started = now()
items = []

class H(BaseHTTPRequestHandler):
    def answer(self, text):
        self.send_response(200)
        self.send_header("Content-Type", "text/plain")
        self.send_header("Content-Length", str(len(text)))
        self.end_headers()
        self.wfile.write(text.encode())
    def do_GET(self):
        if self.path == "/items":
            self.answer(f"items {','.join(items)}\n")
        elif self.path == "/started":
            self.answer(f"started {started}\n")
        else:
            self.answer(f"time {now()}\n")
    def do_POST(self):
        items.append(self.rfile.read(int(self.headers["Content-Length"])).decode())
        self.answer(f"added {len(items)}\n")
    def log_message(self, *args):
        pass

HTTPServer(("127.0.0.1", int(os.environ["PORT"])), H).serve_forever()
"#;

#[test]
fn a_server_clock_is_noise_and_its_state_still_follows_the_requests() {
    if !common::have("python3") {
        return;
    }
    let repo = folder(
        "server",
        &[
            ("server.py", SERVER),
            ("wrong.py", &SERVER.replace("time {now()}", "clock {now()}")),
            (
                "inputs.jsonl",
                concat!(
                    "{\"name\": \"a-write\", \"method\": \"POST\", \"path\": \"/items\", \"body\": \"tea\"}\n",
                    "{\"name\": \"b-read\", \"path\": \"/items\"}\n",
                    "{\"name\": \"c-started\", \"path\": \"/started\"}\n",
                    "{\"name\": \"d-time\", \"path\": \"/time\"}\n",
                ),
            ),
        ],
    );
    let outcome = record(
        &repo,
        &[
            "--http",
            "--no-traps",
            "--inputs",
            "inputs.jsonl",
            "--",
            "python3",
            "server.py",
        ],
    );
    assert_eq!(
        outcome["noisy"],
        serde_json::json!(["c-started", "d-time"]),
        "{outcome}"
    );
    let body = |case: &str| text(repo.join(format!("blood/app-cases/http/{case}.body")));
    assert_eq!(
        ["a-write", "b-read", "c-started", "d-time"].map(body),
        ["added 1\n", "items tea\n", "started [..]\n", "time [..]\n"]
    );
    assert_eq!(
        replay(&repo, "env CLOCK_AHEAD=90000000 python3 server.py"),
        (4, 4)
    );
    assert_eq!(
        replay(&repo, "env CLOCK_AHEAD=90000000 python3 wrong.py"),
        (3, 4)
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

const STOCK: &str = r#"import argparse, sys
p = argparse.ArgumentParser(prog="stock.py")
p.add_argument("verb", choices=["list", "count", "help-me", "quiet"])
verb = p.parse_args().verb
if verb == "list":
    print(open("data/items.dat").read(), end="")
elif verb == "count":
    try:
        print(len(open("stock.ini").read()))
    except OSError:
        sys.exit("cannot read stock.ini")
elif verb == "quiet":
    try:
        open("data/items.dat")
    except OSError:
        sys.exit("no stock")
else:
    print("usage")
"#;

#[test]
fn a_record_without_fresh_names_the_files_the_app_could_not_open() {
    if !common::have("python3") {
        return;
    }
    let repo = folder(
        "fresh",
        &[
            ("stock.py", STOCK),
            ("data/items.dat", "A1|4\n"),
            ("stock.ini", "unit=kg\n"),
            (
                "README.md",
                "```console\n$ python3 stock.py list\n$ python3 stock.py count\n$ python3 stock.py help-me\n$ python3 stock.py quiet\n```\n",
            ),
        ],
    );
    let run = ["--no-traps", "--", "python3", "stock.py"];
    let outcome = record(&repo, &run);
    assert_eq!(
        outcome["fresh_missing"],
        serde_json::json!({
            "cases": ["example-001-list", "example-002-count"],
            "paths": ["data/items.dat", "stock.ini"],
            "fresh": ["data", "stock.ini"],
        }),
        "{outcome}"
    );
    assert_eq!(
        outcome["failed_examples"],
        serde_json::json!(["example-001-list", "example-002-count", "example-004-quiet"]),
        "{outcome}"
    );
    let said = cli(&repo, &[&["app", "record", "."], &run[..]].concat());
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    assert_eq!(
        said.matches("--fresh data --fresh stock.ini").count(),
        1,
        "{said}"
    );
    assert!(said.contains("Warning: 2 cases failed"), "{said}");

    let with = record(
        &repo,
        &[&["--fresh", "data", "--fresh", "stock.ini"], &run[..]].concat(),
    );
    std::fs::remove_dir_all(&repo).unwrap();
    assert_eq!(with["fresh_missing"], serde_json::Value::Null, "{with}");
    assert_eq!(with["failed_examples"], serde_json::Value::Null, "{with}");
}

#[test]
fn an_example_that_fails_on_purpose_does_not_ask_for_fresh() {
    if !common::have("python3") {
        return;
    }
    let repo = folder(
        "purpose",
        &[
            ("stock.py", STOCK),
            ("data/items.dat", "A1|4\n"),
            ("stock.ini", "unit=kg\n"),
            (
                "README.md",
                "```console\n$ python3 stock.py help-me\n$ python3 stock.py data\n```\n",
            ),
        ],
    );
    let run = ["--no-traps", "--", "python3", "stock.py"];
    let outcome = record(&repo, &run);
    let said = cli(&repo, &[&["app", "record", "."], &run[..]].concat());
    std::fs::remove_dir_all(&repo).unwrap();
    let said = String::from_utf8_lossy(&said.stdout).into_owned();
    assert_eq!(
        outcome["fresh_missing"],
        serde_json::Value::Null,
        "{outcome}"
    );
    assert_eq!(
        outcome["failed_examples"],
        serde_json::json!(["example-002-data"]),
        "{outcome}"
    );
    assert!(!said.contains("Warning"), "{said}");
    assert!(said.contains("1 documented example failed"), "{said}");
}

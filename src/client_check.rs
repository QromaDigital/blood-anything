//! Offline SDK conformance scenarios. Both clients must independently satisfy each oracle.
use crate::walk::Canonical as _;
use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use serde_json::{Value, json};
use std::{io::Read, path::Path};

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum Suite {
    Sse,
    Retry,
    Cancel,
    Schema,
    Credentials,
    Memory,
    Transport,
}

struct Case {
    input: Value,
    expect: Value,
}
fn cases(suite: Suite) -> Vec<Case> {
    let mut cases = Vec::new();
    let mut add = |input, expect| cases.push(Case { input, expect });
    match suite {
        Suite::Sse => {
            // All byte boundaries, including UTF-8, CRLF, comments and an unterminated event.
            for (wire, events) in [
                (
                    "\u{feff}: ping\r\nevent: delta\r\ndata: 🦀\r\ndata: two\r\n\r\ndata: lost",
                    json!([["delta", "🦀\ntwo"]]),
                ),
                (
                    "data: a\r\rdata:\n\ndata:  b\n\n",
                    json!([["message", "a"], ["message", ""], ["message", " b"]]),
                ),
            ] {
                for split in 1..wire.len() {
                    add(json!({"wire":wire,"split":split}), json!({"events":events}));
                }
            }
        }
        Suite::Retry => {
            for (statuses, after, at) in [
                (vec![429, 503, 200], Some(2), vec![0, 2000, 2200]),
                (vec![503, 503, 503, 200], None, vec![0, 100, 300]),
                (vec![400, 200], None, vec![0]),
                (vec![429, 200], Some(5), vec![0]),
            ] {
                add(
                    json!({"statuses":statuses,"retry_after_s":after,"deadline_ms":3000,"max_attempts":3,"base_ms":100}),
                    json!({"status":statuses[at.len()-1],"attempts_ms":at}),
                );
            }
        }
        Suite::Cancel => {
            for (cancel, limit, attempts, stop, reason) in [
                (0, 500, 0, 0, "cancel"),
                (50, 500, 1, 50, "cancel"),
                (150, 500, 1, 150, "cancel"),
                (250, 500, 2, 250, "cancel"),
                (600, 240, 2, 240, "timeout"),
                (200, 200, 1, 200, "cancel"),
            ] {
                add(
                    json!({"cancel_ms":cancel,"deadline_ms":limit,"first_503_ms":100,"backoff_ms":100,"late_success_ms":700}),
                    json!({"attempts":attempts,"stop_ms":stop,"reason":reason,"live_tasks":0,"commits":0}),
                );
            }
        }
        Suite::Schema => {
            for value in [
                json!({"id":"1","mode":"new","future":{"items":[null,42]}}),
                json!({"id":"2","note":null}),
                json!({"id":"3","note":"","future":false}),
            ] {
                add(json!({"document":value}), json!({"forwarded":value}));
            }
            for invalid in [
                json!({"id":null}),
                json!({"note":"missing"}),
                json!({"id":3}),
            ] {
                add(json!({"document":invalid}), json!({"error":"invalid_id"}));
            }
        }
        Suite::Credentials => {
            for (target, expected) in [
                ("https://a.invalid/next", json!(["A", "A"])),
                ("https://b.invalid/next", json!(["A", null])),
                ("https://a.invalid:8443/next", json!(["A", null])),
                ("http://a.invalid/next", json!(["A"])),
            ] {
                add(
                    json!({"origin":"https://a.invalid/start","redirect":target,"credential":"A","next_client":"B"}),
                    json!({"markers":expected,"next_client":"B","logged_markers":[]}),
                );
            }
        }
        Suite::Memory => {
            for chunks in [64, 1024, 8192] {
                add(
                    json!({"chunks":chunks,"chunk_bytes":4096,"budget_bytes":262144}),
                    json!({"bytes":chunks*4096,"outstanding":0}),
                );
            }
        }
        Suite::Transport => {
            for os in ["linux", "macos", "windows"] {
                for (wire, expected) in [
                    (
                        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nX-ID: abc\r\n\r\n2\r\nok\r\n0\r\n\r\n",
                        json!({"status":200,"body":"ok","id":"abc"}),
                    ),
                    (
                        "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nok",
                        json!({"error":"incomplete"}),
                    ),
                    (
                        "HTTP/1.1 429 Slow\r\nContent-Length: 0\r\nx-id: xyz\r\n\r\n",
                        json!({"status":429,"body":"","id":"xyz"}),
                    ),
                ] {
                    add(json!({"os":os,"wire":wire}), expected);
                }
            }
        }
    }
    cases
}

fn plan(cases: &[Case]) -> Value {
    Value::Array(
        cases
            .iter()
            .enumerate()
            .map(|(i, c)| json!({"case":i+1,"input":c.input}))
            .collect(),
    )
}

fn read(path: &Path) -> Result<Value> {
    let mut buf = Vec::new();
    std::fs::File::open(path)?
        .take(1024 * 1024 + 1)
        .read_to_end(&mut buf)?;
    ensure!(buf.len() <= 1024 * 1024, "evidence exceeds 1 MiB");
    crate::replay_json::parse(&buf).map_err(|_| anyhow::anyhow!("invalid evidence JSON"))
}

fn validate(cases: &[Case], evidence: Value) -> Result<Vec<usize>> {
    let rows = evidence
        .as_array()
        .context("expected an array of observations")?;
    ensure!(
        rows.len() == cases.len(),
        "incomplete or extra observations"
    );
    let mut failed = Vec::new();
    for (index, (case, row)) in cases.iter().zip(rows).enumerate() {
        let n = index + 1;
        ensure!(
            row.as_object()
                .is_some_and(|r| r.len() == 3 && r.contains_key("observed"))
                && row["case"] == n
                && row["input"] == case.input,
            "missing, reordered or changed case {n}"
        );
        let mut observed = row["observed"].clone();
        let mut valid = true;
        if let Some(limit) = case.input["budget_bytes"].as_u64() {
            valid = observed
                .as_object_mut()
                .and_then(|m| m.remove("peak_bytes"))
                .and_then(|v| v.as_u64())
                .is_some_and(|v| (4096..=limit).contains(&v));
        }
        if !valid || observed != case.expect {
            failed.push(n);
        }
    }
    Ok(failed)
}

/// Without files, emit the public plan only. Reports never include submitted values.
pub fn run(
    suite: Suite,
    original: Option<&Path>,
    candidate: Option<&Path>,
) -> Result<(Value, bool)> {
    let cases = cases(suite);
    match (original, candidate) {
        (None, None) => Ok((plan(&cases), true)),
        (Some(a), Some(b)) => {
            ensure!(
                a.canonical()? != b.canonical()?,
                "provide separate captures"
            );
            let left = validate(&cases, read(a)?)?;
            let right = validate(&cases, read(b)?)?;
            let pass = left.is_empty() && right.is_empty();
            Ok((
                json!({"cases":cases.len(),"original_failed":left,"candidate_failed":right,"passed":pass}),
                pass,
            ))
        }
        _ => anyhow::bail!("supply both --original and --candidate, or neither to print a plan"),
    }
}

/// Exercise the built-in HTTP client on this host. Do not fill in other operating systems.
pub fn local_transport() -> Result<Value> {
    use std::{io::Write, net::TcpListener, time::Duration};
    let mut rows = Vec::new();
    let timeout = Duration::from_secs(5);
    for (index, case) in cases(Suite::Transport).into_iter().enumerate() {
        if case.input["os"] != std::env::consts::OS {
            continue;
        }
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let wire = case.input["wire"]
            .as_str()
            .context("missing wire")?
            .to_owned();
        let server = std::thread::spawn(move || -> Result<()> {
            let (mut stream, _) = listener.accept()?;
            stream.set_read_timeout(Some(timeout))?;
            stream.set_write_timeout(Some(timeout))?;
            crate::http::read_request(&mut stream)?;
            stream.write_all(wire.as_bytes())?;
            Ok(())
        });
        let request = serde_json::from_value(json!({"path":"/"}))?;
        let result = crate::http::exchange(addr, &request, timeout);
        if result.is_err() && !server.is_finished() {
            // Unblock accept if the client failed before connecting.
            let _ = std::net::TcpStream::connect_timeout(&addr, timeout);
        }
        server
            .join()
            .map_err(|_| anyhow::anyhow!("fixture server failed"))??;
        let observed = match result {
            Ok((r, _)) => {
                json!({"status":r.status,"id":r.headers.get("x-id"),"body":String::from_utf8(r.body)?})
            }
            Err(e)
                if e.root_cause().to_string()
                    == "the connection closed in the middle of the response" =>
            {
                json!({"error":"incomplete"})
            }
            Err(e) => return Err(e),
        };
        ensure!(
            observed == case.expect,
            "local transport differs in case {}",
            index + 1
        );
        rows.push(json!({"case":index+1,"input":case.input,"observed":observed}));
    }
    ensure!(rows.len() == 3, "unsupported platform");
    Ok(Value::Array(rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_missing_reordered_or_shared_wrong_answers() {
        for suite in Suite::value_variants() {
            let c = cases(*suite);
            let mut evidence = plan(&c);
            for (i, case) in c.iter().enumerate() {
                evidence[i]["observed"] = case.expect.clone();
                if matches!(suite, Suite::Memory) {
                    evidence[i]["observed"]["peak_bytes"] = json!(4096);
                }
            }
            assert!(validate(&c, evidence.clone()).unwrap().is_empty());
            if matches!(suite, Suite::Memory) {
                evidence[0]["observed"]["peak_bytes"] = json!(262145);
            } else {
                evidence[0]["observed"] = json!(null);
            }
            assert_eq!(validate(&c, evidence.clone()).unwrap(), [1]);
            evidence[0]["case"] = json!(2);
            assert!(validate(&c, evidence.clone()).is_err());
            evidence.as_array_mut().unwrap().pop();
            assert!(validate(&c, evidence).is_err());
        }
    }
}

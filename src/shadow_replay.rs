//! Replay sampled original requests through an isolated, line-oriented adapter.
//! No connection to a live dependency is needed by the replay protocol.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const LIMIT: usize = 1 << 20;
const MAX_EVENTS: usize = 1024;

/// One completed request. The caller chooses a lossless text encoding for binary values.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trace {
    pub input: String,
    pub events: Vec<Event>,
    pub output: String,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Event {
    Call {
        call: String,
        request: String,
        reply: String,
    },
    Check {
        check: String,
        value: String,
    },
}

impl Trace {
    /// Serialize a complete trace before writing it. Use a single writer behind a bounded queue.
    pub fn write_line(&self, mut writer: impl Write) -> Result<()> {
        self.validate()?;
        let mut bytes = serde_json::to_vec(self)?;
        ensure!(bytes.len() < LIMIT, "trace too large");
        bytes.push(b'\n');
        writer.write_all(&bytes)?;
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            self.events.len() <= MAX_EVENTS
                && self.events.iter().any(|e| matches!(e, Event::Call { .. })),
            "expected a dependency call"
        );
        for event in &self.events {
            let name = match event {
                Event::Call { call, .. } => call,
                Event::Check { check, .. } => check,
            };
            ensure!(!name.trim().is_empty(), "missing event name");
        }
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct Failure {
    case: usize,
    step: usize,
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_different_byte: Option<usize>,
}

#[derive(Debug, Serialize, Default)]
pub struct Report {
    pub cases: usize,
    pub matched: usize,
    pub replies_sent: usize,
    pub failures: Vec<Failure>,
}

fn line(reader: &mut impl BufRead) -> std::io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    if reader.take(LIMIT as u64).read_until(b'\n', &mut bytes)? == 0 {
        return Ok(None);
    }
    if bytes.last() != Some(&b'\n') {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(Some(bytes))
}

struct Session {
    case: usize,
    step: usize,
    progress: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}
impl Session {
    fn fail(&self, reason: &'static str) -> Failure {
        Failure {
            case: self.case,
            step: self.step,
            reason,
            first_different_byte: None,
        }
    }
    fn compare(
        &self,
        name: &'static str,
        expected: &str,
        got: Option<&str>,
    ) -> Result<(), Failure> {
        let got = got.ok_or_else(|| self.fail("protocol"))?;
        if expected == got {
            return Ok(());
        }
        let mut error = self.fail(name);
        error.first_different_byte = Some(
            expected
                .bytes()
                .zip(got.bytes())
                .take_while(|(a, b)| a == b)
                .count(),
        );
        Err(error)
    }
    fn dialog(
        &mut self,
        trace: &Trace,
        mut input: impl Write,
        mut output: impl BufRead,
    ) -> Result<(), Failure> {
        let send = |input: &mut dyn Write, data: Value| {
            writeln!(input, "{data}").and_then(|()| input.flush())
        };
        send(&mut input, json!({"input":trace.input})).map_err(|_| self.fail("input"))?;
        for step in 0..=trace.events.len() {
            self.step = step + 1;
            let bytes = line(&mut output)
                .map_err(|_| self.fail("invalid frame"))?
                .ok_or_else(|| self.fail("missing frame"))?;
            let value =
                crate::replay_json::parse(&bytes).map_err(|_| self.fail("invalid frame"))?;
            let fields = value.as_object().ok_or_else(|| self.fail("protocol"))?;
            if fields.len() != if step < trace.events.len() { 2 } else { 1 } {
                return Err(self.fail("unexpected fields"));
            }
            match trace.events.get(step) {
                Some(Event::Call {
                    call,
                    request,
                    reply,
                }) => {
                    self.compare("call", call, value["call"].as_str())?;
                    self.compare("request", request, value["request"].as_str())?;
                    send(&mut input, json!({"reply":reply})).map_err(|_| self.fail("reply"))?;
                    self.progress
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                Some(Event::Check {
                    check,
                    value: expected,
                }) => {
                    self.compare("checkpoint", check, value["check"].as_str())?;
                    self.compare("value", expected, value["value"].as_str())?;
                }
                None => self.compare("output", &trace.output, value["output"].as_str())?,
            }
        }
        drop(input);
        if !matches!(output.fill_buf(), Ok([])) {
            return Err(self.fail("extra output"));
        }
        Ok(())
    }
}

fn run_case(
    case: usize,
    trace: Trace,
    cmd: &mut Command,
    timeout: Duration,
) -> (usize, Result<(), Failure>) {
    let mut state = Session {
        case,
        step: 0,
        progress: Default::default(),
    };
    cmd.stdout(Stdio::piped()).stderr(Stdio::null());
    let Ok((mut child, _tracked)) = crate::process::spawn_with(cmd, Stdio::piped()) else {
        return (0, Err(state.fail("launch")));
    };
    let input = child.stdin.take().expect("piped stdin");
    let output = child.stdout.take().expect("piped stdout");
    let (tx, rx) = std::sync::mpsc::channel();
    let start = Instant::now();
    let progress = state.progress.clone();
    let worker = std::thread::Builder::new().spawn(move || {
        let result = state.dialog(&trace, input, BufReader::new(output));
        let _ = tx.send((
            state.progress.load(std::sync::atomic::Ordering::Relaxed),
            result,
        ));
    });
    let error = |reason| Failure {
        case,
        step: 0,
        reason,
        first_different_byte: None,
    };
    if worker.is_err() {
        crate::process::kill(&mut child);
        return (0, Err(error("worker")));
    }
    let result = match rx.recv_timeout(timeout) {
        Ok((count, Ok(()))) => loop {
            if start.elapsed() >= timeout {
                break (count, Err(error("timeout")));
            }
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return (count, Ok(())),
                Ok(Some(_)) => return (count, Err(error("exit"))),
                Ok(None) => std::thread::sleep(Duration::from_millis(2)),
                _ => break (count, Err(error("exit"))),
            }
        },
        Ok(failure) => failure,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => (
            progress.load(std::sync::atomic::Ordering::Relaxed),
            Err(error("timeout")),
        ),
        Err(_) => (0, Err(error("worker"))),
    };
    crate::process::kill(&mut child);
    drop(worker);
    result
}

/// Consume one trace at a time. Stop on the first divergence, including malformed or incomplete runs.
pub fn replay(
    mut reader: impl BufRead,
    build: &str,
    timeout: Duration,
    isolated: bool,
    expected: Option<usize>,
) -> Result<Report> {
    let args = crate::app::shell_split(build)?;
    ensure!(
        !args.is_empty() && !timeout.is_zero() && expected != Some(0),
        "expected a command, positive timeout and positive case count"
    );
    let mut cmd = Command::new(&args[0]);
    cmd.args(&args[1..]).env_clear();
    for key in ["PATH", "SystemRoot", "WINDIR"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let scratch = crate::app::temp_dir("dependency-replay")?;
    let result = (|| {
        if !isolated {
            cmd = crate::process::Sandbox {
                read_only: Path::new("."),
                scratch: &scratch,
                writable: &[],
                loopback: false,
            }
            .wrap(&cmd, false)?;
        }
        let mut report = Report::default();
        while let Some(bytes) =
            line(&mut reader).context("trace must be newline-terminated and at most 1 MiB")?
        {
            report.cases += 1;
            ensure!(expected.is_none_or(|n| report.cases <= n), "extra trace");
            let trace: Trace = crate::replay_json::parse(&bytes)
                .and_then(serde_json::from_value)
                .map_err(|_| anyhow::anyhow!("invalid trace at case {}", report.cases))?;
            trace.validate()?;
            let (sent, outcome) = run_case(report.cases, trace, &mut cmd, timeout);
            report.replies_sent += sent;
            if let Err(failure) = outcome {
                report.failures.push(failure);
                return Ok(report);
            }
            report.matched += 1;
        }
        ensure!(
            report.cases > 0 && expected.is_none_or(|n| report.cases == n),
            "empty or incomplete trace set"
        );
        Ok(report)
    })();
    let _ = std::fs::remove_dir_all(scratch);
    result
}

/// Call this only for approved, sanitized requests. One capture belongs to one request.
/// A dropped capture does not publish a partial trace.
pub struct Capture {
    input: String,
    events: Vec<Event>,
    remaining: Option<usize>,
}
impl Capture {
    pub fn new(input: String) -> Self {
        Self {
            remaining: LIMIT.checked_sub(input.len()),
            input,
            events: vec![],
        }
    }
    // Do not clone an unbounded reply or keep a plausible partial trace after overflow.
    fn reserve(&mut self, fields: &[&str]) -> bool {
        if self.events.len() >= MAX_EVENTS {
            self.remaining = None;
        }
        for part in fields {
            self.remaining = self.remaining.and_then(|n| n.checked_sub(part.len()));
        }
        self.remaining.is_some()
    }
    pub fn check(&mut self, check: &str, value: &str) {
        if !self.reserve(&[check, value]) {
            return;
        }
        self.events.push(Event::Check {
            check: check.into(),
            value: value.into(),
        });
    }
    /// Run the real dependency exactly once. For async clients use record_reply after await.
    pub fn call(&mut self, name: &str, request: &str, once: impl FnOnce() -> String) -> String {
        let reply = once();
        self.record_reply(name, request, &reply);
        reply
    }
    pub fn record_reply(&mut self, name: &str, request: &str, reply: &str) {
        if !self.reserve(&[name, request, reply]) {
            return;
        }
        self.events.push(Event::Call {
            call: name.into(),
            request: request.into(),
            reply: reply.into(),
        });
    }
    /// Never block the response on replay. Count each rejection in service metrics.
    pub fn submit(
        self,
        output: String,
        queue: &std::sync::mpsc::SyncSender<Vec<u8>>,
    ) -> Result<()> {
        ensure!(
            self.remaining.is_some_and(|n| output.len() <= n),
            "capture exceeds budget"
        );
        let mut line = Vec::new();
        Trace {
            input: self.input,
            events: self.events,
            output,
        }
        .write_line(&mut line)?;
        queue
            .try_send(line)
            .map_err(|_| anyhow::anyhow!("capture queue full or disconnected"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_second_call_or_blocked_producer() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut count = 0;
        let mut capture = Capture::new("one".into());
        capture.check("normalize", "one");
        let answer = capture.call("model", "one", || {
            count += 1;
            "reply".into()
        });
        capture.submit(answer.clone(), &tx).unwrap();
        assert_eq!(count, 1);
        let mut other = Capture::new("two".into());
        other.record_reply("model", "two", "next");
        assert!(other.submit("next".into(), &tx).is_err());
        let trace: Trace = serde_json::from_slice(&rx.recv().unwrap()).unwrap();
        assert_eq!(trace.output, answer);
        assert_eq!(trace.events.len(), 2);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn overflow_rejects_the_whole_trace_without_changing_the_live_result() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let mut sample = Capture::new(String::new());
        sample.record_reply("first", "a", "b");
        let result = sample.call("second", "c", || "x".repeat(LIMIT + 1));
        assert_eq!(result.len(), LIMIT + 1);
        assert!(sample.submit("ok".into(), &tx).is_err());
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn reject_drift_before_disclosing_replies() {
        let trace = Trace {
            input: "a".into(),
            events: vec![
                Event::Call {
                    call: "api".into(),
                    request: "abc".into(),
                    reply: "secret1".into(),
                },
                Event::Call {
                    call: "api".into(),
                    request: "abc".into(),
                    reply: "secret2".into(),
                },
            ],
            output: "done".into(),
        };
        let mut s = Session {
            case: 1,
            step: 0,
            progress: Default::default(),
        };
        let mut buf = Vec::new();
        let call = r#"{"call":"api","request":"abc"}"#;
        let ok = format!("{call}\n{call}\n{{\"output\":\"done\"}}\n");
        s.dialog(&trace, &mut buf, ok.as_bytes()).unwrap();
        assert_eq!(
            String::from_utf8(buf).unwrap(),
            "{\"input\":\"a\"}\n{\"reply\":\"secret1\"}\n{\"reply\":\"secret2\"}\n"
        );
        for bad in [
            ok.replace("abc", "abz"),
            ok.replace("api", "API"),
            ok.replace("\"call\":", "\"call\":\"wrong\",\"call\":"),
            format!("{ok}extra\n"),
            ok.replace("done", "secret3"),
            format!("{call}\n"),
        ] {
            let mut buf = Vec::new();
            let e = s.dialog(&trace, &mut buf, bad.as_bytes()).unwrap_err();
            assert!(!serde_json::to_string(&e).unwrap().contains("secret"));
            if e.step == 1 {
                assert_eq!(buf, b"{\"input\":\"a\"}\n");
            }
        }
    }
    #[test]
    fn no_vacuous_or_truncated_pass() {
        for bytes in [
            "",
            "{}\n",
            "{\"input\":\"x\",\"events\":[],\"output\":\"x\"}\n",
            "{}",
        ] {
            assert!(
                replay(
                    bytes.as_bytes(),
                    "missing",
                    Duration::from_secs(1),
                    true,
                    None
                )
                .is_err()
            );
        }
        assert!(line(&mut vec![b'a'; LIMIT + 1].as_slice()).is_err());
    }
}

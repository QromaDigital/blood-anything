//! Convert a complete saved gate verdict. Never rerun the gate or copy its diagnostics.
use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use blood_anything::{audit::Count, evidence::Outcome, gate::HeldOutCounts};
use serde::Deserialize;
use serde_json::value::RawValue;

#[derive(Deserialize)]
struct Report<'a> {
    schema: String,
    at: String,
    port: String,
    passed: bool,
    failed: Vec<String>,
    #[serde(rename = "notes")]
    _notes: Vec<String>,
    #[serde(rename = "comparison")]
    _comparison: serde_json::Map<String, serde_json::Value>,
    #[serde(borrow)]
    checks: Vec<&'a RawValue>,
    #[serde(borrow)]
    progress: Option<&'a RawValue>,
    #[serde(borrow)]
    behavior: Option<&'a RawValue>,
    #[serde(borrow)]
    held_out: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Progress {
    passing: usize,
    known_failing: usize,
    failing: usize,
    total: usize,
    #[serde(default)]
    listed: usize,
    #[serde(default)]
    fixed: Vec<Fixed>,
}

#[derive(Deserialize)]
struct Fixed {
    line: usize,
    entry: String,
}

#[derive(Deserialize)]
struct Check {
    name: String,
    passed: bool,
    outcome: Option<Outcome>,
    #[serde(rename = "detail")]
    _detail: String,
    #[serde(rename = "fix")]
    _fix: Option<String>,
}

// Serde also accepts positional arrays for structs. A gate and its checks are objects.
// Do not echo the offending value from a deserialization error to the CI log.
fn object<'a, T: Deserialize<'a>>(input: &'a str) -> Result<T> {
    ensure!(
        input.trim_start().starts_with('{'),
        "expected a gate JSON object"
    );
    serde_json::from_str(input).map_err(|_| anyhow::anyhow!("invalid or incomplete gate JSON"))
}

fn checks(input: &str) -> Result<Vec<Check>> {
    let report: Report<'_> = object(input)?;
    ensure!(
        report.schema == blood_anything::state::schema("gate"),
        "expected gate JSON from `gate --json`"
    );
    ensure!(
        !report.at.trim().is_empty() && !report.port.trim().is_empty(),
        "incomplete gate stamp"
    );
    let checks = report
        .checks
        .iter()
        .map(|raw| object::<Check>(raw.get()))
        .collect::<Result<Vec<_>>>()?;
    let mut names = HashSet::new();
    for check in &checks {
        let id = check.name.as_str();
        ensure!(
            !id.is_empty()
                && id.trim() == id
                && !id
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}')),
            "invalid gate check name"
        );
        ensure!(names.insert(id), "duplicate gate check");
        ensure!(
            check
                .outcome
                .is_none_or(|o| (o == Outcome::Failed) != check.passed),
            "gate check outcome disagrees with its verdict"
        );
    }
    let failures = checks.iter().filter(|c| !c.passed).map(|c| &c.name);
    ensure!(
        failures.eq(&report.failed) && report.passed == report.failed.is_empty(),
        "gate verdict disagrees with the checks"
    );

    // Only require checks the gate always emits on that path. A failed
    // build can prevent replay, and lifted crates have no bindings.
    let failed = |name: &str| report.failed.iter().any(|check| check == name);
    let mut required = vec!["fmt", "clippy", "cargo test", "unsafe", "ported"];
    if names.contains("lifted") {
        let replay = [
            "build", "behavior", "api", "batch", "canary", "held-out", "coverage",
        ];
        ensure!(
            !replay.iter().any(|id| names.contains(id)),
            "mixed lifted and bound gate checks"
        );
    } else {
        required.extend(["runtime", "spawns", "tests", "error cases", "panics"]);
        required.extend(["build", "coverage"]);
        // When cases are absent the gate reports a behavior failure even
        // after a failed build. A successful replay still requires a build.
        if failed("build") {
            ensure!(
                !names.contains("api") && (!names.contains("behavior") || failed("behavior")),
                "replay cannot succeed after a failed build"
            );
        } else {
            required.push("behavior");
            if !failed("behavior") {
                required.push("api");
            }
        }
        // Even an unsuccessful replay emits api. Missing cases can
        // produce a failed behavior check without a recording or replay.
        if names.contains("api") {
            required.push("recording");
        }
        ensure!(
            !names.contains("batch") || names.contains("api"),
            "batch check without a replay"
        );
        let clean = !failed("build") && !failed("behavior") && !failed("api") && !failed("batch");
        ensure!(
            names.contains("held-out") == clean,
            "held-out check disagrees with replay outcome"
        );
    }
    for name in required {
        ensure!(names.contains(name), "missing gate check: {name}");
    }
    if let Some(raw) = report.progress {
        let p: Progress = object(raw.get())?;
        let total = p
            .passing
            .checked_add(p.known_failing)
            .and_then(|n| n.checked_add(p.failing));
        // Only unlisted failures count against behavior. Listed failures
        // prevent held-out comparisons, but still produce a held-out check.
        ensure!(
            names.contains("api")
                && total == Some(p.total)
                && p.total > 0
                && (p.failing > 0) == failed("behavior")
                && (p.known_failing == 0 || report.held_out.is_none())
                && p.listed >= p.fixed.len()
                && (p.listed == 0 || names.contains("known failures"))
                && (p.fixed.is_empty() || failed("known failures"))
                && p.fixed
                    .iter()
                    .all(|f| f.line > 0 && !f.entry.trim().is_empty()),
            "gate progress disagrees with replay"
        );
        if let Some(raw) = report.behavior {
            let behavior: Count = object(raw.get())?;
            ensure!(
                behavior.matched == p.passing && behavior.total == p.total,
                "gate progress disagrees with behavior counts"
            );
        }
    } else if let Some(raw) = report.behavior {
        // Without a progress summary no known failures explain a shortfall.
        let behavior: Count = object(raw.get())?;
        ensure!(
            names.contains("api")
                && behavior.total > 0
                && behavior.matched <= behavior.total
                && (behavior.matched < behavior.total) == failed("behavior"),
            "behavior counts disagree with replay"
        );
    }
    if let Some(raw) = report.held_out {
        let h: HeldOutCounts = object(raw.get())?;
        let total = h.compared().context("invalid held-out total")?;
        // Missing exports can fail this check even with zero mismatches.
        ensure!(
            names.contains("held-out")
                && h.requested > 0
                && h.failed.checked_add(h.accepted).is_some_and(|n| n <= total)
                && (h.failed == 0 || failed("held-out"))
                && (total > 0 || h.nondeterministic > 0 || h.changed > 0 || !failed("held-out")),
            "held-out counts disagree with the gate"
        );
    }
    Ok(checks)
}

pub(crate) fn write(path: &Path) -> Result<()> {
    const LIMIT: u64 = 8 * 1024 * 1024;
    let mut input = String::new();
    File::open(path)
        .context("opening gate JSON")?
        .take(LIMIT + 1)
        .read_to_string(&mut input)
        .context("reading gate JSON")?;
    ensure!(input.len() as u64 <= LIMIT, "gate JSON exceeds 8 MiB");

    // Validate the entire report before emitting even a partial test suite.
    let checks = checks(blood_anything::lang::without_bom(&input))?;
    let failures = checks.iter().filter(|c| !c.passed).count();
    let skipped = |c: &Check| c.outcome.is_some_and(Outcome::skipped);
    let skips = checks.iter().filter(|c| skipped(c)).count();
    let mut out = std::io::stdout().lock();
    writeln!(out, r#"<?xml version="1.0" encoding="UTF-8"?>"#)?;
    writeln!(
        out,
        r#"<testsuite name="blood-anything gate" tests="{}" failures="{failures}" errors="0" skipped="{skips}">"#,
        checks.len()
    )?;
    for check in checks {
        let name = check
            .name
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;");
        write!(
            out,
            r#"  <testcase classname="blood-anything.gate" name="{name}""#
        )?;
        if skipped(&check) {
            let why = if check.outcome == Some(Outcome::Unsupported) {
                "Gate check not supported here"
            } else {
                "Gate check did not run"
            };
            writeln!(out, r#"><skipped message="{why}"/></testcase>"#)?;
        } else if check.passed {
            writeln!(out, "/>")?;
        } else {
            writeln!(out, r#"><failure message="Gate check failed"/></testcase>"#)?;
        }
    }
    writeln!(out, "</testsuite>")?;
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn report(progress: Value) -> String {
        let check_rows: Vec<Value> = [
            "fmt",
            "clippy",
            "cargo test",
            "unsafe",
            "ported",
            "runtime",
            "spawns",
            "tests",
            "error cases",
            "panics",
            "build",
            "coverage",
            "recording",
            "api",
            "behavior",
            "held-out",
            "known failures",
        ]
        .into_iter()
        .map(|name| json!({ "name": name, "passed": true, "detail": "x", "fix": null }))
        .collect();
        json!({
            "schema": blood_anything::state::schema("gate"),
            "at": "2026-12-15T00:00:00Z",
            "port": "1",
            "passed": true,
            "failed": [],
            "notes": [],
            "comparison": {},
            "checks": check_rows,
            "progress": progress,
        })
        .to_string()
    }

    #[test]
    fn gate_junit_rejects_a_fixed_known_failure_with_a_passing_check() {
        let progress = json!({
            "passing": 2,
            "known_failing": 0,
            "failing": 0,
            "total": 2,
            "listed": 1,
            "fixed": [{ "line": 1, "entry": "f 0123456789abcdef" }],
        });
        assert!(checks(&report(progress)).is_err());
    }

    #[test]
    fn gate_junit_rejects_listed_failures_without_the_known_failures_check() {
        let progress = json!({
            "passing": 1,
            "known_failing": 1,
            "failing": 0,
            "total": 2,
            "listed": 1,
        });
        let mut value: Value = serde_json::from_str(&report(progress)).unwrap();
        value["checks"]
            .as_array_mut()
            .unwrap()
            .retain(|check| check["name"] != "known failures");
        assert!(checks(&value.to_string()).is_err());
    }
}

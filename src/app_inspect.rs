//! Read an offline capture without contacting either server. Never echo arbitrary trace
//! fields, open paths named by trace data, or read a payload without explicit opt-in.
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Default)]
pub struct Filter<'a> {
    pub method: Option<&'a str>,
    pub status: Option<u16>,
    pub min_ms: u64,
    pub limit: usize,
    pub show_case: Option<usize>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub index: usize,
    pub method: String,
    pub status: Option<u16>,
    pub elapsed_ms: u64,
    pub request_bytes: usize,
    pub response_bytes: Option<usize>,
    pub result: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub case: Option<String>,
}

#[derive(Serialize)]
pub struct Payload {
    pub fixture_toml: String,
    pub response_body: String,
}

#[derive(Default, Serialize)]
pub struct Report {
    pub total: usize,
    pub selected: usize,
    pub statuses: BTreeMap<u16, usize>,
    pub outcomes: BTreeMap<String, usize>,
    pub slowest_ms: Option<u64>,
    pub rows: Vec<Row>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<Payload>,
}

fn open(root: &Path, relative: &Path) -> Result<std::fs::File> {
    let mut path = root.to_path_buf();
    for part in relative {
        path.push(part);
        ensure!(
            !path.symlink_metadata()?.is_symlink(),
            "unexpected link in capture"
        );
    }
    ensure!(path.is_file(), "expected a regular capture file");
    std::fs::File::open(&path).with_context(|| format!("opening {}", path.display()))
}

fn payload(root: &Path, row: &Row) -> Result<Payload> {
    ensure!(
        row.result == "saved",
        "exchange {} has no saved case. Only --save-cases writes plaintext fixtures",
        row.index
    );
    let dir = Path::new(crate::app::CASES_DIR).join(crate::http::HTTP_DIR);
    let read = |suffix| -> Result<String> {
        let path = dir.join(format!("capture-{:010}.{suffix}", row.index));
        let file = open(root, &path)?;
        // TOML escapes can expand an input byte into six characters.
        ensure!(
            file.metadata()?.len() <= 100 * 1024 * 1024,
            "capture file too large"
        );
        std::io::read_to_string(file).context("reading a saved UTF-8 capture")
    };
    let fixture_toml = read("toml")?;
    let response_body = read("body")?;
    let spec: toml_edit::DocumentMut = fixture_toml
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid saved TOML"))?;
    let method = spec
        .get("request")
        .and_then(|r| r.get("method"))
        .and_then(|v| v.as_str());
    let status = spec
        .get("response")
        .and_then(|r| r.get("status"))
        .and_then(|v| v.as_integer());
    ensure!(
        method == Some(&row.method)
            && status == row.status.map(i64::from)
            && Some(response_body.len()) == row.response_bytes,
        "saved case disagrees with the trace"
    );
    Ok(Payload {
        fixture_toml,
        response_body,
    })
}

pub fn inspect(root: &Path, filter: &Filter<'_>) -> Result<Report> {
    let valid_method = |s: &str| {
        matches!(
            s,
            "GET" | "POST" | "PATCH" | "PUT" | "DELETE" | "OPTIONS" | "HEAD" | "OTHER"
        )
    };
    let method = filter.method.map(str::to_ascii_uppercase);
    ensure!(
        method.as_deref().is_none_or(valid_method),
        "unknown method category"
    );
    // The wire reader stores any parsed u16, including custom status codes.
    // Preserve those observations even when filtering for a different status.
    let mut trace = BufReader::new(open(root, Path::new("trace.jsonl"))?);
    let mut report = Report::default();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if trace.by_ref().take(4097).read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        let index = report.total + 1;
        ensure!(buf.len() <= 4096, "trace line {index} is too long");
        let row: Row = serde_json::from_slice(&buf)
            .map_err(|_| anyhow::anyhow!("invalid trace at line {index}"))?;
        let saved = row.result == "saved";
        let failed = row.result == "upstream_error";
        ensure!(
            row.index == index
                && valid_method(&row.method)
                && matches!(
                    row.result.as_str(),
                    "metadata"
                        | "upstream_error"
                        | "saved"
                        | "sensitive"
                        | "unsupported_method"
                        | "ambiguous_header"
                        | "opaque_payload"
                )
                && row.case == saved.then(|| format!("capture-{index:010}"))
                && row.status.is_none() == failed
                && row.response_bytes.is_none() == failed,
            "inconsistent trace at line {index}"
        );
        report.total += 1;
        if method.as_ref().is_some_and(|m| *m != row.method)
            || filter.status.is_some_and(|s| Some(s) != row.status)
            || row.elapsed_ms < filter.min_ms
            || filter.show_case.is_some_and(|n| n != index)
        {
            continue;
        }
        report.selected += 1;
        if let Some(status) = row.status {
            *report.statuses.entry(status).or_default() += 1;
        }
        *report.outcomes.entry(row.result.clone()).or_default() += 1;
        report.slowest_ms = Some(report.slowest_ms.unwrap_or_default().max(row.elapsed_ms));
        if filter.show_case.is_some() {
            report.payload = Some(payload(root, &row)?);
        }
        if report.rows.len() < filter.limit {
            report.rows.push(row);
        }
    }
    ensure!(
        filter.show_case.is_none() || report.selected == 1,
        "no matching saved exchange"
    );
    Ok(report)
}

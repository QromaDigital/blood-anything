//! Audit of the inputs seen by the original. No replay, source analysis,
//! generator execution, or assumption that any particular input is valid.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::str::FromStr;

use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::bridge::{Kind, Manifest};
use crate::harness::CASES;
use crate::lang::Lang;
use crate::recording;

const LIMITATIONS: &str = "Recorded inputs only. Distinct inputs include positional and keyword arguments in wire order. Numeric intervals use binary64 and strict interiors. Marginal and pair counts cannot establish joint coverage, branch execution or parity.";
const MAX_LINE: usize = 16 * 1024 * 1024;
const MAX_DEPTH: usize = 1024;
// Verification can retain evidence for recordings too deep to hash for coverage.
pub(crate) const MAX_VERIFY_DEPTH: usize = 2 * MAX_DEPTH;
const MAX_INTERVALS: usize = 16;
const MAX_KEYS: usize = 1_000_000;

/// The audit could not cover every row within its resource budget. This is
/// distinct from malformed input, an invalid interval, or a missing recording.
#[derive(Debug)]
pub struct AuditLimit(String);

impl std::fmt::Display for AuditLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AuditLimit {}

#[derive(Debug, Clone, PartialEq)]
pub struct Interval {
    function: String,
    index: usize,
    lower: f64,
    upper: f64,
}

impl std::fmt::Display for Interval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}:{}:{}:{}",
            self.function, self.index, self.lower, self.upper
        )
    }
}

impl FromStr for Interval {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        const USAGE: &str =
            "expected FUNCTION:INDEX:LOWER:UPPER with a zero-based index and finite LOWER < UPPER";
        let mut parts = text.rsplitn(4, ':');
        let upper = parts.next().and_then(|s| s.parse::<f64>().ok());
        let lower = parts.next().and_then(|s| s.parse::<f64>().ok());
        let index = parts.next().and_then(|s| s.parse::<usize>().ok());
        let Some(function) = parts.next().filter(|s| !s.trim().is_empty()) else {
            return Err(USAGE.into());
        };
        match (index, lower, upper) {
            (Some(index), Some(lower), Some(upper))
                if lower.is_finite() && upper.is_finite() && lower < upper =>
            {
                Ok(Self {
                    function: function.into(),
                    index,
                    lower,
                    upper,
                })
            }
            _ => Err(USAGE.into()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema: String,
    pub scope: &'static str,
    pub language: &'static str,
    pub limitations: &'static str,
    pub cases: usize,
    pub unrecognized_cases: usize,
    pub distinct_limit: usize,
    pub distinct_counts_capped: bool,
    pub functions: Vec<Function>,
    pub classes: Vec<Class>,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub code: &'static str,
    pub severity: &'static str,
    pub export: String,
    pub argument: Option<usize>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Function {
    pub name: String,
    pub cases: usize,
    pub threw: usize,
    /// Original C outcomes for which the driver cannot rerun the port.
    pub not_rerun: usize,
    pub distinct_inputs: usize,
    pub parameters: Vec<Parameter>,
    pub intervals: Vec<Range>,
    pub pairs: Vec<Pair>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Parameter {
    /// Position in the recorded argument list, after removing derived C lengths.
    pub index: usize,
    pub name: String,
    pub omitted: usize,
    pub distinct: usize,
    pub shapes: BTreeMap<&'static str, usize>,
    #[serde(skip)]
    rest: bool,
    #[serde(skip)]
    keyword_only: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Range {
    pub argument: usize,
    pub lower: f64,
    pub upper: f64,
    pub omitted: usize,
    pub non_numeric: usize,
    pub non_finite: usize,
    pub below: usize,
    pub at_lower: usize,
    pub interior: usize,
    pub at_upper: usize,
    pub above: usize,
    /// In ascending order, splitting the strict interior at its quartiles.
    pub quarters: [usize; 4],
    pub distinct_interior_values: usize,
    pub distinct_interior_inputs: usize,
    pub finite_returns_inside: usize,
    pub threw_inside: usize,
    /// This argument strictly inside and all other selected arguments in closed ranges.
    pub interior_with_others_in_range: usize,
    pub finite_returns_with_others_in_range: usize,
}

/// Only rows where both arguments lie in their selected closed intervals.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Pair {
    pub left: usize,
    pub right: usize,
    pub less: usize,
    pub equal: usize,
    pub greater: usize,
}

/// Keep a scenario intact. Never credit a scheduled method if the constructor failed.
#[derive(Debug, Clone, Serialize, Default)]
pub struct Class {
    pub name: String,
    pub cases: usize,
    pub constructor_errors: usize,
    pub methods: BTreeMap<String, usize>,
    pub unrecognized_calls: usize,
}

// Bound the total number of retained hashes, without making the estimates depend
// on the order of exports in the recording. Counters at the limit are lower bounds.
#[derive(Hash, PartialEq, Eq)]
enum Metric {
    Inputs,
    Argument(usize),
    InteriorInputs(usize),
    InteriorValues(usize),
}

type Key = [u8; 32];

struct Counts {
    seen: HashSet<(usize, Metric, Key)>,
    limit: usize,
    capped: bool,
}

impl Counts {
    fn add(&mut self, function: usize, metric: Metric, key: Key, count: &mut usize) {
        let entry = (function, metric, key);
        if *count == self.limit {
            self.capped |= !self.seen.contains(&entry);
        } else if self.seen.insert(entry) {
            *count += 1;
        }
    }
}

fn digest(value: impl Serialize) -> Result<Key> {
    Ok(Sha256::digest(serde_json::to_vec(&value)?).into())
}

fn number(v: &Value, lang: Lang) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return Some(n);
    }
    if v.as_object()?.len() != 1 {
        return None;
    }
    // The Python recorder preserves the type of an integral float with this
    // marker, and writes an int outside ±2^53 as `$int`. An identically shaped
    // object in a JS recording is ordinary data.
    if lang == Lang::Python {
        if let Some(text) = v["$float"].as_str() {
            // The recorder writes `$float` only for whole-valued floats, such as `2.0`.
            return text
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite() && n.fract() == 0.0);
        }
        if let Some(text) = v["$int"].as_str() {
            return exact_integer(text);
        }
    }
    match v["$num"].as_str()? {
        "-0" => Some(-0.0),
        "NaN" => Some(f64::NAN),
        "Infinity" => Some(f64::INFINITY),
        "-Infinity" => Some(f64::NEG_INFINITY),
        _ => None,
    }
}

/// The `f64` for an integer written as digits, when binary64 holds it exactly:
/// 2^54 does, 2^54 + 1 does not, and 2^128 does although it is past `i128`. A
/// rounded value would make the interval arithmetic wrong, and a count of it
/// would say the input was covered when the port cannot see that number.
fn exact_integer(text: &str) -> Option<f64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    if text == "-0" || digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = text.parse::<f64>().ok().filter(|n| n.is_finite())?;
    // Fixed precision formats the exact integer held by binary64, without
    // exponent notation. Require the recorder's canonical decimal spelling.
    (format!("{n:.0}") == text).then_some(n)
}

// Use a fixed vocabulary. Even an unusual object key or a custom sentinel can
// contain private data and must never become a histogram label.
fn shape(v: &Value, lang: Lang) -> &'static str {
    if let Some(n) = number(v, lang) {
        return match n {
            _ if !n.is_finite() => "non_finite",
            0.0 if n.is_sign_negative() => "negative_zero",
            0.0 => "zero",
            _ if n < 0.0 && n.fract() == 0.0 => "negative_integer",
            _ if n < 0.0 => "negative_fractional",
            _ if n.fract() == 0.0 => "positive_integer",
            _ => "positive_fractional",
        };
    }
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(s) if s.is_empty() => "empty_string",
        Value::String(_) => "string",
        Value::Array(a) => array_shape(a),
        Value::Object(o) if o.is_empty() => "empty_object",
        Value::Object(o) if o.len() == 1 && v["$undefined"] == true => "undefined",
        Value::Object(o) if o.len() == 1 && o.keys().any(|k| k.starts_with('$')) => "marker",
        Value::Object(_) => "object",
    }
}

fn array_shape(a: &[Value]) -> &'static str {
    match a.len() {
        0 => "empty_array",
        1 => "singleton_array",
        _ => "multi_array",
    }
}

fn argument<'a>(row: &'a Value, param: &Parameter) -> Option<&'a Value> {
    let kw = row["kwargs"].get(&param.name);
    if param.keyword_only {
        kw
    } else {
        row["args"].get(param.index).or(kw)
    }
}

impl Range {
    fn edges(&self) -> [f64; 5] {
        let mid = self.lower.midpoint(self.upper);
        [
            self.lower,
            self.lower.midpoint(mid),
            mid,
            mid.midpoint(self.upper),
            self.upper,
        ]
    }

    fn thin_interior(&self) -> Option<String> {
        let edges = self.edges();
        for (i, &count) in self.quarters.iter().enumerate() {
            let (lo, hi) = (edges[i], edges[i + 1]);
            if count == 0 && lo.max(self.lower.next_up()) < hi {
                let start = if lo == self.lower { '(' } else { '[' };
                return Some(format!(
                    "No interior samples in {start}{lo}, {hi}). Probe that part of the range if valid."
                ));
            }
        }
        let finite = self.interior + self.below + self.above + self.at_lower + self.at_upper;
        (self.interior.saturating_mul(10) < finite).then(||format!(
            "Only {} of {finite} finite inputs are interior. Check the units and add more interior examples.", self.interior
        ))
    }

    fn observe(&mut self, value: Option<&Value>, lang: Lang) -> Option<f64> {
        let Some(v) = value else {
            self.omitted += 1;
            return None;
        };
        let Some(n) = number(v, lang) else {
            self.non_numeric += 1;
            return None;
        };
        if !n.is_finite() {
            self.non_finite += 1;
        } else if n < self.lower {
            self.below += 1;
        } else if n > self.upper {
            self.above += 1;
        } else {
            if n == self.lower {
                self.at_lower += 1;
            } else if n == self.upper {
                self.at_upper += 1;
            } else {
                self.interior += 1;
                let quarter = self.edges()[1..4].partition_point(|&cut| n >= cut);
                self.quarters[quarter] += 1;
            }
            return Some(n);
        }
        None
    }
}

impl Function {
    fn observe(
        &mut self,
        id: usize,
        manifest: &Manifest,
        row: &Value,
        counts: &mut Counts,
    ) -> Result<()> {
        let lang = manifest.language;
        self.cases += 1;
        self.not_rerun += usize::from(manifest.kind == Kind::CAbi && recording::c_not_rerun(row));
        let threw = row.get("ok").is_none();
        self.threw += usize::from(threw);
        let input = digest((
            &row["args"],
            row.get("kwargs")
                .filter(|v| v.as_object().is_some_and(|o| !o.is_empty())),
        ))?;
        counts.add(id, Metric::Inputs, input, &mut self.distinct_inputs);
        for p in &mut self.parameters {
            let (key, kind) = if p.rest {
                let tail = row["args"]
                    .as_array()
                    .and_then(|a| a.get(p.index..))
                    .unwrap_or_default();
                (digest(tail)?, array_shape(tail))
            } else if let Some(v) = argument(row, p) {
                (digest(v)?, shape(v, lang))
            } else {
                p.omitted += 1;
                continue;
            };
            counts.add(id, Metric::Argument(p.index), key, &mut p.distinct);
            *p.shapes.entry(kind).or_default() += 1;
        }
        if self.intervals.is_empty() {
            return Ok(());
        }
        let mut values = [None; MAX_INTERVALS];
        let mut all = true;
        for (i, range) in self.intervals.iter_mut().enumerate() {
            values[i] = range.observe(argument(row, &self.parameters[range.argument]), lang);
            all &= values[i].is_some();
        }
        // For a C call that writes through pointers, the driver wraps a
        // non-void return alongside the final contents of the output slots.
        let export = &manifest.exports[id];
        let result = if manifest.kind == Kind::CAbi && crate::codegen_c::writes(export) {
            &row["ok"]["return"]
        } else {
            &row["ok"]
        };
        let finite = number(result, lang).is_some_and(f64::is_finite);
        for (i, r) in self.intervals.iter_mut().enumerate() {
            if let Some(n) = values[i]
                && r.lower < n
                && n < r.upper
            {
                // Range diversity counts numeric values, including either zero as one value.
                let bits = if n == 0.0 { 0 } else { n.to_bits() };
                counts.add(
                    id,
                    Metric::InteriorValues(i),
                    digest(bits)?,
                    &mut r.distinct_interior_values,
                );
                counts.add(
                    id,
                    Metric::InteriorInputs(i),
                    input,
                    &mut r.distinct_interior_inputs,
                );
                r.threw_inside += usize::from(threw);
                r.finite_returns_inside += usize::from(finite);
                r.interior_with_others_in_range += usize::from(all);
                r.finite_returns_with_others_in_range += usize::from(all && finite);
            }
        }
        for (pair, (a, b)) in self
            .pairs
            .iter_mut()
            .zip(pair_indices(self.intervals.len()))
        {
            if let (Some(x), Some(y)) = (values[a], values[b]) {
                if x < y {
                    pair.less += 1;
                } else if x > y {
                    pair.greater += 1;
                } else {
                    pair.equal += 1;
                }
            }
        }
        Ok(())
    }
}

fn pair_indices(len: usize) -> impl Iterator<Item = (usize, usize)> {
    (0..len).flat_map(move |a| (a + 1..len).map(move |b| (a, b)))
}

impl Class {
    fn observe(&mut self, row: &Value) {
        self.cases += 1;
        if row["results"][0].get("error").is_some() {
            self.constructor_errors += 1;
            return;
        }
        for call in row["calls"].as_array().into_iter().flatten() {
            if let Some(n) = call["method"]
                .as_str()
                .and_then(|m| self.methods.get_mut(m))
            {
                *n += 1;
            } else {
                self.unrecognized_calls += 1;
            }
        }
    }
}

/// Inspect the bridge manifest and stream the original JSONL. A malformed or oversized
/// record stops the audit instead of silently removing evidence from the denominator.
pub fn audit(dir: &Path, intervals: &[Interval]) -> Result<Report> {
    // Like cases and contract, hold the snapshot until the final row is read.
    // This restores the recording after an interrupted fuzz or held-out round.
    let _lock = crate::fuzz::RecordingLock::take_recovered(dir)?;
    let m = Manifest::load(dir)?;
    let path = dir.join(CASES);
    let meta = path
        .metadata()
        .with_context(|| format!("reading {CASES} (run blood-anything record first)"))?;
    ensure!(meta.is_file(), "{CASES} must be a regular file");
    let file = std::fs::File::open(path).with_context(|| format!("reading {CASES}"))?;
    scan(&m, BufReader::new(file), intervals)
}

fn scan(m: &Manifest, reader: impl BufRead + Send, intervals: &[Interval]) -> Result<Report> {
    on_stack(MAX_DEPTH, move || scan_rows(m, reader, intervals))
}

// Parsing, hashing and dropping a Value all recurse. Keep them together on
// one bounded stack even when the caller is a small MCP or test thread.
fn on_stack<T: Send>(depth: usize, work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    let call = crate::mcp::this_call();
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(depth * 16 * 1024)
            .spawn_scoped(scope, move || call.enter(work))
            .map_err(|_| {
                AuditLimit("could not reserve a stack for inspecting recorded cases".into())
            })?
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    })
}

// parse_deep disables serde_json's limit. Check nesting before entering the
// parser, ignoring brackets in strings, including escaped quotes.
pub(crate) fn nesting(line: &str, limit: usize) -> usize {
    let mut bytes = line.bytes();
    let mut quoted = false;
    let mut depth = 0usize;
    let mut peak = 0;
    while let Some(b) = bytes.next() {
        match b {
            b'\\' if quoted => {
                bytes.next();
            }
            b'"' => quoted = !quoted,
            b'[' | b'{' if !quoted => {
                depth += 1;
                peak = peak.max(depth);
                if peak > limit {
                    break;
                }
            }
            b']' | b'}' if !quoted => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    peak
}

/// Check the exact snapshot that verify or Loosening is about to parse.
/// Avoid reserving a worker for ordinary shallow JSONL recordings.
pub(crate) fn inspect_rows<T: Send>(text: &str, work: impl FnOnce() -> T + Send) -> Result<T> {
    let mut peak = 0;
    for (i, line) in text.lines().enumerate() {
        ensure!(
            !crate::mcp::cancelled(),
            "recording inspection was cancelled"
        );
        if line.len() > 128 {
            peak = peak.max(nesting(line, MAX_VERIFY_DEPTH));
            ensure!(
                peak <= MAX_VERIFY_DEPTH,
                "{CASES} line {} exceeds the verification depth limit of {MAX_VERIFY_DEPTH}",
                i + 1
            );
        }
    }
    if peak > 128 {
        on_stack(peak.max(MAX_DEPTH), || Ok(work()))
    } else {
        Ok(work())
    }
}

fn parse_row(line: &str, n: usize) -> Result<Value> {
    if line.len() > MAX_DEPTH && nesting(line, MAX_DEPTH) > MAX_DEPTH {
        return Err(AuditLimit(format!(
            "{CASES} line {n} exceeds the audit depth limit of {MAX_DEPTH}"
        ))
        .into());
    }
    crate::harness::parse_deep(line).map_err(|_| anyhow::anyhow!("{CASES} line {n}: invalid JSON"))
}

fn scan_rows(m: &Manifest, mut reader: impl BufRead, intervals: &[Interval]) -> Result<Report> {
    ensure!(
        !m.exports.is_empty() || !m.classes.is_empty(),
        "no bridged exports to audit"
    );
    let mut functions = Vec::new();
    let mut by_name = BTreeMap::new();
    let mut metrics = 0;
    for f in &m.exports {
        ensure!(
            by_name.insert(f.name.as_str(), functions.len()).is_none(),
            "duplicate function in bridge manifest"
        );
        // The C driver derives size parameters from recorded buffers. Keep
        // one mapping for distributions, keyword arguments and interval checks.
        let parameters: Vec<_> = f
            .params
            .iter()
            .filter(|p| {
                m.kind != Kind::CAbi
                    || !matches!(crate::codegen_c::kind(p), crate::codegen_c::CKind::Len(_))
            })
            .enumerate()
            .map(|(index, p)| Parameter {
                index,
                name: p.name.clone(),
                rest: p.rest,
                keyword_only: p.keyword_only,
                ..Default::default()
            })
            .collect();
        metrics += 1 + parameters.len();
        functions.push(Function {
            name: f.name.clone(),
            parameters,
            ..Default::default()
        });
    }
    for i in intervals {
        let &id = by_name
            .get(i.function.as_str())
            .context("--interval must name a bridged function")?;
        let f = &mut functions[id];
        let arg = f
            .parameters
            .get(i.index)
            .context("--interval index outside the function's recorded parameters")?;
        ensure!(
            !arg.rest,
            "--interval needs a scalar position, not a rest parameter"
        );
        ensure!(
            f.intervals.len() < MAX_INTERVALS,
            "select at most {MAX_INTERVALS} intervals per function"
        );
        ensure!(
            !f.intervals.iter().any(|r| r.argument == i.index),
            "select one interval per parameter"
        );
        f.intervals.push(Range {
            argument: i.index,
            lower: i.lower,
            upper: i.upper,
            ..Default::default()
        });
        metrics += 2;
    }
    for f in &mut functions {
        f.intervals.sort_by_key(|i| i.argument);
        f.pairs = pair_indices(f.intervals.len())
            .map(|(a, b)| Pair {
                left: f.intervals[a].argument,
                right: f.intervals[b].argument,
                ..Default::default()
            })
            .collect();
    }
    let mut classes = Vec::new();
    let mut class_ids = BTreeMap::new();
    for c in &m.classes {
        ensure!(
            class_ids.insert(c.name.as_str(), classes.len()).is_none(),
            "duplicate class in bridge manifest"
        );
        classes.push(Class {
            name: c.name.clone(),
            methods: c
                .methods
                .iter()
                .map(|method| (method.name.clone(), 0))
                .collect(),
            ..Default::default()
        });
    }
    if metrics > MAX_KEYS {
        return Err(
            AuditLimit("too many declared parameters for the coverage audit".into()).into(),
        );
    }
    let limit = (MAX_KEYS / metrics.max(1)).min(65_536);
    let mut counts = Counts {
        seen: HashSet::new(),
        limit,
        capped: false,
    };
    let mut cases = 0;
    let mut unrecognized_cases = 0;
    let mut buf = Vec::new();
    for n in 1.. {
        ensure!(!crate::mcp::cancelled(), "coverage audit was cancelled");
        buf.clear();
        let len = reader
            .by_ref()
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut buf)
            .with_context(|| format!("reading {CASES} line {n}"))?;
        if len == 0 {
            break;
        }
        if len > MAX_LINE {
            return Err(AuditLimit(format!(
                "{CASES} line {n} exceeds the audit's {MAX_LINE}-byte limit"
            ))
            .into());
        }
        let mut line = std::str::from_utf8(&buf)
            .with_context(|| format!("{CASES} line {n}: invalid UTF-8"))?;
        if n == 1 {
            line = crate::lang::without_bom(line);
        }
        if line.trim().is_empty() {
            continue;
        }
        let row = parse_row(line, n)?;
        ensure!(
            recording::unknown_case_field(&row).is_none(),
            "{CASES} line {n}: unknown case field"
        );
        if let Some(reason) = recording::outcome_problem(&row) {
            anyhow::bail!("{CASES} line {n}: {reason}");
        }
        cases += 1;
        if let Some(&id) = row["fn"].as_str().and_then(|s| by_name.get(s)) {
            functions[id].observe(id, m, &row, &mut counts)?;
        } else if let Some(&id) = row["class"].as_str().and_then(|s| class_ids.get(s)) {
            classes[id].observe(&row);
        } else {
            unrecognized_cases += 1;
        }
    }
    let mut report = Report {
        schema: crate::state::schema("coverage"),
        scope: "recorded_inputs",
        language: m.language.name(),
        limitations: LIMITATIONS,
        cases,
        unrecognized_cases,
        distinct_limit: limit,
        distinct_counts_capped: counts.capped,
        functions,
        classes,
        findings: Vec::new(),
    };
    report.find_gaps();
    Ok(report)
}

impl Report {
    fn find_gaps(&mut self) {
        let mut flag = |name: &str, argument, severity, code, message: String| {
            self.findings.push(Finding {
                export: name.into(),
                argument,
                severity,
                code,
                message,
            });
        };
        if self.unrecognized_cases > 0 {
            flag(
                "",
                None,
                "warning",
                "unrecognized_cases",
                format!(
                    "{} cases name exports outside this manifest. Check that the recording belongs to this bridge.",
                    self.unrecognized_cases
                ),
            );
        }
        for f in &self.functions {
            let mut finding = |index, severity, code, message: &str| {
                flag(&f.name, index, severity, code, message.into())
            };
            if f.cases == 0 {
                finding(
                    None,
                    "warning",
                    "missing_export",
                    "No recorded calls. Record an ordinary input for this function.",
                );
                continue;
            }
            if f.not_rerun == f.cases {
                finding(
                    None,
                    "warning",
                    "no_replayable_cases",
                    "The C driver skips all recorded calls. Add a replayable input.",
                );
                continue;
            }
            if f.threw == f.cases {
                finding(
                    None,
                    "warning",
                    "errors_only",
                    "Every call threw or panicked. Include a successful call if possible.",
                );
            }
            if !f.parameters.is_empty() && f.distinct_inputs == 1 && self.distinct_limit > 1 {
                finding(
                    None,
                    "info",
                    "thin_inputs",
                    "Only one argument list. Try another valid input and a boundary.",
                );
            } else if !f.parameters.is_empty() && f.cases >= 5 && self.distinct_limit > 1 {
                if f.distinct_inputs < self.distinct_limit
                    && f.distinct_inputs.saturating_mul(10) <= f.cases
                {
                    finding(
                        None,
                        "info",
                        "thin_inputs",
                        "At least 90% of calls repeat an argument list. Review whether more varied inputs are useful.",
                    );
                }
                for p in &f.parameters {
                    if p.omitted == f.cases {
                        finding(
                            Some(p.index),
                            "info",
                            "omitted_argument",
                            "This parameter is always omitted. Try supplying a value.",
                        );
                    } else if p.distinct <= 1 && p.omitted == 0 {
                        finding(
                            Some(p.index),
                            "info",
                            "constant_argument",
                            "Only one supplied value. Vary it while holding other arguments fixed.",
                        );
                    } else if p.shapes.len() == 1
                        && p.omitted == 0
                        && p.shapes.keys().any(|k| {
                            matches!(*k, "string" | "multi_array" | "singleton_array" | "object")
                        })
                    {
                        finding(
                            Some(p.index),
                            "info",
                            "uniform_shape",
                            "Only one nonempty shape. Include empty or different-sized inputs if supported.",
                        );
                    }
                }
            }
            for r in &f.intervals {
                let mut gap =
                    |severity, code, text: &str| finding(Some(r.argument), severity, code, text);
                if r.interior == 0 {
                    gap(
                        "warning",
                        "no_interior",
                        "No values strictly inside the selected interval. Check the units and add interior inputs if valid.",
                    );
                } else {
                    if r.threw_inside == r.interior && f.threw != f.cases {
                        gap(
                            "warning",
                            "interior_errors_only",
                            "Every interior call threw or panicked. Try a valid combination of arguments.",
                        );
                    }
                    if let Some(reason) = r.thin_interior() {
                        gap("info", "thin_interior", &reason);
                    }
                    if r.interior_with_others_in_range.saturating_mul(2) < r.interior {
                        gap(
                            "info",
                            "thin_joint",
                            &format!(
                                "Only {} of {} interior calls meet all selected ranges. Add examples satisfying the ranges together.",
                                r.interior_with_others_in_range, r.interior
                            ),
                        );
                    }
                }
                if r.at_lower == 0 || r.at_upper == 0 {
                    gap(
                        "info",
                        "missing_boundary",
                        "At least one endpoint is absent. Probe the boundary and its neighbors if valid.",
                    );
                }
            }
            for (pair, (a, b)) in f.pairs.iter().zip(pair_indices(f.intervals.len())) {
                let (left, right) = (&f.intervals[a], &f.intervals[b]);
                if pair.equal == 0
                    && pair.less + pair.greater >= 5
                    && left.lower.max(right.lower) <= left.upper.min(right.upper)
                {
                    finding(
                        Some(pair.left),
                        "info",
                        "missing_equality",
                        &format!(
                            "No in-range equality with argument {}. Add a tie if the inputs share units and equality is valid.",
                            pair.right
                        ),
                    );
                }
            }
        }
        for c in &self.classes {
            if c.cases == 0 {
                flag(
                    &c.name,
                    None,
                    "warning",
                    "missing_export",
                    "No recorded scenarios. Exercise the constructor and a method.".into(),
                );
            } else if c.constructor_errors == c.cases {
                flag(
                    &c.name,
                    None,
                    "warning",
                    "errors_only",
                    "Every constructor threw. Include a successful scenario if possible.".into(),
                );
            } else {
                for (method, &n) in &c.methods {
                    if n == 0 {
                        flag(
                            &c.name,
                            None,
                            "info",
                            "missing_method",
                            format!(
                                "No scenario reached {method}. Include it in a valid sequence."
                            ),
                        );
                    }
                }
            }
        }
    }
}

/// Human summary. JSON also includes each parameter's complete shape histogram.
pub fn render(report: &Report) -> String {
    let mut out = format!(
        "{} cases, {} functions, {} classes\n{}\n",
        report.cases,
        report.functions.len(),
        report.classes.len(),
        report.limitations
    );
    if report.distinct_counts_capped {
        let _ = writeln!(
            out,
            "Distinct counts at {} are lower bounds.",
            report.distinct_limit
        );
    }
    for f in &report.functions {
        let _ = writeln!(
            out,
            "{}: {} calls, {} distinct inputs, {} threw",
            f.name, f.cases, f.distinct_inputs, f.threw
        );
        for r in &f.intervals {
            let _ = writeln!(
                out,
                "  args[{}] ({}, {}): {} interior, {} distinct values, {} distinct inputs, {} finite returns\n    {} lower / {} upper hits, {} outside, {} nonfinite, {} nonnumeric or omitted",
                r.argument,
                r.lower,
                r.upper,
                r.interior,
                r.distinct_interior_values,
                r.distinct_interior_inputs,
                r.finite_returns_inside,
                r.at_lower,
                r.at_upper,
                r.below + r.above,
                r.non_finite,
                r.non_numeric + r.omitted
            );
            if f.intervals.len() > 1 {
                let _ = writeln!(
                    out,
                    "    {} interior with all other arguments in their selected ranges, {} finite returns",
                    r.interior_with_others_in_range, r.finite_returns_with_others_in_range
                );
            }
        }
    }
    for c in &report.classes {
        let _ = writeln!(
            out,
            "{}: {} scenarios, {} constructor errors, {} of {} methods reached",
            c.name,
            c.cases,
            c.constructor_errors,
            c.methods.values().filter(|&&n| n > 0).count(),
            c.methods.len()
        );
    }
    for note in &report.findings {
        let arg = note
            .argument
            .map(|i| format!(" args[{i}]"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "{} {}{} [{}] {}",
            note.severity, note.export, arg, note.code, note.message
        );
    }
    out
}

#[cfg(test)]
mod tests;

//! Compare the two sides independently. The speedup can stay flat when both slow down.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

// JSON represents a non-finite result as null. Require all three fields to
// distinguish such a saved result from a baseline or truncated report.
// Keep this tolerance local to offline comparison, away from the budget gate.
#[derive(Default, Serialize, Deserialize)]
pub struct SavedRow {
    #[serde(rename = "fn")]
    name: String,
    cases: usize,
    #[serde(deserialize_with = "Option::deserialize")]
    original_ns: Option<f64>,
    #[serde(deserialize_with = "Option::deserialize")]
    rust_ns: Option<f64>,
    #[serde(deserialize_with = "Option::deserialize")]
    speedup: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    failing: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    port_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    crossing_ns: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    port_allocations: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    port_instructions: Option<f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    original_calls: BTreeMap<String, f64>,
}

impl SavedRow {
    fn measured(&self) -> Option<f64> {
        self.original_ns.filter(|t| *t > 0.0)?;
        self.speedup?;
        self.rust_ns.filter(|t| *t > 0.0)
    }
}

#[derive(Serialize)]
pub struct Comparison<'a> {
    #[serde(rename = "fn")]
    name: &'a str,
    status: &'static str,
    before: Option<&'a SavedRow>,
    after: Option<&'a SavedRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    change_pct: Option<f64>,
}

pub fn load(path: &Path) -> Result<BTreeMap<String, SavedRow>> {
    let read = || -> Result<_> {
        let rows: Vec<SavedRow> = serde_json::from_slice(&std::fs::read(path)?)
            .context("expected the array from bench --json (without --baseline)")?;
        let mut by_name = BTreeMap::new();
        for row in rows {
            ensure!(!row.name.trim().is_empty(), "missing function name");
            let name = row.name.clone();
            ensure!(
                by_name.insert(name.clone(), row).is_none(),
                "duplicate function {name:?}"
            );
        }
        Ok(by_name)
    };
    read().with_context(|| format!("reading {}", path.display()))
}

pub fn compare<'a>(
    before: &'a BTreeMap<String, SavedRow>,
    after: &'a BTreeMap<String, SavedRow>,
) -> Vec<Comparison<'a>> {
    let names: BTreeSet<_> = before.keys().chain(after.keys()).collect();
    names
        .into_iter()
        .map(|name| {
            let before = before.get(name);
            let after = after.get(name);
            let (status, change_pct) = match (before, after) {
                (None, _) => ("added", None),
                (_, None) => ("removed", None),
                (Some(a), Some(b)) if a.failing || b.failing => ("failing", None),
                (Some(a), Some(b)) if a.cases != b.cases => ("cases_changed", None),
                (Some(a), _) if a.cases == 0 => ("no_cases", None),
                (Some(a), Some(b)) => {
                    match a
                        .measured()
                        .zip(b.measured())
                        .map(|(a, b)| (b - a) / a * 100.0)
                        .filter(|pct| pct.is_finite())
                    {
                        Some(pct) => ("compared", Some(pct)),
                        None => ("invalid_time", None),
                    }
                }
            };
            Comparison {
                name,
                status,
                before,
                after,
                change_pct,
            }
        })
        .collect()
}

impl Comparison<'_> {
    pub fn line(&self) -> String {
        let ns =
            |time: Option<f64>| time.map_or_else(|| "n/a".to_owned(), |t| format!("{t:.2} ns"));
        let side = |row: Option<&SavedRow>| match row {
            Some(r) => format!(
                "{}, Blood {}, original {}",
                crate::counted(r.cases, "case"),
                ns(r.rust_ns),
                ns(r.original_ns)
            ),
            None => "-".to_owned(),
        };
        let change = match self.change_pct {
            Some(pct) => format!("{pct:+.1}% Blood time"),
            None => self.status.to_owned(),
        };
        format!(
            "{}  {change}  {} -> {}",
            self.name.escape_debug(),
            side(self.before),
            side(self.after)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_rows_keep_all_benchmark_measurements() {
        let live = blood_anything::harness::BenchRow {
            name: "parse".into(),
            cases: 2,
            original_ns: 10.0,
            rust_ns: 5.0,
            speedup: 2.0,
            failing: false,
            port_ns: Some(3.0),
            crossing_ns: Some(2.0),
            port_allocations: Some(1.0),
            port_instructions: Some(15.0),
            original_calls: BTreeMap::from([("scan".to_owned(), 1.0)]),
        };
        let saved = serde_json::to_value(live).unwrap();
        let row: SavedRow = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(serde_json::to_value(row).unwrap(), saved);
    }

    #[test]
    fn invalid_original_times_do_not_get_a_percentage() {
        let row = |original_ns| SavedRow {
            cases: 2,
            rust_ns: Some(5.0),
            original_ns: Some(original_ns),
            speedup: Some(2.0),
            ..Default::default()
        };
        let good = BTreeMap::from([("parse".into(), row(10.0))]);
        for original_ns in [-1.0, 0.0] {
            let bad = BTreeMap::from([("parse".into(), row(original_ns))]);
            for (before, after) in [(&good, &bad), (&bad, &good)] {
                let result = compare(before, after);
                assert_eq!(result[0].status, "invalid_time");
                assert!(result[0].change_pct.is_none());
            }
        }
    }

    #[test]
    fn only_matching_successful_measurements_get_a_percentage() {
        let row = |cases, rust_ns, failing| SavedRow {
            cases,
            rust_ns: Some(rust_ns),
            original_ns: Some(10.),
            speedup: Some(1.),
            failing,
            ..Default::default()
        };
        for (a, b, expected) in [
            (row(2, 10., true), row(2, 9., false), "failing"),
            (row(2, 10., false), row(2, 9., true), "failing"),
            (row(1, 10., false), row(2, 9., false), "cases_changed"),
            (row(0, 10., false), row(0, 9., false), "no_cases"),
            (row(2, 0., false), row(2, 9., false), "invalid_time"),
            (row(2, 5., false), row(2, -1., false), "invalid_time"),
            (
                row(2, f64::MIN_POSITIVE, false),
                row(2, 100., false),
                "invalid_time",
            ),
        ] {
            let old = BTreeMap::from([("f".into(), a)]);
            let new = BTreeMap::from([("f".into(), b)]);
            let result = compare(&old, &new);
            assert_eq!(result[0].status, expected);
            assert!(result[0].change_pct.is_none());
        }
    }
}

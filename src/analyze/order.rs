//! Runtime order is separate from the full import graph. A type-only edge can close a
//! cycle in the latter, but must never hide an executable prerequisite or carry its risks.
use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use crate::lang::Lang;
use crate::ts::exports::ExportedFn;

use super::{MIN_CANDIDATE_LOC, Report, Risk, Status, UnitBuild, UnitReport, crate_for};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Record,
    Review,
    Defer,
}

/// Ordered with hard stops first. These describe the unit or its import graph. Scanning
/// imports cannot establish that any particular function reaches the flagged operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Check {
    Parse,
    NameCollision,
    Blocked,
    Keep,
    Unresolved,
    OutsideScope,
    Workspace,
    UnknownPackage,
    Cycle,
    State,
    ClockOrRandom,
    Concurrency,
    Mutation,
    Stdout,
    Caution,
}

#[derive(Clone, Debug, Serialize)]
pub struct Evidence {
    pub kind: Check,
    /// The nearest unit with this signal. Equal distances break by unit id.
    pub unit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub also_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub action: Action,
    /// Longest chain of resolved, in-scope runtime dependencies. Leaves start at zero.
    pub runtime_wave: usize,
    pub runtime_dependencies: Vec<String>,
    pub checks: Vec<Evidence>,
}

#[derive(Default)]
pub(super) struct Step {
    deps: Vec<usize>,
    wave: usize,
    // One representative per check, regardless of how many paths reach the same unit.
    checks: BTreeMap<Check, (usize, usize)>,
    local: BTreeMap<Check, Option<String>>,
    collision: Option<Collision>,
}

struct Collision {
    detail: String,
    also_at: String,
}

/// A unit may have individually bridgeable exports yet be impossible to scaffold as
/// a group. Source names include kept exports and classes. Rust names only include
/// functions the generated crate would define.
#[derive(Default)]
pub(super) struct Names {
    defined: Vec<(String, String)>,
    functions: Vec<ExportedFn>,
}

impl Names {
    pub(super) fn add(&mut self, name: &str, file: &str, line: u32, port_function: bool) {
        self.defined
            .push((name.to_owned(), format!("{file}:{line}")));
        if port_function {
            self.functions.push(ExportedFn {
                name: name.to_owned(),
                file: file.to_owned(),
                line,
                ..Default::default()
            });
        }
    }

    pub(super) fn check(mut self, lang: Lang, step: &mut Step, unit: &mut UnitReport) {
        self.defined.sort();
        let (detail, at, also_at) = if let Some(pair) = self
            .defined
            .windows(2)
            .find(|w| w[0].0 == w[1].0 && !(lang == Lang::Ts && w[0].0 == "default"))
        {
            (
                format!("`{}` is defined twice.", pair[0].0),
                pair[0].1.clone(),
                pair[1].1.clone(),
            )
        } else if lang != Lang::C
            && let Some((a, b)) = crate::bridge::rust_name_clash(&self.functions)
        {
            (
                format!(
                    "`{}` and `{}` both become `{}` in Blood.",
                    a.name,
                    b.name,
                    crate::bridge::snake_case(&a.name)
                ),
                format!("{}:{}", a.file, a.line),
                format!("{}:{}", b.file, b.line),
            )
        } else {
            return;
        };
        unit.notes.push(format!(
            "{detail} Check `{at}` and `{also_at}` before bridging the unit."
        ));
        step.local.insert(Check::NameCollision, Some(at));
        step.collision = Some(Collision { detail, also_at });
    }
}

/// Reports are sorted by id after scoring, while import edges use discovery indices.
pub(super) fn steps(units: &[UnitBuild], reports: &[UnitReport]) -> Vec<Step> {
    let ids: HashMap<_, _> = reports
        .iter()
        .enumerate()
        .map(|(i, u)| (&u.id, i))
        .collect();
    let mut out: Vec<_> = reports.iter().map(|_| Step::default()).collect();
    for u in units {
        let step = &mut out[ids[&u.id]];
        step.deps = u.runtime_deps.iter().map(|&v| ids[&units[v].id]).collect();
        step.deps.sort_unstable();
        if !u.left_out.is_empty() {
            step.local.insert(Check::OutsideScope, None);
        }
        if u.unresolved_workspace {
            step.local.insert(Check::Workspace, None);
        }
    }
    out
}

impl Step {
    pub(super) fn observe(&mut self, file: &str, line: u32, mutates: bool, prints: bool) {
        for (found, check) in [(mutates, Check::Mutation), (prints, Check::Stdout)] {
            if found {
                self.local
                    .entry(check)
                    .or_insert_with(|| Some(format!("{file}:{line}")));
            }
        }
    }

    fn inspect(&mut self, r: &Report, i: usize) {
        let u = &r.units[i];
        if u.parse_errors > 0 {
            self.local
                .insert(Check::Parse, u.parse_error_files.first().cloned());
        }
        let status = match u.status {
            Status::Blocked => Some(Check::Blocked),
            Status::Keep => Some(Check::Keep),
            Status::Caution if u.parse_errors == 0 => Some(Check::Caution),
            _ => None,
        };
        if let Some(check) = status {
            self.local.insert(check, None);
        }
        if !u.merged.is_empty() {
            self.local.insert(Check::Cycle, None);
        }
        if let Some((file, _)) = u.unresolved_imports.first() {
            self.local.insert(Check::Unresolved, Some(file.clone()));
        }
        if u.external_deps
            .iter()
            .any(|d| crate_for(r.language, d).is_none())
        {
            self.local.insert(Check::UnknownPackage, None);
        }
        for risk in &u.risks {
            let check = match risk.risk {
                Risk::AppState | Risk::SharedState => Check::State,
                Risk::ClockAndRandom => Check::ClockOrRandom,
                Risk::Concurrency => Check::Concurrency,
                _ => continue,
            };
            self.local
                .entry(check)
                .or_insert_with(|| risk.samples.first().cloned());
        }
        self.checks.extend(self.local.keys().map(|&k| (k, (0, i))));
    }

    pub(super) fn action(&self) -> Action {
        match self.checks.keys().next() {
            Some(Check::Parse | Check::NameCollision | Check::Blocked | Check::Keep) => {
                Action::Defer
            }
            Some(_) => Action::Review,
            None => Action::Record,
        }
    }

    pub(super) fn stage(&self) -> (Action, usize) {
        (self.action(), self.wave)
    }

    pub(super) fn plan(&self, units: &[UnitReport], steps: &[Step]) -> Plan {
        Plan {
            action: self.action(),
            runtime_wave: self.wave,
            runtime_dependencies: self.deps.iter().map(|&i| units[i].id.clone()).collect(),
            checks: self
                .checks
                .iter()
                .map(|(&kind, &(_, i))| {
                    let clash = steps[i]
                        .collision
                        .as_ref()
                        .filter(|_| kind == Check::NameCollision);
                    Evidence {
                        kind,
                        unit: units[i].id.clone(),
                        at: steps[i].local[&kind].clone(),
                        detail: clash.map(|c| c.detail.clone()),
                        also_at: clash.map(|c| c.also_at.clone()),
                    }
                })
                .collect(),
        }
    }
}

pub(super) fn rank(r: &mut Report, steps: &mut [Step]) -> Vec<String> {
    // merge_cycles already condensed every runtime cycle. Fold each edge once rather
    // than walking the entire transitive dependency graph for each potential port.
    let deps: Vec<_> = steps.iter().map(|s| s.deps.clone()).collect();
    let order = super::topological(&deps);
    for &i in &order {
        steps[i].inspect(r, i);
        let mut checks = std::mem::take(&mut steps[i].checks);
        for &d in &deps[i] {
            steps[i].wave = steps[i].wave.max(steps[d].wave + 1);
            for (&kind, &(distance, source)) in &steps[d].checks {
                let candidate = (distance + 1, source);
                let best = checks.entry(kind).or_insert(candidate);
                *best = (*best).min(candidate);
            }
        }
        steps[i].checks = checks;
        if !deps[i].is_empty() && r.units[i].status != Status::Keep {
            let names: Vec<_> = deps[i]
                .iter()
                .map(|&d| format!("`{}`", r.units[d].id))
                .collect();
            let note = if deps[i]
                .iter()
                .any(|&d| steps[d].action() == Action::Defer || r.units[d].bridgeable == 0)
            {
                format!(
                    "Check the runtime boundary with {} before porting.",
                    names.join(", ")
                )
            } else {
                format!(
                    "Imports {}: port {} first, or port them together.",
                    names.join(", "),
                    if names.len() == 1 { "it" } else { "them" }
                )
            };
            r.units[i].notes.push(note);
        }
    }

    for (unit, step) in r.units.iter_mut().zip(steps.iter()) {
        unit.action = Some(step.action());
    }

    let eligible = |i: usize| steps[i].action() != Action::Defer && r.units[i].bridgeable > 0;
    let large = |i: usize| eligible(i) && r.units[i].loc >= MIN_CANDIDATE_LOC;
    let ready = order
        .iter()
        .filter(|&&i| large(i) && r.units[i].status == Status::Ready)
        .count();
    let small_repo = !order.iter().any(|&i| large(i));
    let mut wanted: Vec<_> = r
        .units
        .iter()
        .enumerate()
        .map(|(i, u)| {
            (small_repo && eligible(i)) || (large(i) && (ready < 3 || u.status == Status::Ready))
        })
        .collect();
    // Preserve a small prerequisite even when it is below the normal size floor.
    // Cross non-bridgeable units too, e.g. a barrel that only re-exports functions.
    for &i in order.iter().rev() {
        if wanted[i] {
            for &d in &deps[i] {
                wanted[d] = true;
            }
        }
    }
    let mut list: Vec<_> = order
        .into_iter()
        .filter(|&i| wanted[i] && eligible(i))
        .collect();
    list.sort_by(|&i, &j| {
        let (a, b) = (&r.units[i], &r.units[j]);
        steps[i]
            .stage()
            .cmp(&steps[j].stage())
            .then((b.seam > 0).cmp(&(a.seam > 0)))
            .then(b.priority.cmp(&a.priority))
            .then(b.readiness.cmp(&a.readiness))
            .then(a.wave.cmp(&b.wave))
            .then(b.density.total_cmp(&a.density))
            .then(a.id.cmp(&b.id))
    });
    list.into_iter()
        .take(10)
        .map(|i| r.units[i].id.clone())
        .collect()
}

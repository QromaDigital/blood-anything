use serde::Serialize;

use super::{Action, Check, Plan, Reason, Report, Status, UnitReport, order::Step};
use crate::report::count;
use crate::risks::Severity;

#[derive(Clone, Debug, Serialize)]
pub struct Next {
    pub about: String,
    pub why: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub undecided: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub look_at: Vec<String>,
    /// Populated for unit recommendations, including deferred candidates.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
}

const CLOSE: u32 = 2;
const MAX_REFUSED: usize = 5;
const MAX_DEFERRED: usize = 5;
const MAX_LOOK_AT: usize = 5;

fn names(ids: &[String]) -> String {
    ids.iter()
        .map(|id| format!("`{id}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn preview(ids: &[String]) -> String {
    const LIMIT: usize = 4;
    if ids.len() <= LIMIT {
        names(ids)
    } else {
        format!("{} and {} more", names(&ids[..LIMIT]), ids.len() - LIMIT)
    }
}

fn settled_by(a: &UnitReport, b: &UnitReport) -> &'static str {
    if a.readiness != b.readiness {
        "its higher readiness"
    } else if a.wave != b.wave {
        "its earlier wave"
    } else if a.density.total_cmp(&b.density).is_ne() {
        "its denser loops and string work"
    } else {
        "name order alone"
    }
}

fn advice(check: Check) -> &'static str {
    match check {
        Check::Parse => "Fix the parse errors and rerun analyze before relying on the export list.",
        Check::NameCollision => {
            "Rename one export. If they are in separate files, you can bridge a file alone."
        }
        Check::Blocked => {
            "Resolve the blocker or isolate this dependency behind a data-only interface."
        }
        Check::Keep => {
            "Keep the host code in place and isolate a call with plain inputs and outputs."
        }
        Check::Unresolved => "Resolve the missing imports and check the dependency order again.",
        Check::OutsideScope => {
            "Include the omitted runtime imports or document how they will stay in the host."
        }
        Check::Workspace => {
            "Locate the imported workspace entry point and verify its contract first."
        }
        Check::UnknownPackage => {
            "Verify the external package boundary before choosing a Blood replacement."
        }
        Check::Cycle => {
            "Trace one entry through the cycle and test that boundary before splitting it."
        }
        Check::State => {
            "Check for shared state on this path. Compare repeated calls and a fresh run."
        }
        Check::ClockOrRandom => {
            "Check for time or randomness on this path. Pin those inputs before recording."
        }
        Check::Concurrency => "Check concurrent access and verify ordering under repeated runs.",
        Check::Mutation => "Compare arguments after each call as well as the return value.",
        Check::Stdout => {
            "Capture and compare stdout. Check constructor output separately from class replay."
        }
        Check::Caution => "Review this dependency's risks before relying on it.",
    }
}

fn pick(
    r: &Report,
    steps: &[Step],
    index: usize,
    position: Option<usize>,
    next: Option<usize>,
) -> Next {
    let u = &r.units[index];
    let plan = steps[index].plan(&r.units, steps);
    let mut why = if let Some(i) = position {
        format!(
            "Pick {} of {}: priority {}, readiness {}, {}, status {}",
            i + 1,
            r.start_here.len(),
            u.priority,
            u.readiness,
            count(u.loc, "line"),
            u.status.label()
        )
    } else {
        "Defer this unit until the checks below are resolved".into()
    };
    why.push_str(&format!(". Runtime wave {}.", plan.runtime_wave));
    if !u.merged.is_empty() {
        why.push_str(&format!(
            " The import cycle includes {}.",
            preview(&u.merged)
        ));
    }
    if !plan.runtime_dependencies.is_empty() {
        why.push_str(&format!(
            " Check {} first.",
            preview(&plan.runtime_dependencies)
        ));
    }
    let mut look_at = Vec::new();
    if u.seam > 0 && plan.action != Action::Defer {
        why.push_str(&format!(
            " Defines {} of `{}` that can cross the bridge.",
            count(u.seam, "public export"),
            u.package
        ));
        if let Some(item) = r.seam.iter().find(|item| {
            item.bridgeable
                && item.kind == "function"
                && item.unit.as_deref() == Some(u.id.as_str())
        }) {
            if item.name == "default" {
                why.push_str(&format!(" Trace the default export at `{}`.", item.at));
            } else {
                why.push_str(&format!(" Trace a public call such as `{}`.", item.name));
            }
            look_at.push(item.at.clone());
        }
    }
    if plan.action == Action::Record {
        why.push_str(" Record representative inputs and expected outputs before porting.");
    } else if plan.action == Action::Review {
        why.push_str(" Review the flagged boundaries before recording.");
    }
    let mut undecided = Vec::new();
    if let Some(j) = next
        && steps[index].stage() == steps[j].stage()
        && (u.seam > 0) == (r.units[j].seam > 0)
    {
        let next = &r.units[j];
        let gap = u.priority.abs_diff(next.priority);
        if gap == 0 {
            undecided.push(format!(
                "Ties with `{}` on priority; it comes first by {}. If the user needs `{}` sooner, \
                 take that one first.",
                next.id,
                settled_by(u, next),
                next.id
            ));
        } else if gap <= CLOSE {
            undecided.push(format!(
                "Within {gap} priority points of `{}`: the scores do not tell them apart. Ask \
                 which the user needs first.",
                next.id
            ));
        }
    }
    for evidence in &plan.checks {
        let local = u.id == evidence.unit;
        match evidence.kind {
            // Local import diagnostics below already include concrete names.
            Check::UnknownPackage | Check::Unresolved if local => continue,
            Check::Caution if local || plan.checks.len() > 1 => continue,
            _ => {}
        }
        look_at.extend(evidence.at.iter().cloned());
        look_at.extend(evidence.also_at.iter().cloned());
        let instruction = match &evidence.detail {
            Some(detail) => format!("{detail} {}", advice(evidence.kind)),
            None => advice(evidence.kind).to_owned(),
        };
        undecided.push(if local {
            instruction
        } else {
            format!("Runtime dependency `{}`. {instruction}", evidence.unit)
        });
    }
    if u.status == Status::Caution && plan.checks.len() == 1 && plan.action != Action::Defer {
        undecided.push("Status caution: read its risks before you pick it.".into());
    }
    if !u.unresolved_imports.is_empty() {
        undecided.push(format!(
            "Imports it could not follow (aliases or virtual modules), so its dependencies may be \
             incomplete: {}.",
            u.unresolved_imports
                .iter()
                .map(|(file, spec)| format!("`{spec}` in `{file}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
        look_at.extend(u.unresolved_imports.iter().map(|(file, _)| file.clone()));
    }
    let unknown: Vec<String> = u
        .external_deps
        .iter()
        .filter(|d| super::crate_for(r.language, d).is_none())
        .cloned()
        .collect();
    if !unknown.is_empty() {
        undecided.push(format!(
            "No Rust crate is known for {}: find one, or port {} first.",
            names(&unknown),
            if unknown.len() == 1 { "it" } else { "them" }
        ));
    }
    if u.exports > u.bridgeable {
        undecided.push(format!(
            "{} of {} cannot cross the bridge as declared: `bridge` keeps {} in the original and \
             says why.",
            u.exports - u.bridgeable,
            count(u.exports, "export"),
            if u.exports - u.bridgeable == 1 {
                "it"
            } else {
                "them"
            }
        ));
    }
    if !u.parse_error_files.is_empty() {
        undecided.push(format!(
            "Parse errors in {}: its export list may be incomplete.",
            names(&u.parse_error_files)
        ));
        look_at.extend(u.parse_error_files.iter().cloned());
    }
    look_at.extend(
        u.risks
            .iter()
            .filter(|risk| risk.severity == Severity::High)
            .flat_map(|risk| risk.samples.iter().cloned()),
    );
    let mut seen = std::collections::BTreeSet::new();
    look_at.retain(|l| seen.insert(l.clone()));
    look_at.truncate(MAX_LOOK_AT);
    Next {
        about: u.id.clone(),
        why,
        plan: Some(plan),
        undecided,
        look_at,
    }
}

pub(super) fn steps(r: &Report, steps: &[Step]) -> Vec<Next> {
    let picks: Vec<_> = r
        .start_here
        .iter()
        .filter_map(|id| r.units.binary_search_by(|u| u.id.cmp(id)).ok())
        .collect();
    let mut out: Vec<Next> = picks
        .iter()
        .enumerate()
        .map(|(i, &idx)| pick(r, steps, idx, Some(i), picks.get(i + 1).copied()))
        .collect();
    let mut deferred = r.units.iter().enumerate().filter(|(i, u)| {
        u.bridgeable > 0
            && matches!(u.status, Status::Ready | Status::Caution)
            && steps[*i].action() == Action::Defer
    });
    for (i, _) in deferred.by_ref().take(MAX_DEFERRED) {
        out.push(pick(r, steps, i, None, None));
    }
    let remaining = deferred.count();
    if remaining > 0 {
        out.push(Next {
            about: "deferred".into(),
            why: format!(
                "{} deferred due to parse errors, export name collisions or dependencies marked keep or blocked.",
                count(remaining, "more unit")
            ),
            plan: None,
            undecided: Vec::new(),
            look_at: Vec::new(),
        });
    }
    let mut refused: Vec<_> = r.seam.iter().filter(|item| !item.bridgeable).collect();
    refused.sort_by_key(|item| item.kind != "function");
    for item in refused.iter().take(MAX_REFUSED) {
        if item.reason.as_deref() == Some(crate::bridge::MULTI_DEFAULT_REASON) {
            let file = item
                .at
                .rsplit_once(':')
                .map_or(item.at.as_str(), |(path, _)| path);
            let separator = if file.starts_with('-') { "-- " } else { "" };
            let command = crate::app::code_span(&format!(
                "blood-anything bridge <root> {separator}{}",
                crate::app::cli_arg(file)
            ));
            out.push(Next {
                about: "seam".into(),
                plan: None,
                why: format!(
                    "`{}` in `{}` shares a unit with another default export.",
                    item.name, item.package
                ),
                undecided: vec![format!(
                    "Bridge the file alone with {command}. Its signature can stay as declared."
                )],
                look_at: vec![item.at.clone()],
            });
            continue;
        }
        out.push(Next {
            about: "seam".into(),
            plan: None,
            why: format!(
                "`{}` is public API of `{}` but cannot cross the bridge as declared: {}.",
                item.name,
                item.package,
                item.reason.as_deref().unwrap_or("its signature")
            ),
            undecided: vec![
                "Which data-only function to bridge in its place: one that takes plain values \
                 (strings, numbers, plain objects) and calls it. Agree on its signature with the \
                 user."
                    .into(),
            ],
            look_at: vec![item.at.clone()],
        });
    }
    if refused.len() > MAX_REFUSED {
        out.push(Next {
            about: "seam".into(),
            plan: None,
            why: format!(
                "{} more public functions or classes need separate handling. See `seam` in `--json` for the reasons.",
                refused.len() - MAX_REFUSED
            ),
            undecided: Vec::new(),
            look_at: Vec::new(),
        });
    }
    if let Some(scope) = &r.scope {
        for p in &scope.packages {
            if p.planned.starts_with("whole package") {
                out.push(Next {
                    about: "scope".into(),
                    plan: None,
                    why: format!("`{}` is planned as a {}.", p.name, p.planned),
                    undecided: vec![format!(
                        "Which files of `{}` are its public API: read its package.json and build \
                         config, then narrow the plan with `--include`.",
                        p.name
                    )],
                    look_at: Vec::new(),
                });
            }
        }
        for left in scope
            .left_out
            .iter()
            .filter(|l| l.reason == Reason::NotReached)
        {
            out.push(Next {
                about: "scope".into(),
                plan: None,
                why: format!(
                    "{} of `{}` {} left out: its entries do not import {}.",
                    count(left.files, "file"),
                    left.what,
                    if left.files == 1 { "is" } else { "are" },
                    if left.files == 1 { "it" } else { "them" }
                ),
                undecided: vec![
                    "Whether they are loaded at run time (plugins, `require` by a computed name): \
                     if so, plan them with `--include`."
                        .into(),
                ],
                look_at: left.samples.clone(),
            });
        }
    }
    out
}

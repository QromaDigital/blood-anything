//! Which outcomes of the original's conditions the recorded inputs reach, and inputs for the ones
//! they do not.
//!
//! `record` runs its inputs once more through copies of the unit's files that report what each
//! condition did ([`sites`]), changes the inputs that came close to an outcome nobody reached
//! ([`search`]), and keeps the ones that get there. The recording itself is still made from the
//! untouched original. What stays unreached is named: an outcome no input reached is an outcome
//! no port was compared on.

mod drivers;
mod search;
mod sites;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub(crate) use drivers::{ENV, JS, LOAD_JS, PY, PY_MODULE};
use sites::{Site, Test};

use crate::boundaries::Literal;
use crate::bridge::Manifest;
use crate::harness::{self, RecordOptions, Rng, WORK_DIR};
use crate::lang::Lang;
use crate::ts::exports::{ExportedFn, LocalType, Param};
use crate::walk::Canonical as _;

pub const SEARCH: &str = "search";
/// Seconds the search may take; 0 turns it off.
pub const TIME: &str = "BLOOD_ANYTHING_SEARCH_TIME";
const DEFAULT_TIME: Duration = Duration::from_secs(20);
const LONGEST_TIME: Duration = Duration::from_secs(86_400);
const SEED: u64 = 0x5EA2_C4ED;
const WANTED: usize = 3;
const MAX_ROUNDS: usize = 12;
const MAX_TRIED: usize = 6000;
const PER_ROUND: usize = 1200;
const PER_GOAL: usize = 120;
const NEAR: usize = 4;
const MAX_KEPT: usize = 200;
const IDLE_ROUNDS: usize = 3;
const LISTED: usize = 8;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unreached {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub condition: String,
    /// `true`, `false`, or `run` for a `case`, a `default`, a `catch` or an `except`.
    pub never: String,
}

impl Unreached {
    fn place(&self) -> String {
        format!("{}:{}:{}", self.file, self.line, self.column)
    }

    pub fn line(&self) -> String {
        let what = match self.never.as_str() {
            "run" => "never ran".to_string(),
            outcome => format!("was never {outcome}"),
        };
        format!("{} `{}` {what}", self.place(), self.condition).replace(char::is_control, " ")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reach {
    /// Outcomes of the conditions in the files that could be read: two for a condition, one for
    /// a branch without one.
    pub outcomes: usize,
    pub reached: usize,
    /// Outcomes of a condition that was evaluated, or of a branch, that no recorded input gave.
    pub unreached: Vec<Unreached>,
    /// Conditions no recorded input evaluated at all.
    pub never_evaluated: Vec<Unreached>,
    /// Files whose conditions could not be read or watched: nothing is known about them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unread: Vec<String>,
    pub tried: usize,
    pub kept: usize,
    /// Why the search ended before its limits, or did not start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<String>,
    /// Nothing was measured, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unknown: Option<String>,
}

impl Reach {
    fn unknown(why: impl Into<String>) -> Self {
        Self {
            unknown: Some(why.into()),
            ..Self::default()
        }
    }

    /// Whether every outcome of every file was reached. `None` when part of it is not known.
    pub fn complete(&self) -> Option<bool> {
        if self.reached < self.outcomes {
            return Some(false);
        }
        (self.unknown.is_none() && self.unread.is_empty()).then_some(true)
    }

    pub fn lines(&self) -> Vec<String> {
        if let Some(why) = &self.unknown {
            return vec![format!(
                "conditions: unknown which outcomes the recorded inputs reached ({why})"
            )];
        }
        let mut out = Vec::new();
        if self.outcomes > 0 {
            let mut line = format!(
                "conditions: the recorded inputs reached {} of {} of the original's conditions",
                self.reached,
                crate::report::count(self.outcomes, "outcome")
            );
            if self.tried > 0 {
                line += &format!(
                    "; a search tried {} and kept {}",
                    crate::report::count(self.tried, "more input"),
                    self.kept
                );
            }
            out.push(line);
        }
        let list = |title: &str, all: &[Unreached], each: &dyn Fn(&Unreached) -> String| {
            let mut out = Vec::new();
            if !all.is_empty() {
                out.push(title.to_string());
                out.extend(all.iter().take(LISTED).map(|u| format!("  {}", each(u))));
                if all.len() > LISTED {
                    out.push(format!(
                        "  and {} more, listed in {}",
                        all.len() - LISTED,
                        crate::recording::RECORDED_FROM
                    ));
                }
            }
            out
        };
        out.extend(list(
            "not reached by any recorded input, so no port is compared there (add an input with `record --inputs`):",
            &self.unreached,
            &Unreached::line,
        ));
        out.extend(list("never evaluated:", &self.never_evaluated, &|u| {
            format!("{} `{}`", u.place(), u.condition)
        }));
        if !self.unread.is_empty() {
            out.push(format!(
                "unknown: the conditions of {} could not be watched",
                self.unread.join(", ")
            ));
        }
        if let Some(why) = &self.stopped {
            out.push(format!("the search for inputs stopped: {why}"));
        }
        out
    }

    pub(crate) fn claims(&self) -> Vec<crate::evidence::Claim> {
        use crate::evidence::{Against, Claim};
        if let Some(why) = &self.unknown {
            return vec![Claim::not_run(
                "conditions-unknown",
                Against::Original,
                "which conditions of the original were reached",
                why.clone(),
            )];
        }
        let mut out = Vec::new();
        let open = self.outcomes.saturating_sub(self.reached);
        if let Some(first) = self.unreached.iter().chain(&self.never_evaluated).next() {
            let such = if open > 1 { "such as " } else { "" };
            out.push(Claim::warning(
                "conditions-missed",
                Against::Original,
                format!(
                    "{} ({such}{})",
                    crate::report::count(open, "condition outcome"),
                    first.line()
                ),
                format!(
                    "no recorded call reached {}",
                    if open == 1 { "it" } else { "them" }
                ),
            ));
        }
        if !self.unread.is_empty() {
            out.push(Claim::not_run(
                "conditions-unread",
                Against::Original,
                format!("the conditions of {}", self.unread.join(", ")),
                "they could not be watched",
            ));
        }
        out
    }

    /// One line for `gate`, after the coverage line.
    pub fn gate_line(&self) -> String {
        if let Some(why) = &self.unknown {
            return format!(
                "unknown which outcomes of the original's conditions were reached ({why})"
            );
        }
        let mut open: Vec<String> = self
            .unreached
            .iter()
            .chain(&self.never_evaluated)
            .take(3)
            .map(Unreached::line)
            .collect();
        let rest = (self.unreached.len() + self.never_evaluated.len()).saturating_sub(open.len());
        if rest > 0 {
            open.push(format!("{rest} more"));
        }
        if self.outcomes == 0 && !self.unread.is_empty() {
            return format!(
                "unknown which outcomes of the conditions of {} were reached (they could not be \
                 watched)",
                self.unread.join(", ")
            );
        }
        let mut line = format!(
            "{} of {} of its conditions reached",
            self.reached,
            crate::report::count(self.outcomes, "outcome")
        );
        if !open.is_empty() {
            line += &format!("; not compared: {}", open.join(", "));
        }
        if !self.unread.is_empty() {
            line += &format!("; unknown for {}", self.unread.join(", "));
        }
        line
    }
}

/// What `record` saved about the conditions. `None` for a recording made before this was
/// measured, or in a language it is not measured for.
pub fn saved(crate_dir: &Path) -> Option<Reach> {
    let text = std::fs::read_to_string(crate_dir.join(crate::recording::RECORDED_FROM)).ok()?;
    let saved: Value = serde_json::from_str(&text).ok()?;
    serde_json::from_value(saved.get("reach")?.clone()).ok()
}

#[derive(Clone, Debug)]
struct Seen {
    outcome: usize,
    operands: Vec<Value>,
}

#[derive(Clone, Debug)]
struct Tried {
    case: Value,
    size: usize,
    hits: Vec<usize>,
    values: Vec<Seen>,
}

/// A tried input to change for a goal.
struct Near {
    tried: usize,
    operands: Vec<Value>,
    /// The value switched on.
    on: Option<Value>,
}

struct Copies {
    sites: Vec<Site>,
    files: Vec<String>,
    unread: Vec<String>,
    map: PathBuf,
}

impl Drop for Copies {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.map);
        if let Some(dir) = self.map.parent() {
            let _ = std::fs::remove_file(dir.join(PY_MODULE));
        }
    }
}

fn copies(crate_dir: &Path, m: &Manifest) -> Result<Option<Copies>> {
    let units: Vec<PathBuf> = m
        .exports
        .iter()
        .map(|f| &f.file)
        .chain(m.classes.iter().map(|c| &c.file))
        .map(|f| m.root.join(f))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let root = m.root.canonical().unwrap_or_else(|_| m.root.clone());
    let mut out = Copies {
        sites: Vec::new(),
        files: Vec::new(),
        unread: Vec::new(),
        map: crate_dir.join(WORK_DIR).join("reach.json"),
    };
    let mut map = serde_json::Map::new();
    let mut paths: Vec<PathBuf> = harness::imported_closure(m, units)
        .into_iter()
        .map(|p| p.canonical().unwrap_or(p))
        .collect();
    paths.sort();
    paths.dedup();
    for path in paths {
        anyhow::ensure!(!harness::Deadline::passed(), "no time left");
        let shown = path
            .strip_prefix(&root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        let copy = std::fs::read_to_string(&path).ok().and_then(|text| {
            let text = crate::enable::without_blocks(&text, m.language);
            sites::copy(m.language, &shown, &text, out.sites.len())
        });
        let Some((text, found)) = copy else {
            out.unread.push(shown);
            continue;
        };
        if found.is_empty() {
            continue;
        }
        let n = out.files.len();
        let mark = match m.language {
            Lang::Python => format!("\n_ra_f({n})\n"),
            _ => format!("\n;globalThis.__ra.f({n});\n"),
        };
        map.insert(
            path.to_string_lossy().into_owned(),
            Value::String(text + &mark),
        );
        out.files.push(shown);
        out.sites.extend(found);
    }
    if out.sites.is_empty() {
        return Ok((!out.unread.is_empty()).then_some(out));
    }
    std::fs::create_dir_all(crate_dir.join(WORK_DIR))?;
    std::fs::write(&out.map, serde_json::to_string(&map)?)?;
    Ok(Some(out))
}

struct Signature<'a> {
    params: &'a [Param],
    fixed: Vec<bool>,
}

struct Unit<'a> {
    manifest: &'a Manifest,
    types: BTreeMap<String, Vec<LocalType>>,
    constants: BTreeMap<String, Vec<Literal>>,
}

impl<'a> Unit<'a> {
    fn of(manifest: &'a Manifest) -> Result<Self> {
        let mut types = BTreeMap::new();
        let mut constants = BTreeMap::new();
        for file in manifest
            .exports
            .iter()
            .map(|f| &f.file)
            .chain(manifest.classes.iter().map(|c| &c.file))
        {
            if types.contains_key(file) {
                continue;
            }
            types.insert(file.clone(), crate::boundaries::types_of(manifest, file)?);
            let files = harness::imported_closure(manifest, vec![manifest.root.join(file)]);
            let mut found: Vec<(bool, Literal)> = Vec::new();
            for path in files {
                let read = crate::recording::original_text(&path).and_then(|text| {
                    crate::boundaries::of_source(manifest.language, &path.to_string_lossy(), &text)
                        .ok()
                });
                for c in read.into_iter().flat_map(|c| c.found) {
                    let entry = (c.role == crate::boundaries::Role::Other, c.literal);
                    if !found.iter().any(|(_, l)| *l == entry.1) {
                        found.push(entry);
                    }
                }
            }
            found.sort_by_key(|(other, _)| *other);
            found.truncate(crate::boundaries::MAX_CONSTANTS);
            constants.insert(file.clone(), found.into_iter().map(|(_, l)| l).collect());
        }
        Ok(Self {
            manifest,
            types,
            constants,
        })
    }

    fn signature(&self, owner: &str, params: &'a [Param]) -> Signature<'a> {
        let fixed = params
            .iter()
            .map(|p| {
                p.rest
                    || self.manifest.domain.values(owner, &p.name).is_some()
                    || p.native_type
                        .as_deref()
                        .and_then(crate::lang::python::literal_ints)
                        .is_some()
            })
            .collect();
        Signature { params, fixed }
    }

    /// The lists of arguments inside a case, each with where it is and what it may hold.
    fn lists(&self, case: &Value) -> Vec<(Vec<String>, Signature<'a>, &str)> {
        let m = self.manifest;
        if let Some(f) = case["fn"]
            .as_str()
            .and_then(|name| m.exports.iter().find(|f| f.name == name))
        {
            return vec![(
                vec!["args".into()],
                self.signature(&f.name, &f.params),
                &f.file,
            )];
        }
        let Some(class) = case["class"]
            .as_str()
            .and_then(|name| m.classes.iter().find(|c| c.name == name))
        else {
            return Vec::new();
        };
        let mut out = vec![(
            vec!["ctor".into()],
            self.signature(&class.name, &class.constructor),
            class.file.as_str(),
        )];
        for (i, call) in case["calls"].as_array().into_iter().flatten().enumerate() {
            let method: Option<&ExportedFn> = call["method"]
                .as_str()
                .and_then(|name| class.methods.iter().find(|f| f.name == name));
            if let Some(f) = method {
                out.push((
                    vec!["calls".into(), i.to_string(), "args".into()],
                    self.signature(&f.name, &f.params),
                    &class.file,
                ));
            }
        }
        out
    }
}

fn pointer(path: &[String]) -> String {
    path.iter().map(|p| format!("/{p}")).collect()
}

fn same_owner(a: &Value, b: &Value) -> bool {
    a["fn"] == b["fn"] && a["class"] == b["class"]
}

/// How far the condition was from the other side on these operands; large when that is not a
/// number that can be compared.
fn distance(operands: &[Value]) -> f64 {
    let n = |i: usize| operands.get(i).and_then(Value::as_f64);
    match (n(0), n(1)) {
        (Some(a), Some(b)) => (a - b).abs(),
        _ => f64::MAX,
    }
}

struct Search<'a> {
    opts: &'a RecordOptions<'a>,
    unit: Unit<'a>,
    copies: Copies,
    texts: bool,
    known: HashSet<String>,
    pool: Vec<Tried>,
    recorded: Vec<bool>,
    counts: Vec<usize>,
    loaded: HashSet<usize>,
    unsure: HashSet<usize>,
    environment: Vec<(String, String)>,
    rng: Rng,
}

impl Search<'_> {
    fn id(&self, case: &Value) -> String {
        crate::fuzz::case_id_for_language(case, self.unit.manifest.language)
    }

    fn run(&mut self, cases: &[Value], recorded: bool) -> Result<Vec<usize>> {
        let m = self.unit.manifest;
        harness::record_reaching(self.opts, m, cases, Some(&self.copies.map))?;
        let text = std::fs::read_to_string(self.opts.crate_dir.join(harness::CASES))?;
        let mut answers: HashMap<String, VecDeque<Value>> = HashMap::new();
        for line in text.lines() {
            if let Ok(mut case) = harness::parse_deep(line) {
                let reach = case["reach"].take();
                answers.entry(self.id(&case)).or_default().push_back(reach);
            }
        }
        let mut added = Vec::new();
        for case in cases {
            let Some(reach) = answers
                .get_mut(&self.id(case))
                .and_then(VecDeque::pop_front)
            else {
                continue;
            };
            let numbers = |v: &Value| -> Vec<usize> {
                v.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|n| usize::try_from(n.as_u64()?).ok())
                    .collect()
            };
            self.loaded.extend(numbers(&reach["files"]));
            self.unsure.extend(numbers(&reach["unsure"]));
            let hits: Vec<usize> = numbers(&reach["hits"])
                .into_iter()
                .filter(|h| {
                    let site = self.copies.sites.get(h / 2);
                    !self.unsure.contains(&(h / 2))
                        && site.is_some_and(|s| s.outcomes().contains(&(h % 2 == 1)))
                })
                .collect();
            let values = reach["values"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| {
                    Some(Seen {
                        outcome: usize::try_from(v[0].as_u64()?).ok()?,
                        operands: v[1].as_array().cloned().unwrap_or_default(),
                    })
                })
                .collect();
            added.push(self.pool.len());
            self.pool.push(Tried {
                case: case.clone(),
                size: case.to_string().len(),
                hits,
                values,
            });
            self.recorded.push(false);
        }
        if recorded {
            for &i in &added {
                self.keep(i);
            }
        }
        Ok(added)
    }

    fn keep(&mut self, i: usize) {
        self.recorded[i] = true;
        for &h in &self.pool[i].hits {
            self.counts[h] += 1;
        }
    }

    fn goals(&self) -> Vec<usize> {
        let mut out: Vec<usize> = (0..self.copies.sites.len())
            .filter(|s| !self.unsure.contains(s))
            .flat_map(|s| {
                self.copies.sites[s]
                    .outcomes()
                    .iter()
                    .map(move |o| s * 2 + usize::from(*o))
            })
            .filter(|o| self.counts[*o] < WANTED)
            .collect();
        out.sort_by_key(|o| (self.counts[*o], *o));
        out
    }

    /// The tried inputs to change for a goal: the ones that evaluated its condition, the closest
    /// first, with the operands they gave it.
    fn near(&self, goal: usize) -> Vec<Near> {
        let own = goal / 2;
        let (subject, anywhere) = match &self.copies.sites[own].test {
            Test::Case(_, subject) | Test::Branch(subject) => (*subject, subject.is_none()),
            _ => (None, false),
        };
        let site = subject.unwrap_or(own);
        let mut found: Vec<(f64, usize, Near)> = Vec::new();
        for (i, t) in self.pool.iter().enumerate() {
            let best = t
                .values
                .iter()
                .filter(|v| v.outcome / 2 == site)
                .min_by(|a, b| distance(&a.operands).total_cmp(&distance(&b.operands)));
            if let Some(v) = best {
                let near = Near {
                    tried: i,
                    operands: v.operands.clone(),
                    on: subject.and_then(|_| v.operands.first().cloned()),
                };
                found.push((distance(&v.operands), t.size, near));
            } else if anywhere {
                let near = Near {
                    tried: i,
                    operands: Vec::new(),
                    on: None,
                };
                found.push((f64::MAX, t.size, near));
            }
        }
        found.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then((a.1, a.2.tried).cmp(&(b.1, b.2.tried)))
        });
        let n = found.len();
        let picked: std::collections::BTreeSet<usize> = (0..NEAR.min(n))
            .chain((1..=NEAR).map(|k| k * n / (NEAR + 1)).filter(|k| *k < n))
            .collect();
        found
            .into_iter()
            .enumerate()
            .filter(|(k, _)| picked.contains(k))
            .map(|(_, (_, _, near))| near)
            .collect()
    }

    fn candidates(&mut self, goal: usize, most: usize) -> Vec<Value> {
        let near = self.near(goal);
        let Self {
            unit,
            copies,
            pool,
            known,
            rng: seeds,
            environment,
            texts,
            ..
        } = self;
        let language = unit.manifest.language;
        let site = &copies.sites[goal / 2];
        let mut lists = Vec::new();
        for Near {
            tried,
            operands,
            on,
        } in &near
        {
            let base = &pool[*tried].case;
            let mut rng = Rng::new(seeds.below(1 << 30) as u64);
            let others: Vec<usize> = (0..6)
                .map(|_| rng.below(pool.len()))
                .filter(|k| same_owner(&pool[*k].case, base))
                .collect();
            for (path, signature, file) in unit.lists(base) {
                let at = pointer(&path);
                let Some(args) = base.pointer(&at) else {
                    continue;
                };
                if harness::Deadline::passed() {
                    return Vec::new();
                }
                let given: Vec<&Value> = others
                    .iter()
                    .filter_map(|k| pool[*k].case.pointer(&at))
                    .collect();
                let made = search::changes(
                    &search::Goal {
                        site,
                        operands,
                        subject: on.as_ref(),
                    },
                    args,
                    &given,
                    &search::Source {
                        constants: &unit.constants[file],
                        texts: *texts,
                    },
                    &|i| signature.fixed.get(i).copied().unwrap_or(true),
                    &mut rng,
                );
                let types = &unit.types[file];
                lists.push(made.into_iter().filter_map(move |change| {
                    let mut case = base.clone();
                    let args = case.pointer_mut(&at)?;
                    change.apply(args);
                    if !crate::fuzz::call_conforms(args.as_array()?, signature.params, types) {
                        return None;
                    }
                    if let Some(fields) = case.as_object_mut() {
                        fields.remove(crate::recording::FROM);
                    }
                    Some(case)
                }));
            }
        }
        let most = most.min(PER_GOAL);
        let mut out = Vec::new();
        while out.len() < most {
            let before = out.len();
            for list in &mut lists {
                for case in list.by_ref() {
                    if harness::Deadline::passed() {
                        return Vec::new();
                    }
                    if known.insert(crate::fuzz::case_id_for_language(&case, language)) {
                        out.push(case);
                        break;
                    }
                }
                if out.len() >= most {
                    break;
                }
            }
            if out.len() == before {
                break;
            }
        }
        out.retain(|c| {
            harness::recorded_secrets(&c.to_string(), environment.iter().cloned()).is_empty()
        });
        out
    }

    fn rounds(&mut self, tried: &mut usize, kept: &mut Vec<usize>) -> Result<()> {
        let mut idle = 0;
        for _ in 0..MAX_ROUNDS {
            let goals = self.goals();
            if goals.is_empty() || *tried >= MAX_TRIED || idle >= IDLE_ROUNDS {
                break;
            }
            let mut batch = Vec::new();
            let most = PER_ROUND.min(MAX_TRIED - *tried);
            for goal in goals {
                if batch.len() >= most || harness::Deadline::passed() {
                    break;
                }
                batch.extend(self.candidates(goal, most - batch.len()));
            }
            anyhow::ensure!(!harness::Deadline::passed(), "no time left");
            if batch.is_empty() {
                break;
            }
            let mut found = self.run(&batch, false)?;
            *tried += batch.len();
            found.sort_by_key(|i| (self.pool[*i].size, *i));
            idle += 1;
            for i in found {
                let rare = self.pool[i].hits.iter().any(|h| self.counts[*h] < WANTED);
                if rare && kept.len() < MAX_KEPT {
                    if self.pool[i].hits.iter().any(|h| self.counts[*h] == 0) {
                        idle = 0;
                    }
                    self.keep(i);
                    kept.push(i);
                }
            }
        }
        Ok(())
    }

    fn report(&self) -> Reach {
        let mut out = Reach {
            unread: self.copies.unread.clone(),
            ..Reach::default()
        };
        for (n, file) in self.copies.files.iter().enumerate() {
            if !self.loaded.contains(&n) {
                out.unread.push(file.clone());
            }
        }
        out.unread.sort();
        let mut unsure = Vec::new();
        for (s, site) in self.copies.sites.iter().enumerate() {
            if out.unread.contains(&site.file) {
                continue;
            }
            if self.unsure.contains(&s) {
                unsure.push(format!("{}:{}:{}", site.file, site.line, site.column));
                continue;
            }
            let outcomes = site.outcomes();
            let reached = outcomes
                .iter()
                .filter(|o| self.counts[s * 2 + usize::from(**o)] > 0)
                .count();
            out.outcomes += outcomes.len();
            out.reached += reached;
            let entry = |never: &str| Unreached {
                file: site.file.clone(),
                line: site.line,
                column: site.column,
                condition: site.text.clone(),
                never: never.into(),
            };
            match outcomes {
                [_] if reached == 0 => out.unreached.push(entry("run")),
                [_, _] if reached == 0 => out.never_evaluated.push(entry("evaluated")),
                [_, _] if reached == 1 => {
                    let missing = self.counts[s * 2 + 1] == 0;
                    out.unreached
                        .push(entry(if missing { "true" } else { "false" }));
                }
                _ => {}
            }
        }
        out.unread.extend(unsure);
        out
    }
}

pub(crate) struct Found {
    pub cases: Vec<Value>,
    pub reach: Option<Reach>,
}

fn time_limit() -> Duration {
    std::env::var(TIME)
        .ok()
        .and_then(|v| limit_of(&v))
        .unwrap_or(DEFAULT_TIME)
}

fn limit_of(seconds: &str) -> Option<Duration> {
    seconds
        .parse::<f64>()
        .ok()
        .and_then(|s| Duration::try_from_secs_f64(s).ok())
        .map(|limit| limit.min(LONGEST_TIME))
}

/// Runs `cases`, the inputs `record` is about to record, through the copies and searches for
/// inputs that reach the outcomes they miss. Never an error of the recording: what could not be
/// measured comes back as unknown, with the reason.
pub(crate) fn search(opts: &RecordOptions, manifest: &Manifest, cases: &[Value]) -> Result<Found> {
    let none = |reach| Found {
        cases: Vec::new(),
        reach,
    };
    if !matches!(manifest.language, Lang::Ts | Lang::Python) || cases.is_empty() {
        return Ok(none(None));
    }
    let limit = time_limit();
    if limit.is_zero() {
        return Ok(none(Some(Reach::unknown(format!("{TIME} is 0")))));
    }
    if opts.module.is_some() {
        return Ok(none(Some(Reach::unknown(
            "the original runs from another file (`--module`)",
        ))));
    }
    if !crate::obligations::unit_sources::read(manifest)
        .outside
        .is_empty()
    {
        return Ok(none(Some(Reach::unknown(
            "the original changes files, uses the network or starts programs, so it is not run an \
             extra time for this",
        ))));
    }
    let _deadline = harness::Deadline::at(Instant::now() + limit);
    let copies = match copies(opts.crate_dir, manifest) {
        Ok(Some(copies)) if copies.sites.is_empty() => {
            return Ok(none(Some(Reach {
                unread: copies.unread.clone(),
                ..Reach::default()
            })));
        }
        Ok(Some(copies)) => copies,
        Ok(None) => return Ok(none(None)),
        Err(e) => return Ok(none(Some(failed(&e, limit)))),
    };
    let point = crate::fuzz::RestorePoint::save(opts.crate_dir)?;
    let outcome = searched(opts, manifest, cases, copies, limit);
    point.restore()?;
    if crate::mcp::cancelled() {
        outcome?;
        anyhow::bail!("record was stopped: the call was cancelled");
    }
    Ok(outcome.unwrap_or_else(|e| none(Some(failed(&e, limit)))))
}

fn failed(error: &anyhow::Error, limit: Duration) -> Reach {
    Reach::unknown(why_stopped(error, limit))
}

fn why_stopped(error: &anyhow::Error, limit: Duration) -> String {
    let why = format!("{error:#}");
    if why.contains("no time left") {
        return format!(
            "it took more than {} seconds, so another run may keep other inputs ({TIME} sets the limit)",
            limit.as_secs_f64()
        );
    }
    why.lines()
        .next()
        .unwrap_or("the copies did not run")
        .to_string()
}

fn searched(
    opts: &RecordOptions,
    manifest: &Manifest,
    cases: &[Value],
    copies: Copies,
    limit: Duration,
) -> Result<Found> {
    let _leftovers = crate::fuzz::Leftovers::of(opts.crate_dir);
    let outcomes = copies.sites.len() * 2;
    let mut s = Search {
        opts,
        unit: Unit::of(manifest)?,
        copies,
        texts: crate::inputs::only_computes(manifest),
        known: HashSet::new(),
        pool: Vec::new(),
        recorded: Vec::new(),
        counts: vec![0; outcomes],
        loaded: HashSet::new(),
        unsure: HashSet::new(),
        environment: harness::unicode_env().collect(),
        rng: Rng::new(SEED),
    };
    s.known = cases.iter().map(|c| s.id(c)).collect();
    s.run(cases, true)?;
    let (mut tried, mut kept) = (0, Vec::new());
    let searching = opts.count > 0 && manifest.domain.generator.is_none();
    let ended = if searching {
        s.rounds(&mut tried, &mut kept)
    } else {
        Ok(())
    };
    let mut reach = s.report();
    reach.tried = tried;
    reach.kept = kept.len();
    reach.stopped = match ended {
        Err(e) => Some(why_stopped(&e, limit)),
        Ok(()) if !searching && manifest.domain.generator.is_some() => {
            Some("the domain has a generator, so no input is added to it".into())
        }
        Ok(()) => None,
    };
    let cases = kept
        .into_iter()
        .map(|i| {
            let mut case = s.pool[i].case.clone();
            case[crate::recording::FROM] = json!({ "source": SEARCH });
            case
        })
        .collect();
    Ok(Found {
        cases,
        reach: Some(reach),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(never: &str) -> Unreached {
        Unreached {
            file: "a.ts".into(),
            line: 3,
            column: 7,
            condition: "n > 9".into(),
            never: never.into(),
        }
    }

    #[test]
    fn a_search_time_out_of_range_never_panics() {
        assert_eq!(limit_of("0"), Some(Duration::ZERO));
        assert_eq!(limit_of("1e10"), Some(LONGEST_TIME));
        for bad in ["1e30", "-1", "NaN", "inf", "soon"] {
            assert_eq!(limit_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn nothing_is_complete_while_a_part_is_unknown() {
        let all = Reach {
            outcomes: 2,
            reached: 2,
            ..Reach::default()
        };
        assert_eq!(all.complete(), Some(true));
        let unread = Reach {
            unread: vec!["b.ts".into()],
            ..all.clone()
        };
        assert_eq!(unread.complete(), None);
        assert!(unread.gate_line().ends_with("; unknown for b.ts"));
        assert!(unread.lines().iter().any(|l| l.starts_with("unknown: ")));
        let off = Reach::unknown("node failed");
        assert_eq!(off.complete(), None);
        assert!(all.claims().is_empty());
        for (reach, scope) in [
            (unread, "the conditions of b.ts"),
            (off, "which conditions of the original were reached"),
        ] {
            let claims = reach.claims();
            assert_eq!(claims.len(), 1);
            assert_eq!(claims[0].scope(), scope);
            assert_eq!(claims[0].level(), crate::evidence::Level::Unknown);
        }
    }

    #[test]
    fn an_open_outcome_is_named_with_its_place() {
        let open = Reach {
            outcomes: 3,
            reached: 1,
            unreached: vec![one("true"), one("run")],
            ..Reach::default()
        };
        assert_eq!(open.complete(), Some(false));
        assert_eq!(
            open.gate_line(),
            "1 of 3 outcomes of its conditions reached; not compared: a.ts:3:7 `n > 9` was never \
             true, a.ts:3:7 `n > 9` never ran"
        );
        let open = Reach {
            outcomes: 21,
            reached: 10,
            ..open
        };
        assert_eq!(
            open.claims()[0].scope(),
            "11 condition outcomes (such as a.ts:3:7 `n > 9` was never true)"
        );
    }

    #[test]
    fn a_condition_shows_plain_words_and_hides_other_texts() {
        let shown = |lang: Lang, file: &str, text: &str| -> Vec<String> {
            let (_, found) = sites::copy(lang, file, text, 7).unwrap();
            found
                .into_iter()
                .filter(|s| !s.outcomes().is_empty())
                .map(|s| s.text)
                .collect()
        };
        for (condition, wanted) in [
            ("a === 'not-found'", "a === 'not-found'"),
            ("a === '--dry-run'", "a === '--dry-run'"),
            ("a === 'v12'", "a === 'v12'"),
            ("a === 'ab12'", "a === '[hidden]'"),
            ("a === 'aBcDeFgH'", "a === '[hidden]'"),
            ("a === \"it's 4 me\"", "a === \"[hidden]\""),
            ("token === 'open'", "token === '[hidden]'"),
            ("a === `x${`k3y-${b}`}9`", "a === `[hidden]`"),
            ("a /* was 'k3yk3y' */ === b", "a === b"),
            (r"/^\d{4}-\d{2}$/.test(a)", r"/^\d{4}-\d{2}$/.test(a)"),
            ("/^abcdefghij0123456789$/.test(a)", "/[hidden]/.test(a)"),
        ] {
            let source = format!("export const f = (a, b, token) => ({condition}) ? 1 : 2\n");
            assert_eq!(shown(Lang::Ts, "a.ts", &source), [wanted], "{condition}");
        }
        assert_eq!(
            shown(
                Lang::Ts,
                "a.ts",
                "const f = (a) => `${a === 'k3yk3y' ? 1 : 2}`\n"
            ),
            ["a === '[hidden]'"]
        );
        assert_eq!(
            shown(
                Lang::Ts,
                "a.ts",
                "function f(password, a) { switch (password) { case 'swordfish': return 1 } }\n"
            ),
            ["case '[hidden]'"]
        );
        let (_, found) = sites::copy(
            Lang::Ts,
            "a.tsx",
            "const f = (a) => <b>isn't k3yk3y isn't</b> === a ? 1 : 2\n",
            7,
        )
        .unwrap();
        assert_eq!(found[0].text, "<b> </b> === a");
        assert_eq!(
            shown(
                Lang::Python,
                "a.py",
                "def f(a, b):\n    return 1 if a == f\"{b}-k3y\" or b == 'plain word' or a == \"\"\"k3yk3y\"\"\" else 2\n"
            ),
            [
                "a == f\"[hidden]\"",
                "b == 'plain word'",
                "a == \"\"\"[hidden]\"\"\""
            ]
        );
    }

    #[test]
    fn a_file_that_does_not_parse_has_no_copy() {
        assert!(sites::copy(Lang::Ts, "a.ts", "export function (", 0).is_none());
        assert!(sites::copy(Lang::Python, "a.py", "def f(:\n  x\n", 0).is_none());
        assert!(sites::copy(Lang::Go, "a.go", "package a", 0).is_none());
    }

    #[test]
    fn a_copy_only_adds_calls_around_the_source() {
        let ts = "const f = (a: number) => a > 1 && a < 5 ? 'x' : 'y'\n";
        let (copy, found) = sites::copy(Lang::Ts, "a.ts", ts, 4).unwrap();
        assert_eq!(
            copy,
            "const f = (a: number) => globalThis.__ra.t(4, (globalThis.__ra.v(4, 0, (a)) > \
             globalThis.__ra.v(4, 1, (1)))) && globalThis.__ra.t(5, (globalThis.__ra.v(5, 0, (a)) \
             < globalThis.__ra.v(5, 1, (5)))) ? 'x' : 'y'\n"
        );
        assert_eq!(found.len(), 2);
        let py = "def f(a):\n    return not a\n";
        assert_eq!(sites::copy(Lang::Python, "a.py", py, 0).unwrap().0, py);
    }
}

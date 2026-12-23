//! Compare two Blood ports of the same unit on the same inputs. Both sides are ports, so nothing
//! here says whether either of them matches the original.

use crate::walk::Canonical as _;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};

use crate::bridge::{Kind, Manifest};
use crate::evidence::{self, Against, Claim};
use crate::harness::{self, CASES, Scratch, WORK_DIR};
use crate::lang::Lang;
use crate::report::count;
use crate::{boundaries, fuzz, guard, mismatch, mutation, shrink, state};

const INPUT: [&str; 10] = [
    "fn",
    "module",
    "args",
    "kwargs",
    "class",
    "ctor",
    "calls",
    "snapshot",
    "ignore",
    "python_initialized",
];
const OUTSIDE: [&str; 5] = ["fs", "process", "net", "env", "os"];
const STOPS: usize = 5;
const SHOWN: usize = 5;
const CTORS: usize = 2;
const SHRINK: Duration = Duration::from_secs(10);

pub enum Reference<'a> {
    File(&'a Path),
    Commit(&'a str),
}

pub struct Options<'a> {
    pub crate_dir: &'a Path,
    pub reference: Reference<'a>,
    pub cases: usize,
    pub seed: u64,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: String,
    pub at: String,
    pub port_sha256: String,
    pub reference_sha256: String,
    pub reference: String,
    pub seed: u64,
    pub recorded: usize,
    pub generated: usize,
    pub compared: usize,
    pub differ: usize,
    pub within_rules: usize,
    pub unsteady: usize,
    pub unanswered: usize,
    pub untried: Vec<String>,
    pub mismatches: Vec<Value>,
    pub passed: bool,
    pub say: String,
    pub claims_schema: &'static str,
    pub claims: Vec<Claim>,
}

pub(crate) struct Side<'a> {
    pub dir: Scratch,
    pub manifest: &'a Manifest,
}

pub(crate) struct Answered {
    pub cases: Vec<Value>,
    answers: Vec<Value>,
    pub unsteady: usize,
    pub unanswered: usize,
}

pub(crate) struct Difference {
    pub index: usize,
    pub actual: Option<Value>,
}

pub(crate) struct Compared {
    pub differ: Vec<Difference>,
    pub within_rules: usize,
}

fn identical(a: &Value, b: &Value) -> bool {
    a == b && mismatch::same_object_order(a, b)
}

fn name_of(case: &Value) -> &str {
    case["fn"]
        .as_str()
        .or_else(|| case["class"].as_str())
        .unwrap_or_default()
}

/// The recorded argument lists of `export` that its boundary inputs start from. A Python call
/// that names arguments is joined back into one list, as `inputs` does.
fn boundary_bases(
    export: &crate::ts::exports::ExportedFn,
    recorded: &[Value],
    language: crate::lang::Lang,
) -> Vec<Value> {
    recorded
        .iter()
        .filter(|c| c["fn"] == export.name.as_str())
        .filter_map(|c| crate::inputs::joined(&export.params, c, language))
        .take(BOUNDARY_BASES)
        .collect()
}

/// How many recorded calls of a function its boundary inputs start from.
const BOUNDARY_BASES: usize = 4;

fn input_of(case: &Value) -> Value {
    let fields = case.as_object().into_iter().flatten();
    fields
        .filter(|(k, _)| INPUT.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

fn expecting(case: &Value, answer: &Value) -> Value {
    let mut line = input_of(case);
    if line.get("class").is_some() {
        line["results"] = answer.clone();
    } else {
        for (key, value) in answer.as_object().into_iter().flatten() {
            line[key] = value.clone();
        }
        line["post"] = true.into();
    }
    line
}

fn lines<'v>(cases: impl Iterator<Item = (&'v Value, Value)>) -> String {
    cases.fold(String::new(), |text, (case, answer)| {
        text + &expecting(case, &answer).to_string() + "\n"
    })
}

fn position(m: &Value) -> Option<usize> {
    usize::try_from(m["case_number"].as_u64()?)
        .ok()?
        .checked_sub(1)
}

impl Side<'_> {
    fn options(&self) -> harness::DiffOptions<'_> {
        harness::DiffOptions {
            crate_dir: self.dir.path(),
            module: None,
            node_args: &[],
            ignore_key_order: false,
            float_tolerance: None,
        }
    }

    fn ask(&self, cases: &[Value]) -> Result<Vec<Option<Value>>> {
        let nobody = json!({ "blood-anything-asks": harness::result_key() });
        let placeholder = |case: &Value| match case["calls"].as_array() {
            Some(calls) => json!(vec![json!({ "ok": nobody }); calls.len() + 1]),
            None => json!({ "ok": nobody }),
        };
        let progress = self.dir.path().join(WORK_DIR).join("diff-progress");
        let mut answers: Vec<Option<Value>> = vec![None; cases.len()];
        let mut left: Vec<usize> = (0..cases.len()).collect();
        for _ in 0..=STOPS {
            if left.is_empty() {
                return Ok(answers);
            }
            let _ = fs::remove_file(&progress);
            let text = lines(left.iter().map(|&i| (&cases[i], placeholder(&cases[i]))));
            let outcome = match harness::diff_text(&self.options(), self.manifest, &text) {
                Ok(outcome) => outcome,
                Err(error) => {
                    mutation::ensure_active()?;
                    let reached = fs::read_to_string(&progress).unwrap_or_default();
                    let stopped = reached
                        .lines()
                        .last()
                        .and_then(|n| n.parse::<usize>().ok())
                        .filter(|n| *n < left.len());
                    let Some(stopped) = stopped else {
                        return Err(error.context("running the port on the inputs"));
                    };
                    left.remove(stopped);
                    continue;
                }
            };
            ensure!(
                outcome.missing.is_empty(),
                "a port does not provide {}, so the two cannot be compared",
                outcome.missing.join(", ")
            );
            ensure!(
                outcome.mismatches.len() == left.len(),
                "the replay did not return an answer for every input"
            );
            for mut m in outcome.mismatches {
                let at = position(&m)
                    .and_then(|n| left.get(n))
                    .context("the replay named an input it was not given")?;
                answers[*at] = Some(m["actual"].take());
            }
            return Ok(answers);
        }
        bail!("a port ended its process or ran past the time limit on more than {STOPS} inputs")
    }

    fn refused(&self, expected: &[(&Value, &Value)]) -> Result<HashSet<usize>> {
        let text = lines(
            expected
                .iter()
                .map(|(case, answer)| (*case, (*answer).clone())),
        );
        let options = self.options();
        let exact = harness::diff_text(&options, self.manifest, &text)?;
        harness::settle_replay(&options, exact, &[], None)?
            .mismatches
            .iter()
            .map(|m| position(m).context("the replay did not number a difference"))
            .collect()
    }

    pub(crate) fn answered(&self, cases: &[Value]) -> Result<Answered> {
        let first = self.ask(cases)?;
        let (kept, first): (Vec<Value>, Vec<Value>) = cases
            .iter()
            .zip(first)
            .filter_map(|(case, answer)| Some((case.clone(), answer?)))
            .unzip();
        let second = self.ask(&kept)?;
        let unanswered = cases.len() - kept.len();
        let total = kept.len();
        let (cases, answers): (Vec<Value>, Vec<Value>) = kept
            .into_iter()
            .zip(first)
            .zip(second)
            .filter(|((_, a), b)| b.as_ref().is_some_and(|b| identical(a, b)))
            .map(|(pair, _)| pair)
            .unzip();
        Ok(Answered {
            unsteady: total - cases.len(),
            unanswered,
            cases,
            answers,
        })
    }

    pub(crate) fn compare(&self, reference: &Answered) -> Result<Compared> {
        let actual = self.ask(&reference.cases)?;
        let changed: Vec<usize> = (0..actual.len())
            .filter(|&i| {
                actual[i]
                    .as_ref()
                    .is_none_or(|a| !identical(a, &reference.answers[i]))
            })
            .collect();
        let ran: Vec<usize> = (0..actual.len()).filter(|&i| actual[i].is_some()).collect();
        let mut refused: HashSet<usize> = HashSet::new();
        if changed.iter().any(|&i| actual[i].is_some()) {
            let expected: Vec<_> = ran
                .iter()
                .map(|&i| (&reference.cases[i], &reference.answers[i]))
                .collect();
            refused.extend(self.refused(&expected)?.iter().map(|&n| ran[n]));
        }
        if changed
            .iter()
            .any(|i| actual[*i].is_some() && !refused.contains(i))
        {
            let cases: Vec<Value> = ran.iter().map(|&i| reference.cases[i].clone()).collect();
            let again = self.ask(&cases)?;
            refused.extend(ran.iter().zip(again).filter_map(|(&i, again)| {
                let steady = again
                    .zip(actual[i].as_ref())
                    .is_some_and(|(b, a)| identical(a, &b));
                (!steady).then_some(i)
            }));
        }
        let total = changed.len();
        let differ: Vec<Difference> = changed
            .into_iter()
            .filter(|i| actual[*i].is_none() || refused.contains(i))
            .map(|index| Difference {
                index,
                actual: actual[index].clone(),
            })
            .collect();
        Ok(Compared {
            within_rules: total - differ.len(),
            differ,
        })
    }
}

impl Answered {
    pub(crate) fn answer(&self, index: usize) -> &Value {
        &self.answers[index]
    }

    fn mismatch(&self, difference: &Difference) -> Value {
        let case = &self.cases[difference.index];
        let mut m = json!({
            "fn": name_of(case),
            "input": input_of(case),
            "expected": self.answers[difference.index],
            "actual": difference.actual,
        });
        if let Some(input) = m["input"].as_object_mut() {
            input.remove("module");
        }
        m
    }
}

fn kind_of(case: &Value, expected: &Value, actual: &Value) -> String {
    let args = if case.get("class").is_some() {
        json!([case["ctor"], case["calls"]])
    } else {
        case["args"].clone()
    };
    mismatch::group_of(&json!({
        "fn": name_of(case), "args": args, "expected": expected, "actual": actual
    }))
}

pub(crate) fn smaller(
    reference: &Side,
    port: &Side,
    signatures: &shrink::Signatures,
    from: (&Value, &Value, &Value),
    also: &dyn Fn(&Value, &Value) -> bool,
) -> Value {
    let (case, expected, actual) = from;
    let kind = kind_of(case, expected, actual);
    let start = Instant::now();
    let mut same = |batch: &[Value]| -> Result<Vec<bool>> {
        mutation::ensure_active()?;
        let asked = reference.answered(batch)?;
        let found = port.compare(&asked)?;
        let shown: HashSet<String> = found
            .differ
            .iter()
            .filter(|d| {
                let (case, expected) = (&asked.cases[d.index], asked.answer(d.index));
                d.actual
                    .as_ref()
                    .is_some_and(|a| kind_of(case, expected, a) == kind && also(expected, a))
            })
            .map(|d| asked.cases[d.index].to_string())
            .collect();
        Ok(batch
            .iter()
            .map(|c| shown.contains(&c.to_string()))
            .collect())
    };
    shrink::search(
        signatures,
        case,
        shrink::Limits::default(),
        &|| start.elapsed() > SHRINK,
        &mut same,
    )
    .map_or_else(|_| case.clone(), |found| found.case)
}

fn stays_inside(port: &str) -> bool {
    !OUTSIDE.iter().any(|module| {
        port.contains(&format!("std::{module}")) || port.contains(&format!("{module}::"))
    })
}

pub(crate) fn new_inputs(
    crate_dir: &Path,
    manifest: &Manifest,
    ports: &[&str],
    per_function: usize,
    seed: u64,
    recorded: &[Value],
) -> Result<Vec<Value>> {
    ensure!(
        per_function > 0,
        "the number of new inputs must be at least 1"
    );
    let options = harness::RecordOptions {
        crate_dir,
        count: per_function,
        inputs: None,
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    };
    let salt = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 0x100;
    let mut cases = harness::generate_cases_salted(&options, manifest, salt, recorded)?.cases;
    let texts = ports.iter().all(|port| stays_inside(port));
    for export in &manifest.exports {
        let types = boundaries::types_of(manifest, &export.file)?;
        let module = harness::module_path(&options, manifest, &export.file)?;
        let bases = boundary_bases(export, recorded, manifest.language);
        let mut calls = boundaries::complete_domain(manifest, export, &types).unwrap_or_default();
        for &port in ports {
            let around = boundaries::for_export(&boundaries::Request {
                manifest,
                export,
                types: &types,
                port: Some(port),
                bases: &bases,
                texts,
                salt,
                cases: boundaries::MAX_CASES,
            });
            calls.extend(around.args);
        }
        cases.retain(|c| {
            c["fn"] != export.name.as_str()
                || c["args"]
                    .as_array()
                    .is_none_or(|args| fuzz::call_conforms(args, &export.params, &types))
        });
        for args in calls {
            let mut case = json!({ "fn": export.name, "module": module, "args": args });
            harness::split_named(manifest.language, &export.params, &mut case);
            cases.push(case);
        }
    }
    for class in &manifest.classes {
        let types = boundaries::types_of(manifest, &class.file)?;
        let module = harness::module_path(&options, manifest, &class.file)?;
        let scenarios: Vec<&Value> = recorded
            .iter()
            .chain(&cases)
            .filter(|c| c["class"] == class.name.as_str())
            .collect();
        let mut ctors: Vec<Value> = Vec::new();
        for scenario in &scenarios {
            if ctors.len() < CTORS && !ctors.contains(&scenario["ctor"]) {
                ctors.push(scenario["ctor"].clone());
            }
        }
        let mut calls = Vec::new();
        for method in &class.methods {
            let bases: Vec<Value> = scenarios
                .iter()
                .flat_map(|s| s["calls"].as_array().into_iter().flatten())
                .filter(|c| c["method"] == method.name.as_str() && c.get("kwargs").is_none())
                .take(4)
                .map(|c| c["args"].clone())
                .collect();
            for &port in ports {
                let around = boundaries::for_export(&boundaries::Request {
                    manifest,
                    export: method,
                    types: &types,
                    port: Some(port),
                    bases: &bases,
                    texts,
                    salt,
                    cases: boundaries::MAX_CASES,
                });
                for args in around.args {
                    let mut call = json!({ "method": method.name, "args": args });
                    harness::split_keyword_only(&method.params, &mut call);
                    calls.push(call);
                }
            }
        }
        for ctor in &ctors {
            cases.extend(calls.iter().map(|call| {
                json!({ "class": class.name, "module": module, "ctor": ctor, "calls": [call] })
            }));
        }
    }
    let id = |case: &Value| fuzz::case_id_for_language(case, manifest.language);
    let mut seen: HashSet<String> = recorded.iter().map(id).collect();
    cases.retain(|case| seen.insert(id(case)));
    Ok(cases)
}

pub(crate) fn recorded_inputs(copy: &Path, crate_dir: &Path) -> Result<Vec<Value>> {
    let path = copy.join(CASES);
    let shown = crate_dir.join(CASES);
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    fs::read_to_string(&path)
        .with_context(|| format!("reading the copy of {}", shown.display()))?
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(i, line)| harness::parse_recorded(&shown, i + 1, line).map(|case| input_of(&case)))
        .collect()
}

fn source_of_commit(crate_dir: &Path, copy: &Path, name: &str) -> Result<String> {
    ensure!(
        !name.trim().is_empty() && !name.starts_with('-'),
        "--base needs a commit, branch or tag, not `{name}`"
    );
    let top = guard::git_line(crate_dir, &["rev-parse", "--show-toplevel"])?;
    let repo = PathBuf::from(top).canonical()?;
    let wanted = format!("{name}^{{commit}}");
    let commit = guard::git_line(&repo, &["rev-parse", "--verify", "--quiet", &wanted])
        .map_err(|_| anyhow::anyhow!("this clone has no commit `{name}`"))?;
    let here = crate_dir
        .strip_prefix(&repo)
        .context("the crate is not inside its repository")?
        .join("src");
    let here = here
        .to_str()
        .context("non-UTF-8 crate path")?
        .replace('\\', "/");
    let files = guard::tree(&repo, &commit, &here)?;
    ensure!(
        files.contains(&format!(
            "{here}/{}",
            crate::blood::port_file(crate_dir).trim_start_matches("src/")
        )),
        "commit `{name}` has no port in {here}"
    );
    let source = copy.join("src");
    fs::remove_dir_all(&source)?;
    for (path, text) in guard::blobs(&repo, &commit, &files)? {
        let rest = path
            .strip_prefix(&here)
            .map(|rest| rest.trim_start_matches('/'));
        let file = source.join(rest.context("the commit holds a file outside src")?);
        ensure!(
            file.components()
                .all(|c| c != std::path::Component::ParentDir),
            "the commit holds a file outside src"
        );
        fs::create_dir_all(file.parent().context("a file without a folder")?)?;
        fs::write(
            file,
            text.context("src holds something that is not a file")?,
        )?;
    }
    Ok(commit)
}

fn rules(manifest: &Manifest) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(t) = manifest.float_tolerance {
        out.push(format!("float-tolerance:{t:e}"));
    }
    if manifest.ignore_key_order {
        out.push("key-order-ignored".into());
    }
    if !manifest.messages {
        out.push("error-messages-not-compared".into());
    }
    out
}

pub fn run(options: &Options) -> Result<Report> {
    let dir = options
        .crate_dir
        .canonical()
        .context("locating the bridge")?;
    mutation::no_interrupted_recording(&dir)?;
    let manifest = Manifest::load(&dir)?;
    ensure!(
        matches!(
            (manifest.language, manifest.kind),
            (Lang::Ts, Kind::Napi) | (Lang::Python, Kind::Pyo3)
        ),
        "equiv supports TypeScript/JavaScript napi and Python PyO3 ports, and this one is {} ({})",
        manifest.language.name(),
        manifest.kind.label()
    );
    let names: BTreeSet<&str> = manifest
        .exports
        .iter()
        .map(|f| f.name.as_str())
        .chain(manifest.classes.iter().map(|c| c.name.as_str()))
        .collect();
    ensure!(!names.is_empty(), "bridge has no exports");

    let scratch = mutation::stage::scratch(&dir)?;
    let root = scratch.path();
    let template = mutation::stage::prepare(&dir, root)?;
    mutation::lock_dependencies(&template)?;
    let port_file = crate::blood::port_file(&template);
    let port = fs::read_to_string(template.join(port_file))
        .with_context(|| format!("reading {port_file}"))?;
    let copy = |name: &str| -> Result<Scratch> {
        let copy = root.join(name);
        fs::create_dir(&copy)?;
        let copy = Scratch(copy);
        crate::http::copy_tree(&template, copy.path())?;
        Ok(copy)
    };
    let old = copy("reference")?;
    let mut rests_on = Vec::new();
    let label = match options.reference {
        Reference::File(file) => {
            let text = fs::read_to_string(file)
                .with_context(|| format!("reading the reference port {}", file.display()))?;
            let into = old.path().join(port_file);
            fs::remove_file(&into)?;
            fs::write(into, text)?;
            rests_on.push(format!("shared:everything-but-{port_file}"));
            "file".to_string()
        }
        Reference::Commit(name) => {
            let commit = source_of_commit(&dir, old.path(), name)?;
            rests_on.push("shared:everything-but-src".to_string());
            format!("commit {commit}")
        }
    };
    let before = fs::read_to_string(old.path().join(port_file))?;
    let target = root.join("target");
    let (reference, current) = (
        Side {
            dir: old,
            manifest: &manifest,
        },
        Side {
            dir: copy("port")?,
            manifest: &manifest,
        },
    );
    for (side, what) in [(&reference, "the reference"), (&current, port_file)] {
        mutation::ensure_active()?;
        let file = side.dir.path().join(port_file);
        let text = fs::read(&file)?;
        fs::remove_file(&file)?;
        fs::write(file, text)?;
        ensure!(
            mutation::build(side.dir.path(), &target, &manifest)
                .with_context(|| format!("building {what}"))?,
            "{what} does not compile with the crate's current Cargo.toml and bindings"
        );
    }

    let recorded = recorded_inputs(&template, &dir)?;
    let new = new_inputs(
        &dir,
        &manifest,
        &[&port, &before],
        options.cases,
        options.seed,
        &recorded,
    )?;
    let all: Vec<Value> = recorded.iter().chain(&new).cloned().collect();
    let asked = reference
        .answered(&all)
        .context("asking the reference port")?;
    let found = current
        .compare(&asked)
        .with_context(|| format!("asking {port_file}"))?;
    mutation::ensure_active()?;

    let tried: BTreeSet<&str> = asked.cases.iter().map(name_of).collect();
    let untried: Vec<String> = names.difference(&tried).map(ToString::to_string).collect();
    let signatures = shrink::Signatures::of(&manifest)?;
    let mut shown: BTreeSet<&str> = BTreeSet::new();
    let mut mismatches = Vec::new();
    for difference in &found.differ {
        let case = &asked.cases[difference.index];
        if mismatches.len() == SHOWN || !shown.insert(name_of(case)) {
            continue;
        }
        let mut m = asked.mismatch(difference);
        if let Some(actual) = &difference.actual {
            let expected = asked.answer(difference.index);
            let case = smaller(
                &reference,
                &current,
                &signatures,
                (case, expected, actual),
                &|_, _| true,
            );
            if let Ok(small) = reference.answered(std::slice::from_ref(&case))
                && let Ok(again) = current.compare(&small)
                && let Some(d) = again.differ.first()
            {
                m = small.mismatch(d);
            }
        }
        mismatches.push(m);
    }

    let compared = asked.cases.len();
    let differ = found.differ.len();
    if found.within_rules > 0 {
        rests_on.extend(rules(&manifest));
    }
    let scope = format!("{} of {} exports", tried.len(), names.len());
    let mut claims = vec![if compared == 0 {
        Claim::not_run(
            "equiv",
            Against::ReferencePort,
            scope,
            "no input was compared",
        )
    } else {
        Claim::tested("equiv", Against::ReferencePort, differ == 0, scope)
            .inputs(
                compared,
                if recorded.is_empty() {
                    "fresh+boundary"
                } else {
                    "recorded+fresh+boundary"
                },
                Some(options.seed),
            )
            .rests_on(rests_on)
    }];
    let unknown: Vec<String> = [
        (
            asked.unsteady,
            "input",
            " the reference answered differently twice",
        ),
        (asked.unanswered, "input", " the reference did not answer"),
        (untried.len(), "export", " without a compared input"),
        (
            manifest.batches.len(),
            "batch function",
            ", which only `diff` and `gate` replay",
        ),
    ]
    .into_iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(n, what, why)| count(n, what) + why)
    .collect();
    if !unknown.is_empty() {
        claims.push(Claim::not_run(
            "equiv-not-compared",
            Against::ReferencePort,
            "inputs left out",
            unknown.join(", "),
        ));
    }
    let passed = compared > 0 && differ == 0 && asked.unsteady == 0 && untried.is_empty();
    let mut report = Report {
        schema: state::schema("equiv"),
        at: state::now(),
        port_sha256: mutation::digest(&port),
        reference_sha256: mutation::digest(&before),
        reference: label,
        seed: options.seed,
        recorded: recorded.len(),
        generated: new.len(),
        compared,
        differ,
        within_rules: found.within_rules,
        unsteady: asked.unsteady,
        unanswered: asked.unanswered,
        untried,
        mismatches,
        passed,
        say: String::new(),
        claims_schema: evidence::SCHEMA,
        claims,
    };
    report.say = say(&report);
    Ok(report)
}

fn say(r: &Report) -> String {
    let head = if r.compared == 0 {
        "Nothing was compared with the reference port.".to_string()
    } else if r.differ > 0 {
        format!(
            "Differs from the reference port on {} of {}.",
            r.differ,
            count(r.compared, "input")
        )
    } else {
        format!(
            "Matches the reference port on the {} tried.",
            count(r.compared, "input")
        )
    };
    let mut out = vec![head];
    if r.within_rules > 0 {
        out.push(format!(
            "{} counted as a match {} not identical, only within the crate's comparison rules.",
            count(r.within_rules, "answer"),
            if r.within_rules == 1 { "is" } else { "are" }
        ));
    }
    out.extend(
        r.claims
            .iter()
            .filter_map(Claim::reason)
            .filter(|_| r.compared > 0)
            .map(|reason| format!("Not known: {reason}.")),
    );
    out.push(
        "This is a test result against the reference only. It does not say that either port matches the original, which `diff` and `gate` compare."
            .into(),
    );
    out.join(" ")
}

pub fn text(r: &Report) -> String {
    let mut out = vec![format!(
        "Reference: {}. {} recorded and {} new inputs, seed {}.",
        r.reference, r.recorded, r.generated, r.seed
    )];
    if r.port_sha256 == r.reference_sha256 {
        out.push("Both ports are the same text.".into());
    }
    for m in &r.mismatches {
        let input = &m["input"];
        let call = if input.get("class").is_some() {
            json!([input["ctor"], input["calls"]])
        } else if input.get("kwargs").is_some() {
            json!([input["args"], input["kwargs"]])
        } else {
            input["args"].clone()
        };
        let actual = if m["actual"].is_null() {
            "ended the process or ran past the time limit".to_string()
        } else {
            m["actual"].to_string()
        };
        out.push(format!(
            "  {} {call}\n    reference: {}\n    port: {actual}",
            m["fn"].as_str().unwrap_or_default(),
            m["expected"]
        ));
    }
    out.push(r.say.clone());
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn a_named_python_call_is_a_boundary_base() {
        let param = |name: &str| crate::ts::exports::Param {
            name: name.into(),
            ts_type: "unknown".into(),
            optional: name != "text",
            positional_only: Some(false),
            ..Default::default()
        };
        let export = crate::ts::exports::ExportedFn {
            name: "pad".into(),
            params: vec![param("text"), param("width"), param("fill")],
            ..Default::default()
        };
        let recorded = [
            json!({ "fn": "pad", "args": ["x"], "kwargs": { "fill": "a" } }),
            json!({ "fn": "pad", "args": ["y", 3] }),
            json!({ "fn": "other", "args": ["z"] }),
        ];
        let bases = super::boundary_bases(&export, &recorded, crate::lang::Lang::Python);
        assert_eq!(
            bases,
            [json!(["x", { "$undefined": true }, "a"]), json!(["y", 3])]
        );
    }
}

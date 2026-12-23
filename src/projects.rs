use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::analyze::{self, Summary};
use crate::app::{cli_arg, cli_path};
use crate::lang::Lang;
use crate::profile::{CodeState, MIN_RUN_MS, SHORT_RUN_MS, runs_live};
use crate::report::count;
use crate::ts::discover::Workspace;
use crate::walk::Canonical as _;
use crate::worth_it::{self, Candidate, Class, Function, Judged, Measured, Verdict};

pub const DEFAULT_DEPTH: usize = 3;
const MAX_COMMANDS: usize = 10;

pub struct Options<'a> {
    pub folders: &'a [PathBuf],
    pub depth: usize,
    pub results: &'a [PathBuf],
    pub target: f64,
}

#[derive(Debug, Serialize)]
pub struct List {
    pub schema: String,
    pub at: String,
    pub target: f64,
    pub projects: Vec<Project>,
    pub skipped: Vec<Skipped>,
}

#[derive(Debug, Serialize)]
pub struct Skipped {
    pub path: String,
    pub why: String,
}

#[derive(Debug, Serialize)]
pub struct Units {
    pub ready: usize,
    pub caution: usize,
    pub blocked: usize,
    pub keep: usize,
}

#[derive(Debug, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    Current,
    OutOfDate,
}

#[derive(Debug, Serialize)]
pub struct Run {
    pub state: State,
    pub at: String,
    pub command: Vec<String>,
    pub total_ms: f64,
    pub verdict: Verdict,
    pub own_code_pct: f64,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Suggestion {
    pub command: Vec<String>,
    pub from: String,
}

#[derive(Debug, Serialize)]
pub struct Project {
    pub root: String,
    pub name: String,
    pub language: Lang,
    pub commit: Option<String>,
    pub git: bool,
    pub units: Units,
    pub ported: usize,
    pub class: Class,
    pub why: String,
    pub measured: Option<Run>,
    pub candidates: Vec<Candidate>,
    pub commands: Vec<Suggestion>,
    pub next: String,
}

#[derive(Deserialize)]
struct Saved {
    root: PathBuf,
    language: Lang,
    command: Vec<String>,
    at: String,
    source: Option<String>,
    total_ms: f64,
    own_code_pct: f64,
    child_pct: f64,
    all_own_code_ceiling: Option<f64>,
    candidates: Vec<SavedFunction>,
}

#[derive(Deserialize)]
struct SavedFunction {
    name: String,
    file: String,
    line: u32,
    share: f64,
    ceiling: f64,
}

impl Saved {
    fn measured(&self, analysis: Option<&analyze::Report>) -> Measured {
        Measured {
            total_ms: self.total_ms,
            own_code_pct: self.own_code_pct,
            child_pct: self.child_pct,
            all_own_code_ceiling: self.all_own_code_ceiling,
            functions: self
                .candidates
                .iter()
                .map(|c| Function {
                    name: c.name.clone(),
                    file: c.file.clone(),
                    line: c.line,
                    share: c.share,
                    ceiling: c.ceiling,
                    code: analysis.and_then(|a| CodeState::of_file(a, &c.file)),
                })
                .collect(),
        }
    }
}

fn read_result(path: &Path) -> Result<Saved> {
    ensure!(
        path.metadata()
            .with_context(|| format!("reading {}", path.display()))?
            .is_file(),
        "not a regular file"
    );
    let value: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path)?)
        .context("not a JSON file `worth-it --json` wrote")?;
    ensure!(
        value["schema"] == crate::state::schema("worth-it").as_str(),
        "not an answer of `blood-anything worth-it --json`"
    );
    ensure!(
        value["candidates"].is_array() && value["root"].is_string(),
        "an older blood-anything wrote it, without the project and its source: run `worth-it` again"
    );
    serde_json::from_value(value).context("not a complete answer of `worth-it --json`")
}

#[derive(Default)]
struct Found {
    roots: BTreeSet<PathBuf>,
    skipped: BTreeMap<String, String>,
}

impl Found {
    fn skip(&mut self, path: &Path, why: impl Into<String>) {
        self.skipped
            .insert(path.to_string_lossy().into_owned(), why.into());
    }

    fn look(&mut self, dir: &Path, top: &Path, depth: usize) {
        let entries: std::io::Result<Vec<_>> = std::fs::read_dir(dir).and_then(Iterator::collect);
        let mut entries = match entries {
            Ok(entries) => entries,
            Err(e) => return self.skip(dir, format!("the folder could not be read: {e}")),
        };
        let has = |known: &dyn Fn(&str) -> bool| {
            entries
                .iter()
                .any(|e| known(&e.file_name().to_string_lossy()))
        };
        if has(&|name| name == crate::bridge::MANIFEST) {
            return;
        }
        if has(&|name| name == ".git" || Lang::is_manifest(name)) {
            self.roots.insert(dir.to_path_buf());
            return;
        }
        if depth == 0 {
            return;
        }
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || crate::walk::never_holds_source(&name) {
                continue;
            }
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_symlink() => {
                    if let Ok(real) = path.canonical()
                        && real.is_dir()
                        && !real.starts_with(top)
                    {
                        self.skip(
                            &path,
                            "a link out of the folder: links are not followed. Give the folder it \
                             points to if you want it listed",
                        );
                    }
                }
                Ok(kind) if kind.is_dir() => self.look(&path, top, depth - 1),
                Ok(_) => {}
                Err(e) => self.skip(&path, format!("it could not be read: {e}")),
            }
        }
    }
}

pub fn list(opts: &Options) -> Result<List> {
    let target = worth_it::check_target(opts.target).map_err(anyhow::Error::msg)?;
    if opts.folders.is_empty() {
        bail!("give at least one folder to look in, e.g. `blood-anything projects ~/work`");
    }
    let mut found = Found::default();
    for folder in opts.folders {
        match crate::walk::resolve_root(folder) {
            Ok(top) if top.is_dir() => found.look(&top, &top, opts.depth),
            Ok(_) => found.skip(folder, "a file; `projects` takes folders"),
            Err(e) => found.skip(folder, format!("{e:#}")),
        }
    }
    let mut results: BTreeMap<PathBuf, Vec<Saved>> = BTreeMap::new();
    for path in opts.results {
        match read_result(path) {
            Ok(saved) => {
                let root = saved
                    .root
                    .canonical()
                    .unwrap_or_else(|_| saved.root.clone());
                if found.roots.contains(&root) {
                    results.entry(root).or_default().push(saved);
                } else {
                    found.skip(
                        path,
                        format!(
                            "its project {} is not among the projects found",
                            root.display()
                        ),
                    );
                }
            }
            Err(e) => found.skip(path, format!("{e:#}")),
        }
    }
    let mut projects = Vec::new();
    for root in std::mem::take(&mut found.roots) {
        let saved = results.remove(&root).unwrap_or_default();
        let looked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            project(&root, saved, target)
        }));
        match looked {
            Ok(Ok(project)) => projects.push(project),
            Ok(Err(e)) => found.skip(&root, format!("{e:#}")),
            Err(_) => found.skip(&root, "the analysis stopped on a bug in blood-anything"),
        }
    }
    let top = |p: &Project| p.candidates.first().map_or(0.0, |c| c.ceiling);
    projects.sort_by(|a, b| {
        a.class
            .cmp(&b.class)
            .then_with(|| top(b).total_cmp(&top(a)))
            .then_with(|| (&a.name, &a.root).cmp(&(&b.name, &b.root)))
    });
    Ok(List {
        schema: crate::state::schema("projects"),
        at: crate::state::now(),
        target,
        projects,
        skipped: found
            .skipped
            .into_iter()
            .map(|(path, why)| Skipped { path, why })
            .collect(),
    })
}

fn project(root: &Path, mut saved: Vec<Saved>, target: f64) -> Result<Project> {
    saved.sort_by(|a, b| b.at.cmp(&a.at));
    let mut sources: Vec<(Lang, Option<String>)> = Vec::new();
    let mut current = None;
    for (i, result) in saved.iter().enumerate() {
        if !sources.iter().any(|(lang, _)| *lang == result.language) {
            sources.push((result.language, worth_it::source(root, result.language)));
        }
        let now = sources.iter().find(|(lang, _)| *lang == result.language);
        if result.source.is_some() && now.is_some_and(|(_, source)| *source == result.source) {
            current = Some(i);
            break;
        }
    }
    let state = if current.is_some() {
        State::Current
    } else {
        State::OutOfDate
    };
    let latest = (!saved.is_empty()).then(|| saved.swap_remove(current.unwrap_or(0)));

    let lang = match latest.as_ref().filter(|_| state == State::Current) {
        Some(result) => result.language,
        None => Lang::detect(root),
    };
    let (analysis, workspace) = analyze::analyze_workspace(root, Some(lang))?;
    if workspace.files.is_empty() {
        bail!(
            "{}",
            analysis
                .no_source_warning()
                .or(analysis.warnings.first().map(String::as_str))
                .unwrap_or("no source files to look at")
        );
    }
    let commands = suggestions(root, lang, &workspace);
    let not_portable = worth_it::no_portable_code(&analysis.summary, lang);
    let judged = latest.as_ref().map(|result| {
        let current = state == State::Current;
        worth_it::judge(
            result.measured(current.then_some(&analysis)),
            target,
            not_portable.clone(),
        )
    });
    let measured = latest.as_ref().zip(judged.as_ref()).map(|(r, j)| Run {
        state,
        at: r.at.clone(),
        command: r.command.clone(),
        total_ms: r.total_ms,
        verdict: j.verdict,
        own_code_pct: r.own_code_pct,
    });
    let (class, why, candidates) = match (judged, not_portable) {
        (Some(judged), _) if state == State::Current => {
            let Judged {
                class,
                class_why,
                candidates,
                ..
            } = judged;
            (class, class_why, candidates)
        }
        (_, Some(why)) => (Class::Unsuitable, why, Vec::new()),
        (Some(_), None) => (
            Class::NotMeasured,
            format!(
                "The source changed since the {} run of {}, so that answer no longer counts.",
                milliseconds(measured.as_ref().map_or(0.0, |m| m.total_ms)),
                measured.as_ref().map_or("", |m| m.at.as_str())
            ),
            Vec::new(),
        ),
        (None, None) => (
            Class::NotMeasured,
            unmeasured(&analysis.summary),
            Vec::new(),
        ),
    };
    let next = next(
        root,
        lang,
        class,
        measured.as_ref(),
        &candidates,
        &commands,
        target,
    );
    Ok(Project {
        root: root.to_string_lossy().into_owned(),
        name: root.file_name().map_or_else(
            || root.to_string_lossy().into_owned(),
            |n| n.to_string_lossy().into_owned(),
        ),
        language: lang,
        commit: worth_it::commit(root),
        git: root.ancestors().any(|d| d.join(".git").exists()),
        units: Units {
            ready: analysis.summary.ready,
            caution: analysis.summary.caution,
            blocked: analysis.summary.blocked,
            keep: analysis.summary.keep,
        },
        ported: crate::port_map::ported_units(root),
        class,
        why,
        measured,
        candidates,
        commands,
        next,
    })
}

fn milliseconds(ms: f64) -> String {
    format!("{ms:.0} ms")
}

fn unmeasured(units: &Summary) -> String {
    format!(
        "No measured run. The scan marks {} of {} ready, which says nothing about speed.",
        units.ready,
        count(units.units, "unit")
    )
}

fn next(
    root: &Path,
    lang: Lang,
    class: Class,
    measured: Option<&Run>,
    candidates: &[Candidate],
    commands: &[Suggestion],
    target: f64,
) -> String {
    let words = |command: &[String]| {
        command
            .iter()
            .map(|w| cli_arg(w))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let at = cli_path(root);
    let option = if target == worth_it::DEFAULT_TARGET {
        String::new()
    } else {
        format!(" --target {target}")
    };
    let measure = |workload: &str| format!("`blood-anything worth-it {at}{option} -- {workload}`");
    let workload = measured.map(|m| words(&m.command));
    match class {
        Class::Recommended => {
            let picked = candidates.iter().find(|c| c.class == Class::Recommended);
            format!(
                "Try one port on a branch or a copy: `blood-anything go {at} --function {} -- {}`.",
                cli_arg(picked.map_or("", |c| &c.name)),
                workload.unwrap_or_default()
            )
        }
        Class::Experimental => {
            let workload = workload.unwrap_or_default();
            if measured.is_some_and(|m| m.total_ms < SHORT_RUN_MS) {
                return format!(
                    "Measure a run of {SHORT_RUN_MS:.0} ms or more: give the workload more to do, \
                     then {}.",
                    measure(&workload)
                );
            }
            match candidates
                .iter()
                .find(|c| c.class == class && c.ceiling >= target)
            {
                Some(c) => format!(
                    "Read the risks of {} first: `blood-anything analyze {at}`.",
                    c.file
                ),
                None => format!(
                    "See which functions would have to move together: `blood-anything profile {at} \
                     -- {workload}`."
                ),
            }
        }
        Class::Unsuitable if measured.is_some_and(|m| m.state == State::Current) => {
            "Keep the original.".into()
        }
        Class::Unsuitable => {
            format!("Keep the original. `blood-anything analyze {at}` says why.")
        }
        Class::NotMeasured if !runs_live(lang) => format!(
            "`worth-it` does not run {} programs. Profile it with its own tools and import a pprof \
             file: `blood-anything profile {at} --pprof FILE`.",
            lang.name()
        ),
        Class::NotMeasured => match (measured, workload, commands.first()) {
            (Some(m), Some(workload), _) if m.state == State::OutOfDate => {
                format!("Measure it again: {}.", measure(&workload))
            }
            (Some(_), Some(workload), _) => format!(
                "Measure a run of {MIN_RUN_MS:.0} ms or more: give the workload more to do, then \
                 {}.",
                measure(&workload)
            ),
            (_, _, Some(first)) => format!(
                "Check that `{}` is safe and does realistic work, then measure it (this runs the \
                 project's code): {}.",
                words(&first.command),
                measure(&words(&first.command))
            ),
            _ => format!(
                "Measure one realistic run (this runs the project's code): {}.",
                measure("<your workload>")
            ),
        },
    }
}

const RISKY_PARTS: [&str; 10] = [
    "deploy",
    "publish",
    "releas",
    "migrat",
    "destroy",
    "rollback",
    "upload",
    "uninstall",
    "terraform",
    "provision",
];
const RISKY_WORDS: [&str; 13] = [
    "push",
    "drop",
    "prod",
    "production",
    "reset",
    "clean",
    "delete",
    "remove",
    "wipe",
    "seed",
    "ship",
    "install",
    "truncate",
];
const RISKY_IN_TEXT: [&str; 4] = ["push", "drop", "truncate", "dropdb"];

fn name_words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut lower = false;
    for c in name.chars() {
        if !c.is_alphanumeric() {
            words.push(String::new());
            lower = false;
            continue;
        }
        if c.is_uppercase() && lower {
            words.push(String::new());
        }
        lower = c.is_lowercase() || c.is_ascii_digit();
        if let Some(last) = words.last_mut() {
            last.extend(c.to_lowercase());
        }
    }
    words.retain(|w| !w.is_empty());
    words
}

fn risky_name(name: &str) -> bool {
    name_words(name).iter().any(|w| {
        RISKY_WORDS.contains(&w.as_str()) || RISKY_PARTS.iter().any(|part| w.contains(part))
    })
}

fn risky_text(text: &str) -> bool {
    text.split_whitespace()
        .filter(|w| !w.starts_with('-'))
        .flat_map(name_words)
        .any(|w| {
            RISKY_IN_TEXT.contains(&w.as_str()) || RISKY_PARTS.iter().any(|part| w.contains(part))
        })
}

fn purpose(name: &str) -> Option<usize> {
    let words = name_words(name);
    ["bench", "test", "start"].iter().position(|kind| {
        words.iter().any(|w| match *kind {
            "bench" => matches!(w.as_str(), "bench" | "benches" | "benchmark" | "benchmarks"),
            "test" => matches!(w.as_str(), "test" | "tests"),
            kind => w == kind,
        })
    })
}

fn regular_text(path: &Path) -> Option<String> {
    path.symlink_metadata()
        .ok()
        .filter(std::fs::Metadata::is_file)?;
    std::fs::read_to_string(path).ok()
}

fn package_scripts(root: &Path) -> Vec<(usize, Suggestion)> {
    let Some(text) = regular_text(&root.join("package.json")) else {
        return Vec::new();
    };
    let Ok(package) =
        serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}'))
    else {
        return Vec::new();
    };
    let runner = [
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
    ]
    .iter()
    .find(|(lock, _)| root.join(lock).is_file())
    .map_or("npm", |(_, runner)| runner);
    let Some(scripts) = package["scripts"].as_object() else {
        return Vec::new();
    };
    let body = |name: &str| scripts.get(name).and_then(serde_json::Value::as_str);
    scripts
        .keys()
        .filter_map(|name| {
            let rank = purpose(name)?;
            let text = body(name)?;
            let hook = ["pre", "post"].iter().any(|when| {
                name.strip_prefix(when)
                    .is_some_and(|rest| scripts.contains_key(rest))
            });
            let runs_risky = [name.clone(), format!("pre{name}"), format!("post{name}")]
                .iter()
                .filter_map(|n| body(n))
                .any(risky_text);
            if name.starts_with('-')
                || hook
                || risky_name(name)
                || runs_risky
                || text.contains("no test specified")
            {
                return None;
            }
            Some((
                rank,
                Suggestion {
                    command: vec![runner.into(), "run".into(), name.clone()],
                    from: "package.json".into(),
                },
            ))
        })
        .collect()
}

fn source_commands(root: &Path, lang: Lang, workspace: &Workspace) -> Vec<(usize, Suggestion)> {
    let mut out = Vec::new();
    let mut packages = BTreeSet::new();
    for file in &workspace.files {
        let path = file.path.as_str();
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        if path.starts_with('-') || risky_name(path) {
            continue;
        }
        if lang == Lang::Go {
            if name.ends_with("_test.go")
                && !packages.contains(dir)
                && regular_text(&root.join(path)).is_some_and(|t| t.contains("\nfunc Benchmark"))
            {
                packages.insert(dir);
                let package = if dir.is_empty() {
                    ".".to_string()
                } else {
                    format!("./{dir}")
                };
                let command = ["go", "test", "-run", "^$", "-bench", ".", &package];
                out.push((
                    0,
                    Suggestion {
                        command: command.iter().map(ToString::to_string).collect(),
                        from: path.into(),
                    },
                ));
            }
            continue;
        }
        let program = match (lang, name.rsplit_once('.').map(|(_, ext)| ext)) {
            (Lang::Python, Some("py")) => "python3",
            (Lang::Ruby, Some("rb")) => "ruby",
            (Lang::Ts, Some("js" | "mjs" | "cjs")) => "node",
            _ => continue,
        };
        let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
        let here = dir.is_empty() || purpose(dir) == Some(0);
        if here && !stem.contains("test") && purpose(stem) == Some(0) {
            out.push((
                0,
                Suggestion {
                    command: vec![program.into(), path.into()],
                    from: path.into(),
                },
            ));
        }
    }
    if lang == Lang::Python
        && let Some(from) = ["pyproject.toml", "pytest.ini", "setup.cfg", "tox.ini"]
            .into_iter()
            .find(|name| {
                regular_text(&root.join(name)).is_some_and(|t| {
                    t.contains("[tool.pytest")
                        || t.contains("[pytest]")
                        || t.contains("[tool:pytest]")
                })
            })
    {
        out.push((
            1,
            Suggestion {
                command: ["python3", "-m", "pytest"].map(String::from).to_vec(),
                from: from.into(),
            },
        ));
    }
    out
}

fn suggestions(root: &Path, lang: Lang, workspace: &Workspace) -> Vec<Suggestion> {
    let mut found = if lang == Lang::Ts {
        package_scripts(root)
    } else {
        Vec::new()
    };
    found.extend(source_commands(root, lang, workspace));
    found.sort_by_key(|(rank, _)| *rank);
    found
        .into_iter()
        .map(|(_, suggestion)| suggestion)
        .take(MAX_COMMANDS)
        .collect()
}

fn plain(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

const NEXT_SHOWN: usize = 3;

pub fn text(list: &List) -> String {
    let mut out = String::new();
    if list.projects.is_empty() {
        out.push_str(
            "No projects found. A project is a folder with `.git` or a project file such as \
             `package.json`. `--depth N` looks deeper.\n",
        );
    } else {
        let _ = writeln!(
            out,
            "{}, target {:.2}x. No project code was run.\n",
            count(list.projects.len(), "project"),
            list.target
        );
        let repeated = |p: &Project| list.projects.iter().filter(|o| o.name == p.name).count() > 1;
        let names: Vec<String> = list
            .projects
            .iter()
            .map(|p| plain(if repeated(p) { &p.root } else { &p.name }))
            .collect();
        let wide = names.iter().map(|n| n.chars().count()).max().unwrap_or(0);
        let speech = list
            .projects
            .iter()
            .map(|p| p.language.name().len())
            .max()
            .unwrap_or(0);
        for (p, name) in list.projects.iter().zip(&names) {
            let _ = writeln!(
                out,
                "{:<13} {name:<wide$}  {:<speech$}  {}",
                p.class.label(),
                p.language.name(),
                plain(&line(p, list.target))
            );
        }
        out.push_str("\nNext:\n");
        for (p, name) in list.projects.iter().zip(&names).take(NEXT_SHOWN) {
            let _ = writeln!(out, "- {name}: {}", plain(&p.next));
        }
        if list.projects.len() > NEXT_SHOWN {
            let _ = writeln!(
                out,
                "- {} more: `--json` has the next step of each.",
                list.projects.len() - NEXT_SHOWN
            );
        }
        if list.projects.iter().any(|p| p.measured.is_none()) {
            out.push_str(
                "\nSave an answer with `worth-it --json`, then pass the file back with \
                 `--results FILE`.\n",
            );
        }
        if list.projects.iter().any(|p| !p.candidates.is_empty()) {
            out.push_str(
                "\n`recommended` means worth trying one port. `at most` is a ceiling: a real port \
                 lands below it, and it does not say how often a program runs.\n",
            );
        }
    }
    if !list.skipped.is_empty() {
        out.push_str("\nSkipped:\n");
        for s in &list.skipped {
            let _ = writeln!(out, "- {}: {}", plain(&s.path), plain(&s.why));
        }
    }
    out
}

fn line(p: &Project, target: f64) -> String {
    match &p.measured {
        Some(m) if m.state == State::OutOfDate && p.class == Class::NotMeasured => {
            "the source changed since the saved run".into()
        }
        Some(_) if matches!(p.class, Class::Recommended | Class::Experimental) => p
            .candidates
            .iter()
            .find(|c| c.class == p.class && c.ceiling >= target)
            .map_or_else(
                || "only several functions together could reach the target".into(),
                |c| format!("{}: at most {:.2}x", c.name, c.ceiling),
            ),
        Some(m) if m.state == State::Current => format!(
            "{} run, {:.0}% in its own code",
            milliseconds(m.total_ms),
            m.own_code_pct
        ),
        _ => format!(
            "{} ready, {} caution, {} blocked, {} keep",
            p.units.ready, p.units.caution, p.units.blocked, p.units.keep
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_scripts_that_change_the_world_are_risky() {
        for name in [
            "deploy",
            "predeploy",
            "test:deploy",
            "deployTest",
            "publish",
            "release",
            "test-release",
            "db:migrate",
            "migration:test",
            "start:prod",
            "bench-push",
            "test_seed",
            "clean",
            "testReset",
        ] {
            assert!(risky_name(name), "{name}");
        }
        for name in [
            "bench",
            "test",
            "test:unit",
            "start",
            "benchmark-parse",
            "producer-test",
        ] {
            assert!(!risky_name(name), "{name}");
        }
    }

    #[test]
    fn what_a_script_runs_counts_too() {
        for text in [
            "jest && npm publish",
            "node x.js; git push",
            "npm run deploy",
            "knex migrate:latest && jest",
            "./scripts/release.sh",
        ] {
            assert!(risky_text(text), "{text}");
        }
        for text in [
            "cargo bench --release",
            "node bench.mjs",
            "vitest run --coverage",
        ] {
            assert!(!risky_text(text), "{text}");
        }
    }

    #[test]
    fn a_name_says_what_a_script_is_for() {
        assert_eq!(purpose("bench:parse"), Some(0));
        assert_eq!(purpose("testUnit"), Some(1));
        assert_eq!(purpose("start"), Some(2));
        for name in ["build", "lint", "latest", "restart", "contest"] {
            assert_eq!(purpose(name), None, "{name}");
        }
    }

    #[test]
    fn control_characters_in_a_name_do_not_reach_the_terminal() {
        assert_eq!(plain("a\u{1b}[31mb\nc"), "a?[31mb?c");
    }
}

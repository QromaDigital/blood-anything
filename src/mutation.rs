//! Check which deliberate changes to a trusted N-API port its recording can distinguish.
//! Cargo and Node execute local code. The copies protect the working files from edits,
//! not the host from untrusted code.

use crate::walk::Canonical as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::bridge::{Kind, Manifest};
use crate::{contract, equiv, harness, process, recording, shrink, state};

mod edits;
pub(crate) mod stage;

const HUNT_INPUTS: &str = ".blood-anything/hunt-inputs.jsonl";
const HUNT_CASES: usize = 100;
const HUNT_SEED: u64 = 1;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Detected,
    Surviving,
    Invalid,
    Inconclusive,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Mutant {
    pub label: String,
    /// Digest of the complete replacement for the port's file.
    pub sha256: String,
    pub status: Status,
    pub detail: String,
    pub mismatches: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunt: Option<Hunt>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Hunted {
    Found,
    OnlyFails,
    NotFound,
    Inconclusive,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Hunt {
    pub outcome: Hunted,
    pub tried: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Report {
    pub schema: String,
    pub at: String,
    pub port: String,
    pub inputs: String,
    /// Same digest as the original-side contract.
    pub sha256: String,
    pub cases: usize,
    pub detected: usize,
    pub surviving: usize,
    pub invalid: usize,
    pub inconclusive: usize,
    pub mutants: Vec<Mutant>,
    pub passed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunt_inputs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep: Option<String>,
    /// Set only by the caller that persists the completed experiment.
    #[serde(default)]
    pub saved: bool,
}

pub fn text(report: &Report) -> String {
    let mut lines = vec![format!(
        "Baseline matched {} recorded calls. {} detected, {} surviving, {} invalid, {} inconclusive.",
        report.cases, report.detected, report.surviving, report.invalid, report.inconclusive
    )];
    for mutant in &report.mutants {
        lines.push(format!("  {} — {}", mutant.label, mutant.detail));
        if let Some(hunt) = &mutant.hunt {
            let line = hunt.line.unwrap_or_default();
            lines.push(match hunt.outcome {
                Hunted::Found => format!("    told apart by the input on line {line}"),
                Hunted::OnlyFails => {
                    format!("    fails on the input on line {line}, where the port answers")
                }
                Hunted::NotFound => format!(
                    "    no input found in {} new ones. Others may tell them apart",
                    hunt.tried
                ),
                Hunted::Inconclusive => "    the new inputs could not be compared".into(),
            });
        }
    }
    if let (Some(file), Some(keep)) = (&report.hunt_inputs, &report.keep) {
        lines.push(format!(
            "The inputs are in {file}. The recording is unchanged. To record them with the original and add them:\n  {keep}"
        ));
    } else if report.surviving > 0 {
        lines.push("Review surviving changes. Add inputs that distinguish them, or check whether they are equivalent.".into());
    }
    lines.join("\n")
}

pub(crate) fn no_interrupted_recording(dir: &Path) -> Result<()> {
    ensure!(
        !dir.join(harness::WORK_DIR)
            .join("fuzz-restore")
            .try_exists()?,
        "a recording round is in progress or was interrupted. Finish it or run diff to recover the recording first"
    );
    Ok(())
}

pub(crate) fn ensure_active() -> Result<()> {
    ensure!(!crate::mcp::cancelled(), "the run was cancelled");
    Ok(())
}

/// No lockfile, recovery or state writes in the real bridge. Verify the private
/// copy against the manifest resolved at its original location (root may be relative).
fn verify(copy: &Path, manifest: &Manifest, digest: &str) -> Result<usize> {
    ensure!(
        contract::fingerprint(copy, contract::FILES)? == digest,
        "the recording changed"
    );
    ensure!(
        manifest.root.join(&manifest.unit).try_exists()?,
        "the original unit is missing"
    );
    let check = recording::verify(
        copy,
        manifest,
        recording::VerifyOptions {
            per_export: true,
            ..Default::default()
        },
    );
    ensure!(check.ok(), "{}", check.refusal());
    ensure!(
        !check.legacy && check.cases > 0,
        "mutation testing requires a fingerprinted recording"
    );
    Ok(check.cases)
}

/// Shared dependencies are fine. A fresh bridge artifact is mandatory, including
/// when Cargo's timestamp check sees two writes in the same clock tick.
pub(crate) fn build(dir: &Path, target: &Path, manifest: &Manifest) -> Result<bool> {
    let lib = manifest.lib_name();
    if crate::blood::is_blood(dir)
        && let Err(e) = crate::blood::build(dir, None)
    {
        // Anything else that failed (no compiler, no linker) says nothing about the edit.
        ensure!(!crate::blood::run(dir, &["check"])?.0, "{e}");
        return Ok(false);
    }
    let mut cmd = Command::new("cargo");
    cmd.current_dir(dir)
        .args([
            "build",
            "--release",
            "--lib",
            "--locked",
            "--message-format=json",
            "--target-dir",
        ])
        .arg(target)
        .env("CARGO_TARGET_DIR", target)
        .env_remove("CARGO_BUILD_BUILD_DIR");
    if manifest.kind == Kind::Pyo3 {
        let cargo = fs::read_to_string(dir.join("Cargo.toml"))?
            .parse()
            .context("parsing Cargo.toml")?;
        if crate::codegen::has_python_module_feature(&cargo) {
            cmd.args(["--features", crate::codegen::PYTHON_MODULE]);
        }
        if let Some(python) = crate::harness_py::pyo3_python(manifest.kind)? {
            cmd.env("PYO3_PYTHON", python);
        }
    }
    let started = SystemTime::now();
    let output = process::output(&mut cmd, process::BUILD)?;
    let cargo = dir.join("Cargo.toml");
    let built = target.join("release").join(format!(
        "{}{lib}{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    ));
    let mut fresh_build = false;
    let mut compile_error = false;
    for msg in output
        .stdout
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
    {
        if msg["manifest_path"].as_str().map(Path::new) != Some(&cargo)
            || msg["target"]["name"] != lib
        {
            continue;
        }
        if msg["reason"] == "compiler-message" && msg["message"]["level"] == "error" {
            compile_error = true;
        }
        if msg["reason"] == "compiler-artifact"
            && msg["fresh"] == false
            && msg["filenames"].as_array().is_some_and(|files| {
                files
                    .iter()
                    .any(|p| p.as_str().map(Path::new) == Some(&built))
            })
        {
            fresh_build = true;
        }
    }
    if !output.success() && compile_error {
        return Ok(false);
    }
    ensure!(
        output.success(),
        "Cargo failed to build the isolated bridge. Check the toolchain and Cargo.lock with a normal build\n{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    ensure!(
        fresh_build && built.is_file(),
        "Cargo did not report a newly compiled native library"
    );
    let deps =
        fs::read_to_string(built.with_extension("d")).context("reading Cargo build inputs")?;
    let port = dir.join("src").join("port.rs");
    ensure!(
        deps.replace("\\ ", " ")
            .contains(port.to_str().context("non-UTF-8 temporary path")?),
        "Cargo did not compile the trial's src/port.rs"
    );
    let installed = if manifest.kind == Kind::Pyo3 {
        let native = crate::harness_py::native_file(dir, manifest);
        fs::create_dir_all(native.parent().context("no package folder")?)?;
        native
    } else {
        dir.join(format!("{lib}.node"))
    };
    harness::install_dated(&built, &installed, dir, started)?;
    crate::built_from::record(dir)?;
    Ok(true)
}

pub(crate) fn digest(source: &str) -> String {
    let hash = Sha256::digest(source);
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn lock_dependencies(dir: &Path) -> Result<()> {
    if !dir.join("Cargo.lock").try_exists()? {
        let out = process::output(
            Command::new("cargo")
                .arg("generate-lockfile")
                .current_dir(dir),
            process::BUILD,
        )?;
        ensure!(
            out.success(),
            "could not resolve dependencies for the private mutation build"
        );
    }
    Ok(())
}

fn successful(actual: &Value) -> bool {
    actual.get("ok").is_some()
        && actual.get("error").is_none()
        && actual.get("panic").is_none()
        && actual.get("missing").is_none()
}

fn returned(expected: &Value, actual: &Value) -> bool {
    // A class mismatch describes a whole scenario. An identical, recorded
    // error at another step is harmless if the differing step returned.
    match (expected.as_array(), actual.as_array()) {
        (None, None) => successful(actual),
        (Some(want), Some(got)) => {
            let mut changed = false;
            for (w, g) in want.iter().zip(got) {
                if successful(g) {
                    changed |= w != g || !crate::mismatch::same_object_order(w, g);
                } else if w != g
                    || g.get("ok").is_some()
                    || g.get("panic").is_some()
                    || g.get("missing").is_some()
                    || g["error"]
                        .as_str()
                        .is_none_or(|e| e.starts_with("Blood trap:"))
                {
                    return false;
                }
            }
            want.len() == got.len() && changed
        }
        _ => false,
    }
}

fn classify(diff: harness::DiffOutcome, cases: usize) -> Result<(Status, usize)> {
    ensure!(
        diff.batches.iter().all(|b| {
            b.ok()
                && b.cases > 0
                && b.groups > 0
                && b.passed == b.cases
                && b.rank_passed == b.rank_checks
                && b.left_out == 0
                && b.not_decoded == 0
                && b.used_known_diffs.is_empty()
        }),
        "custom batch replay failed or left out recorded calls"
    );
    ensure!(
        cases > 0
            && diff.total == cases
            && diff.passed.checked_add(diff.failed) == Some(cases)
            && diff.missing.is_empty()
            && diff.left_out.is_empty()
            && diff.not_rerun == 0
            && diff.accepted == 0
            && diff.failed == diff.mismatches.len(),
        "incomplete mutation replay"
    );
    if diff.all_replayed() {
        return Ok((Status::Surviving, 0));
    }
    ensure!(
        diff.mismatches
            .iter()
            .all(|m| returned(&m["expected"], &m["actual"])),
        "the port threw an error or panicked during replay"
    );
    Ok((Status::Detected, diff.failed))
}

// Keep the original checks fixed even for a whole-file variant. A changed
// declaration can make the batch generator stop discovering an index or rank.
fn custom_batches(manifest: &Manifest, source: &str) -> Result<Vec<(String, bool)>> {
    let mut expected = Vec::new();
    if !manifest.batches.is_empty() {
        let mut api = crate::codegen::parse_port(source);
        crate::bridge::match_export_names(manifest, &mut api);
        for batch in &manifest.batches {
            let spec = crate::codegen_batch::spec_with(batch, &api, false)
                .map_err(anyhow::Error::msg)
                .context("cannot verify the mutation baseline's batch declarations")?;
            if spec.custom {
                expected.push((batch.function.clone(), spec.custom_rank));
            }
        }
    }
    Ok(expected)
}

struct Trial<'a> {
    template: &'a Path,
    root: &'a Path,
    manifest: &'a Manifest,
    cases: usize,
    digest: &'a str,
    batches: &'a [(String, bool)],
    recording: Option<&'a str>,
}

impl Trial<'_> {
    fn run(&self, index: usize, source: &str) -> Result<(Status, usize, harness::Scratch)> {
        let dir = self.root.join(format!("trial-{index}"));
        fs::create_dir(&dir)?;
        let trial = harness::Scratch(dir);
        let dir = trial.path();
        crate::http::copy_tree(self.template, dir)?;
        // A read-only checkout still permits editing our own private copy.
        let port = dir.join(crate::blood::port_file(dir));
        fs::remove_file(&port)?;
        fs::write(port, source)?;
        ensure!(
            contract::fingerprint(dir, contract::FILES)? == self.digest,
            "trial recording changed"
        );
        let inputs = state::evidence_id(dir)?;
        let target = self.root.join("target");
        if !build(dir, &target, self.manifest)? {
            return Ok((Status::Invalid, 0, trial));
        }
        ensure!(
            state::evidence_id(dir)? == inputs,
            "build changed the trial inputs"
        );
        let opts = harness::DiffOptions {
            crate_dir: dir,
            module: None,
            node_args: &[],
            ignore_key_order: false,
            float_tolerance: None,
        };
        let mut diff = harness::settle_replay(&opts, harness::diff_exact(&opts)?, &[], None)?;
        if let Some(recording) = self.recording {
            diff.batches = crate::batch_check::run_mutation_replay(dir, recording, &target)
                .context("could not run the custom batch replay")?;
            ensure!(
                diff.batches.len() == self.batches.len()
                    && diff
                        .batches
                        .iter()
                        .zip(self.batches)
                        .all(|(b, (function, rank))| {
                            b.function == *function && (b.rank_checks > 0) == *rank
                        }),
                "custom batch replay did not exercise the original indexes and ranks"
            );
        }
        ensure!(
            state::evidence_id(dir)? == inputs,
            "replay changed the trial inputs"
        );
        let (status, mismatches) = classify(diff, self.cases)?;
        Ok((status, mismatches, trial))
    }
}

struct Hunter<'a> {
    port: equiv::Side<'a>,
    asked: equiv::Answered,
    signatures: shrink::Signatures<'a>,
    found: Vec<String>,
}

impl<'a> Hunter<'a> {
    fn new(
        dir: &Path,
        copy: harness::Scratch,
        manifest: &'a Manifest,
        ports: &[&str],
    ) -> Result<Self> {
        let recorded = equiv::recorded_inputs(copy.path(), dir)?;
        let inputs = equiv::new_inputs(dir, manifest, ports, HUNT_CASES, HUNT_SEED, &recorded)?;
        let port = equiv::Side {
            dir: copy,
            manifest,
        };
        let asked = port.answered(&inputs)?;
        Ok(Self {
            port,
            asked,
            signatures: shrink::Signatures::of(manifest)?,
            found: Vec::new(),
        })
    }

    fn hunt(&mut self, copy: harness::Scratch) -> Result<Hunt> {
        let mutant = equiv::Side {
            dir: copy,
            manifest: self.port.manifest,
        };
        let differ = mutant.compare(&self.asked)?.differ;
        let answers = |d: &equiv::Difference| {
            d.actual
                .as_ref()
                .is_some_and(|actual| returned(self.asked.answer(d.index), actual))
        };
        let tried = self.asked.cases.len();
        let (outcome, input) = if let Some(d) = differ.iter().find(|d| answers(d))
            && let Some(actual) = &d.actual
        {
            let from = (
                &self.asked.cases[d.index],
                self.asked.answer(d.index),
                actual,
            );
            let small = equiv::smaller(&self.port, &mutant, &self.signatures, from, &returned);
            (Hunted::Found, small)
        } else if let Some(d) = differ.first() {
            (Hunted::OnlyFails, self.asked.cases[d.index].clone())
        } else {
            let outcome = if tried == 0 {
                Hunted::Inconclusive
            } else {
                Hunted::NotFound
            };
            return Ok(Hunt {
                outcome,
                tried,
                line: None,
            });
        };
        let mut input = input;
        if let Some(fields) = input.as_object_mut() {
            fields.shift_remove("module");
        }
        let input = input.to_string();
        let line = self
            .found
            .iter()
            .position(|i| *i == input)
            .unwrap_or_else(|| {
                self.found.push(input);
                self.found.len() - 1
            });
        Ok(Hunt {
            outcome,
            tried,
            line: Some(line + 1),
        })
    }
}

/// With no variants, make at most `limit` deterministic edits. Explicit files
/// replace the complete port, one per trial. Never execute a variant until the
/// unmodified bridge has been rebuilt and passed the very same replay.
pub fn run(dir: &Path, limit: usize, variants: &[PathBuf], hunt: bool) -> Result<Report> {
    let dir = dir.canonical().context("locating the bridge")?;
    no_interrupted_recording(&dir)?;
    let manifest = Manifest::load(&dir)?;
    ensure!(
        manifest.kind == Kind::Napi && manifest.language == crate::lang::Lang::Ts,
        "mutate currently supports generated TypeScript/JavaScript N-API bridges"
    );
    ensure!(
        !manifest.exports.is_empty() || !manifest.classes.is_empty(),
        "bridge has no exports"
    );
    let port = state::port_version(&dir);
    let inputs = state::evidence_id(&dir)?;
    let sha256 = contract::fingerprint(&dir, contract::FILES)?;
    let scratch = stage::scratch(&dir)?;
    let root = scratch.path();
    let template = stage::prepare(&dir, root)?;
    let cases = verify(&template, &manifest, &sha256)?;
    let port_file = crate::blood::port_file(&template);
    let read = |file: &str| {
        fs::read_to_string(template.join(file)).with_context(|| format!("reading {file}"))
    };
    let source = read(port_file)?;
    let batches = custom_batches(&manifest, &read(crate::blood::SIGNATURES)?)?;
    let recording = (!manifest.batches.is_empty())
        .then(|| fs::read_to_string(template.join(harness::CASES)))
        .transpose()?;
    let changes = edits::plan(port_file, &source, limit, variants)?;
    let lib = manifest.lib_name();
    let loader = fs::read_to_string(template.join("index.cjs")).context("reading N-API loader")?;
    ensure!(
        loader.contains(&format!("require('./{lib}.node')")),
        "expected a generated N-API loader"
    );
    lock_dependencies(&template)?;
    let template_inputs = state::evidence_id(&template)?;
    let trial = Trial {
        template: &template,
        root,
        manifest: &manifest,
        cases,
        digest: &sha256,
        batches: &batches,
        recording: recording.as_deref(),
    };
    ensure_active()?;
    let baseline = trial.run(0, &source);
    ensure_active()?;
    let unchanged = match baseline.context("mutation baseline failed")? {
        (Status::Surviving, _, copy) => copy,
        (Status::Invalid, ..) => {
            bail!("mutation baseline did not compile. Fix the port before testing mutations")
        }
        (_, failures, _) => bail!(
            "mutation baseline differs on {failures} of {cases} calls. Fix the port before testing mutations"
        ),
    };
    let found_before = dir.join(HUNT_INPUTS);
    let mut hunter = if hunt {
        let given: Vec<String> = changes
            .iter()
            .filter(|_| !variants.is_empty())
            .map(|edit| edit.apply(&source))
            .collect();
        let ports: Vec<&str> = std::iter::once(source.as_str())
            .chain(given.iter().map(String::as_str))
            .collect();
        match fs::remove_file(&found_before) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        Some(
            Hunter::new(&dir, unchanged, &manifest, &ports)
                .context("asking the port about new inputs")?,
        )
    } else {
        None
    };

    let mut mutants = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (i, edit) in changes.into_iter().enumerate() {
        ensure_active()?;
        let changed = edit.apply(&source);
        let hash = digest(&changed);
        // Removing either inversion from !!flag would produce the same trial.
        if !seen.insert(hash.clone()) {
            continue;
        }
        let result = trial.run(i + 1, &changed);
        // A stopped child can also look like an inconclusive final trial.
        ensure_active()?;
        let (status, mismatches) = result
            .as_ref()
            .map_or((Status::Inconclusive, 0), |r| (r.0, r.1));
        let (result, copy) = match result {
            Ok((.., copy)) => (Ok(()), Some(copy)),
            Err(error) => (Err(error), None),
        };
        let detail = match status {
            Status::Detected => format!("detected by {mismatches} of {cases} calls"),
            Status::Surviving => "survived every recorded call".into(),
            Status::Invalid => "invalid, the changed code did not compile".into(),
            Status::Inconclusive => {
                // A driver's failure can contain arguments, file names and
                // arbitrary port output. Keep only the category in receipts.
                let error = result.err().map(|e| e.to_string()).unwrap_or_default();
                if error.contains(harness::DIFF_STOPPED) || error.contains("was stopped") {
                    "inconclusive, a command or case timed out".into()
                } else if error.contains("the port threw") {
                    "inconclusive, the port threw an error or panicked".into()
                } else if error.contains("custom batch") {
                    "inconclusive, custom batch replay failed or was incomplete".into()
                } else if error.contains("Cargo") {
                    "inconclusive, could not verify a fresh Cargo build".into()
                } else {
                    "inconclusive, could not verify a complete replay".into()
                }
            }
        };
        mutants.push(Mutant {
            label: edit.label,
            sha256: hash,
            status,
            detail,
            mismatches,
            hunt: hunter
                .as_mut()
                .zip(copy.filter(|_| status == Status::Surviving))
                .map(|(hunter, copy)| {
                    hunter.hunt(copy).unwrap_or(Hunt {
                        outcome: Hunted::Inconclusive,
                        tried: 0,
                        line: None,
                    })
                }),
        });
        ensure_active()?;
    }

    no_interrupted_recording(&dir)?;
    ensure!(
        template_inputs == state::evidence_id(&template)?,
        "shared mutation inputs changed during the trials"
    );
    ensure!(
        port == state::port_version(&dir)
            && inputs == state::evidence_id(&dir)?
            && sha256 == contract::fingerprint(&dir, contract::FILES)?,
        "bridge or recording changed during mutation testing"
    );
    verify(&template, &manifest, &sha256)?;
    let count = |status| mutants.iter().filter(|m| m.status == status).count();
    let detected = count(Status::Detected);
    ensure_active()?;
    let found = hunter.map_or_else(Vec::new, |h| h.found);
    let (mut hunt_inputs, mut keep) = (None, None);
    if !found.is_empty() {
        fs::create_dir_all(dir.join(harness::WORK_DIR))?;
        fs::write(&found_before, found.join("\n") + "\n")
            .with_context(|| format!("writing {}", found_before.display()))?;
        let print = if cfg!(windows) { "cmd /c type" } else { "cat" };
        // `type` reads what follows a `/` as an option.
        let file = found_before.to_string_lossy();
        let file = if cfg!(windows) {
            file.replace('/', "\\")
        } else {
            file.into_owned()
        };
        let print = format!("{print} {}", crate::app::shell_quote(&file));
        hunt_inputs = Some(found_before.to_string_lossy().into_owned());
        keep = Some(format!(
            "blood-anything fuzz {} --generator {} --explore-states 0 --keep=all",
            crate::app::cli_path(&dir),
            crate::app::shell_quote(&print)
        ));
    }
    Ok(Report {
        schema: state::schema("mutate"),
        at: state::now(),
        port,
        inputs,
        sha256,
        cases,
        detected,
        surviving: count(Status::Surviving),
        invalid: count(Status::Invalid),
        inconclusive: count(Status::Inconclusive),
        passed: detected > 0 && detected == mutants.len(),
        saved: false,
        hunt_inputs,
        keep,
        mutants,
    })
}

#[cfg(test)]
mod tests;

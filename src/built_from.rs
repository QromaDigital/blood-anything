//! Which sources the built library came from, by content.
//!
//! Cargo and the age check in `harness` compare modification times, so a source put in place with
//! an older date (`mv port.rs.bak port.rs`, `cp -p`, `tar x`, a restored backup) looks built
//! already. `build` therefore hashes what the crate is built from. When that is not what the last
//! build compiled, the crate's earlier builds are dropped from the target folder first, so Cargo
//! has to compile what is there now. Afterwards it writes `.blood-anything/built-from.json`: the
//! hashes of the sources and of the installed library. A replay runs only when both still hold.
//! Cargo's dep-info adds the files a scan of the sources misses: `#[path]` modules outside `src/`
//! and the files a build script declares.

use crate::walk::Canonical as _;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::bridge::{Kind, Manifest};
use crate::{cache, contract, gate, harness, state};

pub(crate) const FILE: &str = ".blood-anything/built-from.json";
pub(crate) const RELEASE: &str = "release";
pub(crate) const DEBUG: &str = "debug";
const UNREADABLE: &str =
    "cannot list what the library is built from; fix the cause below and build again";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Seal {
    schema: String,
    sources_sha256: String,
    /// Apart from the sources: Cargo writes the file during a first build, and compares its
    /// content itself.
    lockfile_sha256: Option<String>,
    /// Files in `sources_sha256` that only Cargo's dep-info names.
    #[serde(default)]
    compiled: Vec<PathBuf>,
    /// The crate with its tests and dev-dependencies, which `gate` compiles too. `None` when
    /// they cannot be listed.
    #[serde(default)]
    tests_sha256: Option<String>,
    target: PathBuf,
    /// When the crate's earlier builds were dropped, in seconds. A library linked before that
    /// was not compiled from these sources.
    forgotten_at: u64,
    /// `None` until a build has finished.
    library_sha256: Option<String>,
}

/// What the crate is built from right now.
struct Inputs {
    files: Vec<PathBuf>,
    sources_sha256: String,
    lockfile_sha256: Option<String>,
    packages: Vec<String>,
}

impl Inputs {
    fn of(crate_dir: &Path, compiled: &[PathBuf]) -> Result<Inputs> {
        let dir = crate_dir.canonical()?;
        let mut files = harness::build_inputs(&dir)?;
        files.extend_from_slice(compiled);
        let lockfile = gate::cargo_lockfile(&dir)?;
        let sources_sha256 = fingerprint(&dir, &mut files, &lockfile)?;
        Ok(Inputs {
            sources_sha256,
            lockfile_sha256: lockfile
                .try_exists()?
                .then(|| digest(&lockfile))
                .transpose()?,
            packages: files.iter().filter_map(|file| package(file)).collect(),
            files,
        })
    }
}

fn fingerprint(dir: &Path, files: &mut Vec<PathBuf>, lockfile: &Path) -> Result<String> {
    files.retain(|file| file != lockfile);
    files.sort();
    files.dedup();
    let names = files
        .iter()
        .map(|file| {
            file.strip_prefix(dir)
                .unwrap_or(file)
                .to_str()
                .context("a source path is not UTF-8")
        })
        .collect::<Result<Vec<_>>>()?;
    contract::fingerprint(dir, &names)
}

fn tests(crate_dir: &Path) -> Option<String> {
    let dir = crate_dir.canonical().ok()?;
    let mut files = gate::evidence_sources(&dir).ok()?;
    fingerprint(&dir, &mut files, &gate::cargo_lockfile(&dir).ok()?).ok()
}

/// The files Cargo reports for this library that are neither in `known` nor made by the build.
fn compiled(
    crate_dir: &Path,
    target: &Path,
    linked: &Path,
    known: &[PathBuf],
) -> Result<Vec<PathBuf>> {
    let (dir, target) = (crate_dir.canonical()?, target.canonical()?);
    let made_by_cargo = |file: &Path| {
        file.ancestors()
            .take_while(|folder| !dir.starts_with(folder))
            .any(|folder| folder == target || folder.join("CACHEDIR.TAG").is_file())
    };
    let text = match std::fs::read_to_string(linked.with_extension("d")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        text => text.context("reading the files cargo compiled")?,
    };
    let mut files: Vec<PathBuf> = text
        .lines()
        .filter_map(|line| line.split_once(": "))
        .flat_map(|(_, files)| {
            files
                .replace("\\ ", "\0")
                .split(' ')
                .map(|file| PathBuf::from(file.replace('\0', " ")))
                .collect::<Vec<_>>()
        })
        .filter(|file| file.is_absolute() && file.is_file())
        .filter_map(|file| file.canonical().ok())
        .filter(|file| !known.contains(file) && !made_by_cargo(file))
        .collect();
    files.sort();
    files.dedup();
    Ok(files)
}

fn package(file: &Path) -> Option<String> {
    if file.file_name()? != "Cargo.toml" {
        return None;
    }
    let doc: toml_edit::DocumentMut = std::fs::read_to_string(file).ok()?.parse().ok()?;
    Some(doc.get("package")?.get("name")?.as_str()?.to_string())
}

fn digest(file: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    contract::hash_file(file, &mut hash, None)?;
    Ok(crate::verifier::hex(&hash.finalize()))
}

fn seconds(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn load(crate_dir: &Path) -> Option<Seal> {
    state::load::<Seal>(crate_dir, FILE).filter(|seal| seal.schema == state::schema("built-from"))
}

fn save(crate_dir: &Path, seal: &Seal) -> Result<()> {
    ensure!(
        state::save_result(crate_dir, FILE, seal),
        "could not record what the library is built from"
    );
    Ok(())
}

fn discard(crate_dir: &Path) -> Result<()> {
    match std::fs::remove_file(crate_dir.join(FILE)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).context("removing the seal"),
        _ => Ok(()),
    }
}

/// Where Cargo keeps its intermediate builds when `build.build-dir` moves them out of `target`.
fn build_dir(crate_dir: &Path, target: &Path) -> Option<PathBuf> {
    let mut cargo = Command::new("cargo");
    cargo
        .args([
            "metadata",
            "--format-version=1",
            "--no-deps",
            "--manifest-path",
        ])
        .arg(crate_dir.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", target);
    let out = crate::process::output(&mut cargo, crate::process::QUICK).ok()?;
    let seen: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    let dir = PathBuf::from(seen["build_directory"].as_str()?);
    (dir != target).then_some(dir)
}

fn forget(crate_dir: &Path, inputs: &Inputs, compiled: Vec<PathBuf>) -> Result<Seal> {
    let target = cache::target_for(crate_dir)?;
    let forgotten_at = seconds(SystemTime::now());
    cache::forget(&target, &inputs.packages)?;
    if let Some(dir) = build_dir(crate_dir, &target.dir) {
        let shared = false;
        cache::forget(&cache::Target { dir, shared }, &inputs.packages)?;
    }
    let seal = Seal {
        schema: state::schema("built-from"),
        sources_sha256: inputs.sources_sha256.clone(),
        lockfile_sha256: inputs.lockfile_sha256.clone(),
        compiled,
        tests_sha256: tests(crate_dir),
        target: target.dir,
        forgotten_at,
        library_sha256: None,
    };
    save(crate_dir, &seal)?;
    Ok(seal)
}

/// Makes Cargo compile the sources and tests as they are now, in every profile, when they are not
/// the ones it compiled last.
pub(crate) fn before_gate(crate_dir: &Path) -> Result<()> {
    if let Some(seal) = prepare(crate_dir)?
        && seal.tests_sha256 != tests(crate_dir)
    {
        let inputs = Inputs::of(crate_dir, &seal.compiled)?;
        forget(crate_dir, &inputs, seal.compiled)?;
    }
    Ok(())
}

/// `None` when the inputs cannot be listed: the build may go on, and leaves a library no replay
/// accepts.
fn prepare(crate_dir: &Path) -> Result<Option<Seal>> {
    let seal = load(crate_dir);
    let compiled = seal
        .as_ref()
        .map_or_else(Vec::new, |seal| seal.compiled.clone());
    let Ok(inputs) = Inputs::of(crate_dir, &compiled) else {
        discard(crate_dir)?;
        return Ok(None);
    };
    let target = cache::target_for(crate_dir)?.dir;
    if let Some(seal) = seal
        && seal.sources_sha256 == inputs.sources_sha256
        && seal.target == target
    {
        return Ok(Some(seal));
    }
    forget(crate_dir, &inputs, compiled).map(Some)
}

/// Runs `build` on the crate's current sources and records what the library came from.
pub(crate) fn build(
    crate_dir: &Path,
    manifest: &Manifest,
    build: impl Fn() -> Result<PathBuf>,
) -> Result<PathBuf> {
    for _ in 0..3 {
        if let Some(path) = attempt(crate_dir, manifest, &build)? {
            return Ok(path);
        }
    }
    discard(crate_dir)?;
    bail!("cargo names other source files after every build, so the library cannot be recorded")
}

/// `None` when Cargo named files the record did not hold yet. They are in it now, and the next
/// attempt sees a change to one of them since this build read it.
fn attempt(
    crate_dir: &Path,
    manifest: &Manifest,
    build: &impl Fn() -> Result<PathBuf>,
) -> Result<Option<PathBuf>> {
    let Some(mut seal) = prepare(crate_dir)? else {
        return build().map(Some);
    };
    let mut path = build()?;
    let built = |seal: &Seal| -> Result<Option<String>> {
        let library = harness::replay_artifact(crate_dir, manifest)
            .context("the build left no library to load")?;
        let digest = digest(&library)?;
        Ok(seal
            .library_sha256
            .as_ref()
            .is_none_or(|last| *last == digest)
            .then_some(digest))
    };
    let library = match built(&seal)? {
        Some(library) => library,
        None => {
            let inputs = Inputs::of(crate_dir, &seal.compiled)?;
            seal = forget(crate_dir, &inputs, seal.compiled)?;
            path = build()?;
            built(&seal)?.context("the build left no library to load")?
        }
    };
    let now = Inputs::of(crate_dir, &seal.compiled)?;
    if now.sources_sha256 != seal.sources_sha256 {
        discard(crate_dir)?;
        bail!(
            "the crate's sources changed while cargo was building; run `blood-anything build {}` again",
            crate::app::cli_path(crate_dir)
        );
    }
    let linked = linked_library(&seal.target, manifest)?;
    if seconds(linked.metadata()?.modified()?) < seal.forgotten_at {
        discard(crate_dir)?;
        bail!(
            "cargo kept {} from before the crate's sources changed; save `src/lib.rs` again, so \
             its new date makes cargo compile it, and run `blood-anything build {}`",
            linked.display(),
            crate::app::cli_path(crate_dir)
        );
    }
    let scanned = Inputs::of(crate_dir, &[])?;
    let compiled = compiled(crate_dir, &seal.target, &linked, &scanned.files)?;
    let again = compiled.iter().any(|file| !seal.compiled.contains(file));
    let sources_sha256 = if compiled == seal.compiled {
        now.sources_sha256
    } else {
        Inputs::of(crate_dir, &compiled)?.sources_sha256
    };
    save(
        crate_dir,
        &Seal {
            sources_sha256,
            lockfile_sha256: now.lockfile_sha256,
            compiled,
            library_sha256: (!again).then_some(library),
            ..seal
        },
    )?;
    Ok((!again).then_some(path))
}

fn linked_library(target: &Path, manifest: &Manifest) -> Result<PathBuf> {
    let lib = manifest.lib_name();
    let (folder, names) = if manifest.kind == Kind::Wasm {
        (
            target.join("wasm32-unknown-unknown/release"),
            vec![format!("{lib}.wasm")],
        )
    } else {
        (
            target.join("release"),
            vec![
                format!("lib{lib}.so"),
                format!("lib{lib}.dylib"),
                format!("{lib}.dll"),
            ],
        )
    };
    names
        .iter()
        .map(|name| folder.join(name))
        .find(|path| path.is_file())
        .with_context(|| format!("no library for `{lib}` in {}", folder.display()))
}

/// Refuses a library that is not recorded as built from the sources as they are now.
pub(crate) fn require_current(crate_dir: &Path, manifest: &Manifest) -> Result<()> {
    let Some(library) =
        harness::replay_artifact(crate_dir, manifest).filter(|library| library.is_file())
    else {
        return Ok(());
    };
    let why = match load(crate_dir) {
        Some(Seal {
            sources_sha256,
            lockfile_sha256,
            compiled,
            library_sha256: Some(sealed),
            ..
        }) => {
            if sealed != digest(&library)? {
                "is not the library the last build installed"
            } else {
                let now = Inputs::of(crate_dir, &compiled).context(UNREADABLE)?;
                if now.sources_sha256 == sources_sha256 && now.lockfile_sha256 == lockfile_sha256 {
                    return Ok(());
                }
                "was built from other contents than the crate's sources have now"
            }
        }
        _ => {
            Inputs::of(crate_dir, &[]).context(UNREADABLE)?;
            "has no record of the sources it was built from"
        }
    };
    bail!(
        "{} {why}, so this would not test the current port; run `blood-anything build {}` first",
        library.display(),
        crate::app::cli_path(crate_dir)
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Builds {
    schema: String,
    crate_dir: PathBuf,
    target: PathBuf,
    sources_sha256: String,
    lockfile_sha256: Option<String>,
    compiled: Vec<PathBuf>,
    forgotten_at: u64,
    artifacts: BTreeMap<String, String>,
}

pub(crate) struct Built {
    pub(crate) linked: PathBuf,
    pub(crate) installed: PathBuf,
}

pub(crate) struct Place {
    crate_dir: PathBuf,
    target: PathBuf,
    record: PathBuf,
}

impl Place {
    pub(crate) fn app(app_dir: &Path, target: &Path) -> Self {
        let (crate_dir, target) = (real(app_dir), real(target));
        Self {
            record: target.join("blood-anything-built-from.json"),
            crate_dir,
            target,
        }
    }

    pub(crate) fn android(crate_dir: &Path, target: &Path) -> Self {
        let (crate_dir, target) = (real(crate_dir), real(target));
        Self {
            record: crate_dir.join(".blood-anything/built-from-android.json"),
            crate_dir,
            target,
        }
    }

    fn load(&self) -> Option<Builds> {
        state::load::<Builds>(&self.crate_dir, self.record.to_str()?)
            .filter(|builds| builds.schema == state::schema("builds"))
    }

    fn save(&self, builds: &Builds) -> Result<()> {
        let record = self
            .record
            .to_str()
            .context("the target folder is not UTF-8")?;
        ensure!(
            state::save_result(&self.crate_dir, record, builds),
            "could not record what {} was built from",
            self.crate_dir.display()
        );
        Ok(())
    }

    fn discard(&self) -> Result<()> {
        match std::fs::remove_file(&self.record) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).with_context(|| format!("removing {}", self.record.display()))
            }
            _ => Ok(()),
        }
    }

    fn drop_builds(&self, packages: &[String]) -> Result<()> {
        let shared = real(&cache::shared_dir()) == self.target;
        let dir = self.target.clone();
        cache::forget(&cache::Target { dir, shared }, packages)?;
        if let Some(dir) = build_dir(&self.crate_dir, &self.target) {
            let shared = false;
            cache::forget(&cache::Target { dir, shared }, packages)?;
        }
        Ok(())
    }

    fn forget(
        &self,
        inputs: &Inputs,
        compiled: Vec<PathBuf>,
        artifacts: BTreeMap<String, String>,
    ) -> Result<Builds> {
        let forgotten_at = seconds(SystemTime::now());
        self.drop_builds(&inputs.packages)?;
        let builds = Builds {
            schema: state::schema("builds"),
            crate_dir: self.crate_dir.clone(),
            target: self.target.clone(),
            sources_sha256: inputs.sources_sha256.clone(),
            lockfile_sha256: inputs.lockfile_sha256.clone(),
            compiled,
            forgotten_at,
            artifacts,
        };
        if self.target.is_dir() {
            self.save(&builds)?;
        }
        Ok(builds)
    }

    pub(crate) fn build(&self, name: &str, build: impl Fn() -> Result<Built>) -> Result<PathBuf> {
        for _ in 0..3 {
            if let Some(path) = self.attempt(name, &build)? {
                return Ok(path);
            }
        }
        self.discard()?;
        bail!("cargo names other source files after every build, so the build cannot be recorded")
    }

    fn attempt(&self, name: &str, build: &impl Fn() -> Result<Built>) -> Result<Option<PathBuf>> {
        let last = self
            .load()
            .filter(|last| last.crate_dir == self.crate_dir && last.target == self.target);
        let mut known = last
            .as_ref()
            .map_or_else(Vec::new, |last| last.compiled.clone());
        known.retain(|file| file.is_file());
        let Ok(inputs) = Inputs::of(&self.crate_dir, &known) else {
            self.discard()?;
            let folders = path_crates(vec![self.crate_dir.clone()]);
            let packages: Vec<_> = folders
                .iter()
                .filter_map(|dir| package(&dir.join("Cargo.toml")))
                .collect();
            self.drop_builds(&packages)?;
            return build().map(|built| Some(built.installed));
        };
        let same = last.filter(|last| last.sources_sha256 == inputs.sources_sha256);
        let mut builds = match same {
            Some(last) if last.artifacts.contains_key(name) => last,
            Some(last) => self.forget(&inputs, known, last.artifacts)?,
            None => self.forget(&inputs, known, BTreeMap::new())?,
        };
        let mut built = build()?;
        let mut made = digest(&built.installed)?;
        if builds.artifacts.get(name).is_some_and(|last| *last != made) {
            builds = self.forget(&inputs, builds.compiled, BTreeMap::new())?;
            built = build()?;
            made = digest(&built.installed)?;
        }
        let now = Inputs::of(&self.crate_dir, &builds.compiled)?;
        if now.sources_sha256 != builds.sources_sha256 {
            self.discard()?;
            bail!(
                "the sources of {} changed while cargo was building; run the command again",
                self.crate_dir.display()
            );
        }
        if seconds(built.linked.metadata()?.modified()?) < builds.forgotten_at {
            self.discard()?;
            bail!(
                "cargo kept {} from before the crate's sources changed; delete it and run the \
                 command again",
                built.linked.display()
            );
        }
        let scanned = Inputs::of(&self.crate_dir, &[])?;
        let compiled = compiled(&self.crate_dir, &self.target, &built.linked, &scanned.files)?;
        let again = compiled.iter().any(|file| !builds.compiled.contains(file));
        let mut all = builds.compiled.clone();
        all.extend(compiled);
        all.sort();
        all.dedup();
        if again || builds.lockfile_sha256 != now.lockfile_sha256 {
            builds.artifacts.clear();
        }
        if again {
            builds.sources_sha256 = Inputs::of(&self.crate_dir, &all)?.sources_sha256;
            builds.compiled = all;
        } else {
            builds.artifacts.insert(name.to_string(), made);
        }
        builds.lockfile_sha256 = now.lockfile_sha256;
        self.save(&builds)?;
        Ok((!again).then_some(built.installed))
    }

    pub(crate) fn stale(&self, name: &str, file: &Path) -> Result<Option<&'static str>> {
        let Some(last) = self.load() else {
            return Ok(Some("has no record of the sources it was built from"));
        };
        const OTHER: &str = "was built from other contents than the crate's sources have now";
        if last.compiled.iter().any(|file| !file.is_file()) {
            return Ok(Some(OTHER));
        }
        let now = Inputs::of(&self.crate_dir, &last.compiled).context(UNREADABLE)?;
        Ok(if last.artifacts.get(name) != Some(&digest(file)?) {
            Some("is not the one the last build made")
        } else if now.sources_sha256 != last.sources_sha256
            || now.lockfile_sha256 != last.lockfile_sha256
        {
            Some(OTHER)
        } else {
            None
        })
    }
}

fn real(path: &Path) -> PathBuf {
    let parent = || Some(path.parent()?.canonical().ok()?.join(path.file_name()?));
    path.canonical()
        .ok()
        .or_else(parent)
        .unwrap_or_else(|| path.to_path_buf())
}

pub(crate) fn path_crates(roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut crates = Vec::new();
    let mut next = roots;
    while let Some(dir) = next.pop() {
        if crates.contains(&dir) {
            continue;
        }
        if let Ok(text) = std::fs::read_to_string(dir.join("Cargo.toml"))
            && let Ok(doc) = crate::lang::without_bom(&text).parse::<toml_edit::DocumentMut>()
        {
            for table in ["dependencies", "build-dependencies"] {
                for (_, dep) in doc
                    .get(table)
                    .and_then(|t| t.as_table_like())
                    .into_iter()
                    .flat_map(|t| t.iter())
                {
                    if let Some(path) = dep.get("path").and_then(|p| p.as_str())
                        && let Ok(found) = dir.join(path).canonical()
                    {
                        next.push(found);
                    }
                }
            }
        }
        crates.push(dir);
    }
    crates
}

pub fn record_app(app_dir: &Path, binary: &Path) -> Result<()> {
    let place = Place::app(app_dir, &app_dir.join("target"));
    let inputs = Inputs::of(app_dir, &[])?;
    let artifacts = BTreeMap::from([(RELEASE.to_string(), digest(binary)?)]);
    place.forget(&inputs, Vec::new(), artifacts).map(drop)
}

/// Records the library in place as built from the sources as they are now, for a caller that
/// compiled it itself: a mutation trial, or a test that uses a stand-in for the library.
pub fn record(crate_dir: &Path) -> Result<()> {
    let manifest = Manifest::load(crate_dir)?;
    let library = harness::replay_artifact(crate_dir, &manifest).context("no library to record")?;
    let inputs = Inputs::of(crate_dir, &[])?;
    save(
        crate_dir,
        &Seal {
            schema: state::schema("built-from"),
            sources_sha256: inputs.sources_sha256,
            lockfile_sha256: inputs.lockfile_sha256,
            compiled: Vec::new(),
            tests_sha256: None,
            target: PathBuf::new(),
            forgotten_at: seconds(SystemTime::now()),
            library_sha256: Some(digest(&library)?),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_crates_reads_cargo_toml_with_utf8_bom() {
        let scratch = crate::harness::Scratch(crate::app::temp_dir("built-from-bom").unwrap());
        let root = scratch.path().join("app");
        let dep = scratch.path().join("dep");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&dep).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "\u{feff}[package]\nname = \"app\"\nversion = \"0.1.0\"\n[dependencies]\ndep = { path = \"../dep\" }\n",
        )
        .unwrap();
        std::fs::write(
            dep.join("Cargo.toml"),
            "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let found = path_crates(vec![root.canonical().unwrap()]);
        assert!(found.contains(&dep.canonical().unwrap()), "{found:?}");
    }
}

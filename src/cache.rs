//! One cargo target folder for every port and bridge, so dependencies compile once.
//!
//! The folder is `CARGO_TARGET_DIR` when set, else `blood-anything/target` in the user's cache
//! folder. Cargo files a crate's build under its package name and its library under the library
//! name alone, so two crates with one of those names would overwrite each other's artifact there.
//! Each name therefore belongs to one crate folder (`owners.json`, written under a file lock);
//! another crate with that name, or a crate with a path dependency inside its own folder, builds
//! into its own `target/` as before. Built libraries are copied to the crate's own
//! `target/release`, where every loader reads them. Front doors keep their own `target/`.

use crate::walk::Canonical as _;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;

const OWNERS: &str = "owners.json";
const LOCK: &str = "owners.lock";

/// The shared target folder in effect.
pub fn shared_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("CARGO_TARGET_DIR").filter(|d| !d.is_empty()) {
        let dir = PathBuf::from(dir);
        return std::path::absolute(&dir).unwrap_or(dir);
    }
    user_cache().join("blood-anything").join("target")
}

fn non_empty_dir(val: Option<std::ffi::OsString>) -> Option<PathBuf> {
    val.filter(|d| !d.is_empty()).map(PathBuf::from)
}

fn resolve_user_cache(
    local_app_data: Option<std::ffi::OsString>,
    xdg_cache_home: Option<std::ffi::OsString>,
    home_env: Option<std::ffi::OsString>,
    user_profile: Option<std::ffi::OsString>,
) -> PathBuf {
    let home = || {
        non_empty_dir(home_env)
            .or_else(|| non_empty_dir(user_profile))
            .unwrap_or_else(std::env::temp_dir)
    };
    if cfg!(windows) {
        return non_empty_dir(local_app_data).unwrap_or_else(home);
    }
    if cfg!(target_os = "macos") {
        return home().join("Library").join("Caches");
    }
    non_empty_dir(xdg_cache_home).unwrap_or_else(|| home().join(".cache"))
}

pub(crate) fn user_cache() -> PathBuf {
    resolve_user_cache(
        std::env::var_os("LOCALAPPDATA"),
        std::env::var_os("XDG_CACHE_HOME"),
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
    )
}

/// Where cargo builds this crate: the shared folder, or the crate's own `target/` when another
/// crate with the same package name owns that name there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub dir: PathBuf,
    pub shared: bool,
}

pub fn target_for(crate_dir: &Path) -> Result<Target> {
    target_in(&shared_dir(), crate_dir)
}

pub fn target_in(shared: &Path, crate_dir: &Path) -> Result<Target> {
    let own = Target {
        dir: crate_dir.join("target"),
        shared: false,
    };
    let me = std::path::absolute(crate_dir)?;
    let me = me.canonical().unwrap_or(me);
    let Some(keys) = names(&me).filter(|n| !n.is_empty()) else {
        return Ok(own);
    };
    std::fs::create_dir_all(shared).with_context(|| format!("creating {}", shared.display()))?;
    let lock = lock(shared)?;
    let path = shared.join(OWNERS);
    let mut owners: BTreeMap<String, PathBuf> = match std::fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(owners) => owners,
            Err(e) => {
                // Bytes that do not read back are not the folder nobody owns yet: that reading
                // hands a name to a second crate, and its build lands on the first one's
                // artifacts. Until the list reads again no crate takes a name here, and the
                // file is left as it is, for whoever wrote it to look at.
                eprintln!(
                    "warning: {} does not read back ({e}), so {} builds in its own target: delete that file to start the list over",
                    path.display(),
                    me.display()
                );
                lock.unlock()?;
                return Ok(own);
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    owners.retain(|n, dir| {
        names(dir).map_or_else(
            || dir.join("Cargo.toml").is_file(),
            |names| names.contains(n),
        )
    });
    let mine = keys.iter().all(|n| owners.get(n).is_none_or(|o| *o == me));
    if mine {
        if !owners.contains_key(&keys[0]) {
            forget_builds(shared, &keys[0]);
        }
        for n in keys {
            owners.insert(n, me.clone());
        }
    }
    let text = serde_json::to_string_pretty(&owners)? + "\n";
    write_owners(shared, text.as_bytes())?;
    lock.unlock()?;
    Ok(if mine {
        Target {
            dir: shared.to_path_buf(),
            shared: true,
        }
    } else {
        own
    })
}

/// Writes the list in one step, under the lock the reader holds too. A write that stops part way
/// (a full disk, a killed process) on the file itself would leave bytes that do not read back, and
/// the names with them; the list is written beside it and put in its place.
fn write_owners(shared: &Path, text: &[u8]) -> Result<()> {
    let path = shared.join(OWNERS);
    let tmp = shared.join(format!("{OWNERS}.{}.tmp", std::process::id()));
    let written = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, &path));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("writing {}", path.display()));
    }
    Ok(())
}

fn lock(shared: &Path) -> Result<std::fs::File> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(shared.join(LOCK))
        .with_context(|| format!("opening {}", shared.join(LOCK).display()))?;
    lock.lock()?;
    Ok(lock)
}

/// Drops what cargo built for `packages` in this folder, so it compiles them again.
pub(crate) fn forget(target: &Target, packages: &[String]) -> Result<()> {
    if !target.dir.is_dir() {
        return Ok(());
    }
    let lock = target.shared.then(|| lock(&target.dir)).transpose()?;
    for name in packages {
        forget_builds(&target.dir, name);
    }
    if let Some(lock) = lock {
        lock.unlock()?;
    }
    Ok(())
}

fn forget_builds(shared: &Path, name: &str) {
    if !cargo_name(name) {
        return;
    }
    // A symlink inside the target folder points at something that is not this cache; like
    // `clean`, the cleanup stays on real folders instead of following it.
    fn real_dir(path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
    }
    fn dirs(dir: &Path) -> Vec<PathBuf> {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .map(|e| e.path())
                    .collect()
            })
            .unwrap_or_default()
    }
    let hashed = |entry: &Path| {
        entry
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix(name)?.strip_prefix('-'))
            .is_some_and(|hash| !hash.is_empty() && hash.chars().all(|c| c.is_ascii_hexdigit()))
    };
    let profiles = dirs(shared)
        .into_iter()
        .flat_map(|p| std::iter::once(p.clone()).chain(dirs(&p)));
    for profile in profiles {
        for folder in [".fingerprint", "build"] {
            let dir = profile.join(folder);
            if !real_dir(&dir) {
                continue;
            }
            if folder == "build" {
                let old = dir.join(name);
                if real_dir(&old) {
                    let _ = std::fs::remove_dir_all(old);
                }
            }
            for entry in dirs(&dir).iter().filter(|e| hashed(e)) {
                let _ = std::fs::remove_dir_all(entry);
            }
        }
    }
}

/// The names this crate's build is filed under in the folder: the package name (fingerprints) and
/// the library name (`release/lib<lib>.*`). `None` when the manifest cannot be read or names no
/// package right now; no names when a path dependency inside the crate would share another
/// crate's build (cargo files it by its relative path).
fn names(crate_dir: &Path) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(crate_dir.join("Cargo.toml")).ok()?;
    let doc: toml_edit::DocumentMut = text.parse().ok()?;
    let package = doc.get("package")?.get("name")?.as_str()?.to_string();
    if has_inner_path_dependency(&doc, crate_dir) {
        return Some(Vec::new());
    }
    let lib = doc
        .get("lib")
        .and_then(|l| l.get("name"))
        .and_then(|n| n.as_str())
        .map_or_else(|| package.replace('-', "_"), str::to_string);
    if !cargo_name(&package) || !cargo_name(&lib) {
        return Some(Vec::new());
    }
    let mut names = vec![package];
    if lib != names[0] {
        names.push(lib);
    }
    Some(names)
}

fn cargo_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
}

fn has_inner_path_dependency(doc: &toml_edit::DocumentMut, crate_dir: &Path) -> bool {
    const KINDS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
    let targets = doc
        .get("target")
        .and_then(|t| t.as_table_like())
        .into_iter()
        .flat_map(|t| t.iter().map(|(_, cfg)| cfg));
    std::iter::once(doc.as_item())
        .chain(targets)
        .flat_map(|item| {
            KINDS
                .iter()
                .filter_map(|kind| item.get(kind)?.as_table_like())
        })
        .flat_map(|deps| deps.iter().map(|(_, dep)| dep))
        .filter_map(|dep| dep.get("path")?.as_str())
        .any(|path| {
            let dep = crate_dir.join(path);
            dep.canonical().unwrap_or(dep).starts_with(crate_dir)
        })
}

/// Copies the crate's built libraries (`lib<name>.so`, `.dylib`, `.a`, `<name>.dll`, ...) from
/// `release` into the crate's own `target/release`, the path every loader reads. Only the kinds
/// its `crate-type` builds are copied: another kind there is a former owner's. Returns that
/// folder.
pub fn publish(
    target: &Target,
    crate_dir: &Path,
    lib: &str,
    release: &Path,
    started: std::time::SystemTime,
) -> Result<PathBuf> {
    let own = crate_dir.join("target").join("release");
    if !target.shared {
        return Ok(own);
    }
    std::fs::create_dir_all(&own)?;
    let types = crate_types(crate_dir);
    let builds = |kinds: &[&str]| {
        types
            .as_ref()
            .is_none_or(|types| types.iter().any(|t| kinds.contains(&t.as_str())))
    };
    let mut names = Vec::new();
    if builds(&["cdylib", "dylib"]) {
        names.extend([
            format!("lib{lib}.so"),
            format!("lib{lib}.dylib"),
            format!("{lib}.dll"),
            format!("{lib}.dll.lib"),
        ]);
    }
    if builds(&["staticlib"]) {
        names.extend([format!("lib{lib}.a"), format!("{lib}.lib")]);
    }
    for name in names {
        let from = release.join(&name);
        if from.is_file() {
            crate::harness::install_dated(&from, &own.join(&name), crate_dir, started)?;
        }
    }
    Ok(own)
}

/// The crate's `[lib] crate-type`, `["lib"]` when unset; `None` when Cargo.toml cannot be read.
fn crate_types(crate_dir: &Path) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(crate_dir.join("Cargo.toml")).ok()?;
    let doc: toml_edit::DocumentMut = text.parse().ok()?;
    let Some(types) = doc.get("lib").and_then(|l| l.get("crate-type")) else {
        return Some(vec!["lib".into()]);
    };
    Some(
        types
            .as_array()?
            .iter()
            .filter_map(|t| t.as_str().map(str::to_string))
            .collect(),
    )
}

#[derive(Debug, Serialize)]
pub struct Cleaned {
    pub dir: PathBuf,
    /// Bytes the folder held when `clean` read it, whatever happened next.
    pub bytes: u64,
    /// Entries were removed. The folder itself stays, with the owners file and its lock, so
    /// `exists` still holds.
    pub removed: bool,
    /// `CARGO_TARGET_DIR` named the folder: other cargo projects may build there too.
    pub from_env: bool,
    /// The folder was there before this run.
    pub exists: bool,
    /// `--dry-run` asked to measure only. Without it, `removed: false` and `exists: true` is the
    /// `CARGO_TARGET_DIR` refusal the text names, not a measurement.
    pub dry_run: bool,
    /// The command to override a cleanup refusal for a shared `CARGO_TARGET_DIR`.
    /// Dry runs only measure the cache and carry no next command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// Empties the shared target folder (or only measures it with `dry_run`), under the owners lock
/// and keeping the owners, so a build in progress keeps its name. A folder named by
/// `CARGO_TARGET_DIR` is emptied only with `force`, since other projects may use it.
pub fn clean(dry_run: bool, force: bool) -> Result<Cleaned> {
    let from_env = std::env::var_os("CARGO_TARGET_DIR").is_some_and(|d| !d.is_empty());
    clean_in(shared_dir(), from_env, dry_run, force)
}

pub(crate) fn clean_in(
    dir: PathBuf,
    from_env: bool,
    dry_run: bool,
    force: bool,
) -> Result<Cleaned> {
    // The cache path itself may be a symlink to another volume. Its children
    // still use symlink_metadata so a link inside the cache is never traversed.
    let bytes = dir
        .canonical()
        .map_or_else(|_| size(&dir), |root| size(&root));
    let exists = dir.exists();
    let removed = !dry_run && (!from_env || force) && exists;
    // Only an actual cleanup request can be refused because the cache is shared.
    let next = (!dry_run && exists && from_env && !force)
        .then(|| "blood-anything clean --force".to_string());
    if removed {
        let lock = lock(&dir)?;
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            if [LOCK, OWNERS]
                .map(std::ffi::OsStr::new)
                .contains(&entry.file_name().as_os_str())
            {
                continue;
            }
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            }
            .with_context(|| format!("removing {}", path.display()))?;
        }
        lock.unlock()?;
    }
    Ok(Cleaned {
        dir,
        bytes,
        removed,
        from_env,
        exists,
        dry_run,
        next,
    })
}

fn size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .map(|entries| entries.flatten().map(|e| size(&e.path())).sum())
        .unwrap_or(0)
}

pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    // One decimal of the unit below reads `1024.0` from `1023.95` up, so a value that rounds to it
    // belongs in the next unit: `human(1_048_575)` is `1.0 MB`, not `1024.0 KB`.
    while (unit == 0 && value >= 1023.5) || (unit > 0 && value >= 1023.95) {
        if unit == UNITS.len() - 1 {
            break;
        }
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "blood-anything-cache-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonical().unwrap()
    }

    fn krate(dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
        )
        .unwrap();
    }

    #[test]
    fn a_package_name_that_leaves_the_target_folder_deletes_nothing() {
        let root = scratch("escape");
        let shared = root.join("shared");
        std::fs::create_dir_all(shared.join("release").join("build")).unwrap();
        let victim = root.join("victim");
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::write(victim.join("keep.txt"), "keep").unwrap();
        let evil = root.join("evil");
        krate(&evil, "../../../victim");

        let target = target_in(&shared, &evil).unwrap();
        assert_eq!(target.dir, evil.join("target"));
        assert!(!target.shared);
        assert!(
            victim.join("keep.txt").is_file(),
            "the folder outside the cache was deleted"
        );

        let lib = root.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(
            lib.join("Cargo.toml"),
            "[package]\nname = \"plain\"\nversion = \"0.1.0\"\n\n[lib]\nname = \"../../../victim\"\n",
        )
        .unwrap();
        assert!(!target_in(&shared, &lib).unwrap().shared);
        assert!(victim.join("keep.txt").is_file());
        forget_builds(&shared, "../../../victim");
        assert!(victim.join("keep.txt").is_file());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_package_name_builds_in_the_shared_folder_for_one_crate_only() {
        let root = scratch("owners");
        let shared = root.join("shared");
        let (a, b, c) = (root.join("a"), root.join("b"), root.join("c"));
        krate(&a, "fuzzy-blood");
        krate(&b, "fuzzy-blood");
        krate(&c, "slug-blood");

        let first = target_in(&shared, &a).unwrap();
        assert_eq!(
            (first.dir.as_path(), first.shared),
            (shared.as_path(), true)
        );
        assert_eq!(target_in(&shared, &a).unwrap(), first);
        let copy = target_in(&shared, &b).unwrap();
        assert_eq!((copy.dir, copy.shared), (b.join("target"), false));
        assert!(target_in(&shared, &c).unwrap().shared);

        std::fs::remove_dir_all(&a).unwrap();
        assert!(
            target_in(&shared, &b).unwrap().shared,
            "a's name is free again"
        );
        let owners = std::fs::read_to_string(shared.join(OWNERS)).unwrap();
        assert!(
            !owners.contains(&a.to_string_lossy().into_owned()),
            "{owners}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_crate_taking_over_a_name_never_reuses_the_last_owners_build() {
        let root = scratch("takeover");
        let shared = root.join("shared");
        let (a, b) = (root.join("a"), root.join("b"));
        krate(&a, "fuzzy-blood");
        krate(&b, "fuzzy-blood");
        assert!(target_in(&shared, &a).unwrap().shared);

        let old = [
            "release/build/fuzzy-blood/babdbbd54a0ea4bc/fingerprint",
            "release/.fingerprint/fuzzy-blood-0123abcd",
            "release/build/fuzzy-blood-0123abcd/out",
            "wasm32-unknown-unknown/release/build/fuzzy-blood/9f/out",
        ];
        let kept = [
            "release/build/slug-blood/77/fingerprint",
            "release/.fingerprint/fuzzy-blood-extra-0123abcd",
            "release/.fingerprint/fuzzy-0123abcd",
            "release/deps",
        ];
        for path in old.iter().chain(&kept) {
            std::fs::create_dir_all(shared.join(path)).unwrap();
        }
        assert!(target_in(&shared, &a).unwrap().shared);
        assert!(
            shared.join(old[0]).is_dir(),
            "the owner keeps its own build"
        );

        std::fs::remove_dir_all(&a).unwrap();
        assert!(target_in(&shared, &b).unwrap().shared);
        for path in old {
            assert!(!shared.join(path).exists(), "{path} was a's build");
        }
        for path in kept {
            assert!(shared.join(path).is_dir(), "{path} is not fuzzy-blood");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn crates_with_one_library_name_never_share_the_folder() {
        let root = scratch("lib-names");
        let shared = root.join("shared");
        let (a, b, c) = (root.join("a"), root.join("b"), root.join("c"));
        krate(&a, "foo-blood");
        krate(&b, "foo_blood");
        std::fs::create_dir_all(&c).unwrap();
        std::fs::write(
            c.join("Cargo.toml"),
            "[package]\nname = \"bar-blood\"\n\n[lib]\nname = \"foo_blood\"\n",
        )
        .unwrap();

        assert!(target_in(&shared, &a).unwrap().shared);
        assert!(!target_in(&shared, &b).unwrap().shared);
        assert!(!target_in(&shared, &c).unwrap().shared);
        assert!(target_in(&shared, &a).unwrap().shared);

        std::fs::remove_dir_all(&a).unwrap();
        assert!(
            target_in(&shared, &b).unwrap().shared,
            "foo_blood is free again"
        );
        assert!(!target_in(&shared, &c).unwrap().shared);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_path_dependency_inside_the_crate_keeps_it_out_of_the_shared_folder() {
        let root = scratch("inner-deps");
        let shared = root.join("shared");
        let write = |name: &str, deps: &str| {
            let dir = root.join(name);
            krate(&dir.join("helper"), "helper");
            krate(&root.join("helper"), "helper");
            std::fs::write(
                dir.join("Cargo.toml"),
                format!("[package]\nname = \"{name}\"\n\n{deps}"),
            )
            .unwrap();
            dir
        };
        let inner = write(
            "a-blood",
            "[dependencies]\nhelper = { path = \"helper\" }\n",
        );
        let inner_dev = write(
            "b-blood",
            "[target.'cfg(unix)'.dev-dependencies.helper]\npath = \"./helper\"\n",
        );
        let outer = write(
            "c-blood",
            "[dependencies]\nhelper = { path = \"../helper\" }\n",
        );

        let t = target_in(&shared, &inner).unwrap();
        assert_eq!((t.dir, t.shared), (inner.join("target"), false));
        assert!(!target_in(&shared, &inner_dev).unwrap().shared);
        assert!(target_in(&shared, &outer).unwrap().shared);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_owner_whose_manifest_is_being_rewritten_keeps_its_name() {
        let root = scratch("glitch");
        let shared = root.join("shared");
        let (a, b) = (root.join("a"), root.join("b"));
        krate(&a, "fuzzy-blood");
        krate(&b, "fuzzy-blood");
        assert!(target_in(&shared, &a).unwrap().shared);

        let manifest = std::fs::read_to_string(a.join("Cargo.toml")).unwrap();
        std::fs::write(a.join("Cargo.toml"), "").unwrap();
        assert!(!target_in(&shared, &b).unwrap().shared);
        std::fs::write(a.join("Cargo.toml"), manifest).unwrap();
        assert!(target_in(&shared, &a).unwrap().shared);

        std::fs::remove_file(a.join("Cargo.toml")).unwrap();
        assert!(target_in(&shared, &b).unwrap().shared, "a is no crate now");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn clean_keeps_the_owners_so_a_build_in_progress_keeps_its_name() {
        let root = scratch("clean-owners");
        let shared = root.join("shared");
        let (a, b) = (root.join("a"), root.join("b"));
        krate(&a, "fuzzy-blood");
        krate(&b, "fuzzy-blood");
        assert!(target_in(&shared, &a).unwrap().shared);
        std::fs::create_dir_all(shared.join("release/.fingerprint/fuzzy-blood-0123abcd")).unwrap();
        std::fs::write(shared.join("CACHEDIR.TAG"), "x").unwrap();

        let c = clean_in(shared.clone(), false, false, false).unwrap();
        assert!(c.removed);
        let mut left: Vec<String> = std::fs::read_dir(&shared)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left, [OWNERS, LOCK]);
        assert!(!target_in(&shared, &b).unwrap().shared);
        assert!(target_in(&shared, &a).unwrap().shared);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_crate_without_a_manifest_keeps_its_own_target() {
        let root = scratch("no-manifest");
        let t = target_in(&root.join("shared"), &root.join("x")).unwrap();
        assert_eq!((t.dir, t.shared), (root.join("x/target"), false));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn publish_copies_the_libraries_to_the_crates_own_folder() {
        let root = scratch("publish");
        let release = root.join("shared/release");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::write(release.join("libfuzzy_blood.a"), "a").unwrap();
        std::fs::write(release.join("libfuzzy_blood.dylib"), "d").unwrap();
        std::fs::write(release.join("libother.dylib"), "o").unwrap();
        let crate_dir = root.join("crate");
        let target = Target {
            dir: root.join("shared"),
            shared: true,
        };
        let own = publish(
            &target,
            &crate_dir,
            "fuzzy_blood",
            &release,
            std::time::SystemTime::now(),
        )
        .unwrap();
        assert_eq!(own, crate_dir.join("target/release"));
        assert_eq!(
            std::fs::read_to_string(own.join("libfuzzy_blood.dylib")).unwrap(),
            "d"
        );
        assert!(own.join("libfuzzy_blood.a").is_file());
        assert!(!own.join("libother.dylib").exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_published_library_is_dated_when_its_build_started() {
        let root = scratch("publish-dated");
        let release = root.join("shared/release");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::write(release.join("libdated_rs.so"), "so").unwrap();
        let crate_dir = root.join("crate");
        std::fs::create_dir_all(&crate_dir).unwrap();
        let target = Target {
            dir: root.join("shared"),
            shared: true,
        };
        let started = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let own = publish(&target, &crate_dir, "dated_rs", &release, started).unwrap();
        let modified = std::fs::metadata(own.join("libdated_rs.so"))
            .unwrap()
            .modified()
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
        assert!(
            modified < started + std::time::Duration::from_secs(60),
            "{modified:?} is not when the build started ({started:?})"
        );
    }

    #[test]
    fn publish_leaves_a_former_owners_library_kinds_behind() {
        let root = scratch("publish-kinds");
        let release = root.join("shared/release");
        std::fs::create_dir_all(&release).unwrap();
        for name in [
            "libfx_blood.a",
            "fx_blood.lib",
            "libfx_blood.dylib",
            "libfx_blood.so",
            "fx_blood.dll",
        ] {
            std::fs::write(release.join(name), name).unwrap();
        }
        let target = Target {
            dir: root.join("shared"),
            shared: true,
        };
        let published = |name: &str, types: &str| {
            let dir = root.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("Cargo.toml"),
                format!("[package]\nname = \"fx-blood\"\n\n[lib]\ncrate-type = {types}\n"),
            )
            .unwrap();
            let own = publish(
                &target,
                &dir,
                "fx_blood",
                &release,
                std::time::SystemTime::now(),
            )
            .unwrap();
            let mut got: Vec<String> = std::fs::read_dir(own)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            got.sort();
            got
        };
        assert_eq!(
            published("dylib", "[\"cdylib\"]"),
            ["fx_blood.dll", "libfx_blood.dylib", "libfx_blood.so"]
        );
        assert_eq!(
            published("static", "[\"staticlib\", \"rlib\"]"),
            ["fx_blood.lib", "libfx_blood.a"]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sizes_read_as_people_write_them() {
        assert_eq!(human(512), "512 B");
        assert_eq!(human(1536), "1.5 KB");
        assert_eq!(human(3 * 1024 * 1024 * 1024), "3.0 GB");
        // A value whose one-decimal form would read `1024.0` belongs in the next unit.
        assert_eq!(human(1_048_575), "1.0 MB");
        assert_eq!(human(1_073_741_823), "1.0 GB");
        assert_eq!(human(1_048_000), "1023.4 KB");
        assert_eq!(human(1023), "1023 B");
        assert_eq!(human(1024), "1.0 KB");
    }

    #[cfg(unix)]
    #[test]
    fn clean_measures_a_linked_cache_without_following_its_child_links() {
        let root = scratch("clean-linked");
        let actual = root.join("actual");
        let link = root.join("cache");
        let outside = root.join("outside");
        std::fs::create_dir_all(&actual).unwrap();
        std::fs::write(actual.join("payload"), vec![0; 2048]).unwrap();
        std::fs::write(&outside, vec![0; 4096]).unwrap();
        std::os::unix::fs::symlink(&actual, &link).unwrap();
        let child = actual.join("child");
        std::os::unix::fs::symlink(&outside, &child).unwrap();
        let link_bytes = std::fs::symlink_metadata(child).unwrap().len();

        let c = clean_in(link, true, true, false).unwrap();
        assert_eq!(c.bytes, 2048 + link_bytes);
        assert!(!c.removed);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn sizes_promote_through_the_largest_supported_byte_count() {
        assert_eq!(human((1 << 40) - 1), "1.0 TB");
        assert_eq!(human(1 << 50), "1.0 PB");
        assert_eq!(human(u64::MAX), "16.0 EB");
    }

    #[test]
    fn clean_missing_folder_reports_not_exists_and_not_removed() {
        let root = scratch("clean-missing");
        let missing = root.join("missing-dir");
        assert!(!missing.exists());

        // Without force
        let c = clean_in(missing.clone(), false, false, false).unwrap();
        assert!(!c.exists);
        assert!(!c.removed);
        assert_eq!(c.bytes, 0);

        // With force and from_env
        let c = clean_in(missing.clone(), true, false, true).unwrap();
        assert!(!c.exists);
        assert!(!c.removed);
        assert_eq!(c.bytes, 0);

        // Dry run
        let c = clean_in(missing.clone(), false, true, false).unwrap();
        assert!(!c.exists);
        assert!(!c.removed);
        assert_eq!(c.bytes, 0);

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn clean_existing_folder_respects_dry_run_and_env_force() {
        let root = scratch("clean-existing");
        let target = root.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("file.txt"), "hello").unwrap();
        assert!(target.exists());

        // from_env without force: not removed
        let c = clean_in(target.clone(), true, false, false).unwrap();
        assert!(c.exists);
        assert!(!c.removed);
        assert!(c.from_env);
        assert!(target.exists());

        let c = clean_in(target.clone(), true, true, false).unwrap();
        assert!(c.dry_run);
        assert!(!c.removed);
        assert!(c.next.is_none());

        // dry_run with force: not removed, but exists
        let c = clean_in(target.clone(), true, true, true).unwrap();
        assert!(c.exists);
        assert!(!c.removed);
        assert!(target.exists());

        // normal clean: removed!
        let c = clean_in(target.clone(), false, false, false).unwrap();
        assert!(c.exists);
        assert!(c.removed);
        assert!(!target.join("file.txt").exists());

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_damaged_owners_list_never_hands_its_names_to_a_second_crate() {
        let root = scratch("damaged-list");
        let shared = root.join("shared");
        let (a, b) = (root.join("a"), root.join("b"));
        krate(&a, "fuzzy-blood");
        krate(&b, "fuzzy-blood");
        assert!(target_in(&shared, &a).unwrap().shared);

        // What a write that stopped part way (a full disk, a killed process) or a hand edit
        // leaves: the list, cut short.
        let list = std::fs::read_to_string(shared.join(OWNERS)).unwrap();
        let cut = (0..=list.len() / 2)
            .rev()
            .find(|&at| list.is_char_boundary(at))
            .unwrap();
        let damaged = &list[..cut];
        std::fs::write(shared.join(OWNERS), damaged).unwrap();

        let second = target_in(&shared, &b).unwrap();
        assert!(
            !second.shared,
            "`fuzzy-blood` would build in the folder a builds in ({})",
            second.dir.display()
        );
        assert_eq!(
            std::fs::read_to_string(shared.join(OWNERS)).unwrap(),
            damaged,
            "the damaged list is left for whoever wrote it to look at"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_deleted_owners_list_starts_over() {
        let root = scratch("deleted-list");
        let shared = root.join("shared");
        let (a, b) = (root.join("a"), root.join("b"));
        krate(&a, "fuzzy-blood");
        krate(&b, "fuzzy-blood");
        assert!(target_in(&shared, &a).unwrap().shared);

        std::fs::remove_file(shared.join(OWNERS)).unwrap();
        assert!(
            target_in(&shared, &b).unwrap().shared,
            "a deleted list is the folder to share again, as the warning says"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn forgetting_an_old_build_does_not_follow_a_symlink_out_of_the_cache() {
        let root = scratch("symlink-builds");
        let shared = root.join("shared");
        let here = root.join("a");
        let outside = root.join("outside");
        krate(&here, "fuzzy-blood");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::create_dir_all(outside.join("build/fuzzy-blood")).unwrap();
        std::fs::write(outside.join("build/fuzzy-blood/marker"), "kept").unwrap();
        std::os::unix::fs::symlink(&outside, shared.join("release")).unwrap();

        assert!(target_in(&shared, &here).unwrap().shared);
        let survived = outside.join("build/fuzzy-blood/marker").exists();
        std::fs::remove_dir_all(root).unwrap();
        assert!(
            survived,
            "the new owner's cleanup deleted a folder outside the cache"
        );
    }

    #[test]
    fn user_cache_ignores_empty_env_vars() {
        let dir = resolve_user_cache(
            Some("".into()),
            Some("".into()),
            Some("".into()),
            Some("/tmp/profile".into()),
        );
        assert!(dir.starts_with("/tmp/profile"), "{}", dir.display());
    }
}

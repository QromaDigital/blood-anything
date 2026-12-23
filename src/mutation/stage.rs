//! Each build starts from its own copy of the bridge, fixtures and sources.
//! Only the private Cargo target and copies of path dependencies are shared.
use crate::walk::Canonical as _;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, ensure};
use toml_edit::{DocumentMut, Item};

use crate::harness::Scratch;

/// Create a new private directory without removing or reusing a colliding path.
pub(crate) fn scratch(original: &Path) -> Result<Scratch> {
    // Parallel calls can observe the same clock tick in one process.
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let temp = std::env::temp_dir().canonical()?;
    ensure!(
        !temp.starts_with(original),
        "temporary directory lies inside the bridge"
    );
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let path = temp.join(format!(
        "blood-anything-mutate-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    #[cfg_attr(windows, allow(unused_mut))]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(&path)
        .context("creating private mutation directory")?;
    Ok(Scratch(path))
}

pub(crate) fn prepare(original: &Path, root: &Path) -> Result<PathBuf> {
    let source = root.join("source");
    let mut copier = Copier {
        root,
        seen: BTreeMap::new(),
        files: 0,
        bytes: 0,
    };
    copier.package(original, &source)?;
    Ok(source)
}

struct Copier<'a> {
    root: &'a Path,
    seen: BTreeMap<PathBuf, PathBuf>,
    files: usize,
    bytes: u64,
}

// Path dependencies are staged as sibling packages. The original workspace
// above a package is absent, so Cargo cannot resolve fields inherited from it.
fn needs_parent_workspace(doc: &DocumentMut) -> bool {
    fn inherited(section: &str, item: &Item) -> bool {
        item.as_table_like().is_some_and(|table| {
            table.get("workspace").and_then(Item::as_bool) == Some(true)
                || table.iter().any(|(key, value)| {
                    !(section == "package" && key == "metadata") && inherited(key, value)
                })
        })
    }
    doc.get("package")
        .and_then(|p| p.get("workspace"))
        .is_some_and(Item::is_str)
        || (!doc.contains_key("workspace") && inherited("", doc.as_item()))
}

impl Copier<'_> {
    fn package(&mut self, from: &Path, to: &Path) -> Result<()> {
        ensure!(self.seen.len() < 64, "too many local crates to stage");
        ensure!(
            !self.root.starts_with(from),
            "a path dependency contains the mutation workspace"
        );
        self.seen.insert(from.to_owned(), to.to_owned());
        self.copy(from, to, 0)?;
        let path = to.join("Cargo.toml");
        let text = fs::read_to_string(&path).context("reading copied Cargo.toml")?;
        let mut doc: DocumentMut = text.parse().context("parsing copied Cargo.toml")?;
        ensure!(
            !needs_parent_workspace(&doc),
            "cannot stage {} for mutation testing because it requires its parent workspace. Use a standalone manifest with explicit package fields, dependencies and lints",
            from.join("Cargo.toml").display()
        );
        // Source files move with each trial. Keep their paths package-relative
        // even when the original points at its own files by absolute path.
        for (section, key) in [("lib", "path"), ("package", "build")] {
            if let Some(field) = doc.get_mut(section).and_then(|t| t.get_mut(key))
                && let Some(path) = field.as_str()
            {
                let file = from
                    .join(path)
                    .canonical()
                    .context("resolving Cargo source path")?;
                let relative = file
                    .strip_prefix(from)
                    .context("Cargo source paths must stay in their crate")?;
                *field =
                    toml_edit::value(relative.to_str().context("non-UTF-8 Cargo source path")?);
            }
        }
        self.sections(doc.as_item_mut(), from)?;
        if let Some(targets) = doc.get_mut("target").and_then(Item::as_table_like_mut) {
            for (_, target) in targets.iter_mut() {
                self.sections(target, from)?;
            }
        }
        if let Some(deps) = doc
            .get_mut("workspace")
            .and_then(|w| w.get_mut("dependencies"))
        {
            self.dependencies(deps, from)?;
        }
        if let Some(patches) = doc.get_mut("patch").and_then(Item::as_table_like_mut) {
            for (_, overrides) in patches.iter_mut() {
                self.dependencies(overrides, from)?;
            }
        }
        if let Some(replacements) = doc.get_mut("replace") {
            self.dependencies(replacements, from)?;
        }
        let rebased = doc.to_string();
        if text != rebased {
            fs::remove_file(&path)?;
            fs::write(path, rebased)?;
        }
        Ok(())
    }

    // Restrict the walk to Cargo's own dependency tables. Tool metadata
    // may contain arbitrary `path` values, even nested under `dependencies`.
    fn sections(&mut self, item: &mut Item, from: &Path) -> Result<()> {
        for section in [
            "dependencies",
            "build-dependencies",
            "dev-dependencies",
            "build_dependencies",
            "dev_dependencies",
        ] {
            if let Some(deps) = item.get_mut(section) {
                self.dependencies(deps, from)?;
            }
        }
        Ok(())
    }

    fn dependencies(&mut self, item: &mut Item, from: &Path) -> Result<()> {
        let Some(table) = item.as_table_like_mut() else {
            return Ok(());
        };
        for (_, dep) in table.iter_mut() {
            if let Some(field) = dep.get_mut("path")
                && let Some(path) = field.as_str()
            {
                let dependency = from
                    .join(path)
                    .canonical()
                    .context("resolving local Cargo dependency")?;
                if !self.seen.contains_key(&dependency) {
                    let dest = self.root.join(format!("dep-{}", self.seen.len()));
                    self.package(&dependency, &dest)?;
                }
                let dest = self.seen[&dependency]
                    .to_str()
                    .context("non-UTF-8 temporary path")?;
                *field = toml_edit::value(dest);
            }
        }
        Ok(())
    }

    fn copy(&mut self, from: &Path, to: &Path, depth: usize) -> Result<()> {
        ensure!(depth <= 64, "mutation input folders are nested too deeply");
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let name = entry.file_name();
            let path = entry.path();
            let kind = entry.file_type()?;
            if matches!(
                name.to_str(),
                Some(".git" | ".blood-anything" | "node_modules")
            ) || (depth == 0
                && (name == "target" || path.extension().is_some_and(|e| e == "node")))
            {
                continue;
            }
            let dest = to.join(name);
            if kind.is_dir() {
                self.copy(&path, &dest, depth + 1)?;
            } else {
                ensure!(
                    kind.is_file(),
                    "mutation inputs must be regular files. Check for symlinks or special files"
                );
                self.files += 1;
                self.bytes = self.bytes.saturating_add(entry.metadata()?.len());
                ensure!(
                    self.files <= 20_000 && self.bytes <= 256 * 1024 * 1024,
                    "mutation workspace exceeds 20,000 files or 256 MiB"
                );
                fs::copy(path, dest)?;
            }
        }
        Ok(())
    }
}

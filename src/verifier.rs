//! Which blood-anything, toolchain and settings made a saved result.
//!
//! [`id`] is a SHA-256 over the running program, `rustc -vV`, `cargo -V`, the Cargo settings in
//! effect and the runtime that runs the original. A receipt made under another id is stale: an
//! older release may have checked less, and another compiler or flag makes another library. Only
//! the hash is kept, since flags and Cargo config files can hold tokens. When a part cannot be
//! read there is no id, and a receipt without one is never current.

#[cfg(test)]
use crate::walk::Canonical as _;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use sha2::{Digest, Sha256};

use crate::bridge::Manifest;

const VARS: [&str; 7] = [
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "RUSTC",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "RUSTC_BOOTSTRAP",
    "CARGO_INCREMENTAL",
];
const PREFIXES: [&str; 3] = ["CARGO_PROFILE_", "CARGO_BUILD_", "CARGO_TARGET_"];
const PLACES: [&str; 4] = [
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET_DIR",
    "CARGO_BUILD_BUILD_DIR",
    "CARGO_BUILD_JOBS",
];
const MAX_CONFIG_FILES: usize = 64;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Parts {
    program: String,
    rustc: String,
    cargo: String,
    variables: BTreeMap<String, OsString>,
    configs: Vec<Vec<u8>>,
    toolchain_file: Option<Vec<u8>>,
    runtime: String,
}

impl Parts {
    fn id(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(b"blood-anything/verifier@1\0");
        let mut field = |tag: &str, bytes: &[u8]| {
            hash.update(tag.as_bytes());
            hash.update([0]);
            hash.update((bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
        };
        field("program", self.program.as_bytes());
        field("rustc", self.rustc.as_bytes());
        field("cargo", self.cargo.as_bytes());
        for (name, value) in &self.variables {
            field("variable", name.as_bytes());
            field("value", value.as_encoded_bytes());
        }
        for config in &self.configs {
            field("config", config);
        }
        if let Some(text) = &self.toolchain_file {
            field("toolchain-file", text);
        }
        field("runtime", self.runtime.as_bytes());
        hex(&hash.finalize())
    }
}

/// The id for a result about the crate in `crate_dir`, `None` when a part of it cannot be read.
/// Cargo takes its settings and toolchain from the folder the command runs in, so this does too.
pub(crate) fn id(crate_dir: &Path) -> Option<String> {
    id_for(Manifest::load(crate_dir).ok()?.language)
}

pub(crate) fn id_for(language: crate::lang::Lang) -> Option<String> {
    let cwd = std::env::current_dir().ok()?;
    let rustc = std::env::var_os("RUSTC")
        .filter(|program| !program.is_empty())
        .unwrap_or_else(|| "rustc".into());
    let (program, rustc, cargo, runtime) = std::thread::scope(|scope| {
        let program = scope.spawn(program);
        let rustc = scope.spawn(|| answer(&rustc, "-vV"));
        let cargo = scope.spawn(|| answer("cargo".as_ref(), "-V"));
        let runtime = crate::recording::runtime_identity(language);
        (program.join(), rustc.join(), cargo.join(), runtime)
    });
    let parts = Parts {
        program: program.ok()??,
        rustc: rustc.ok()??,
        cargo: cargo.ok()??,
        variables: variables(std::env::vars_os()),
        configs: configs(&cwd, cargo_home().as_deref())?,
        toolchain_file: toolchain_file(&cwd)?,
        runtime: runtime?.to_string(),
    };
    Some(parts.id())
}

fn answer(program: &std::ffi::OsStr, arg: &str) -> Option<String> {
    let out = crate::process::output(Command::new(program).arg(arg), crate::process::QUICK).ok()?;
    let text = out.stdout_text();
    (out.success() && !text.trim().is_empty()).then(|| text.trim().to_string())
}

fn program() -> Option<String> {
    static PROGRAM: OnceLock<Option<String>> = OnceLock::new();
    PROGRAM
        .get_or_init(|| {
            let mut hash = Sha256::new();
            crate::contract::hash_file(&std::env::current_exe().ok()?, &mut hash, None).ok()?;
            Some(format!(
                "{} {}",
                env!("CARGO_PKG_VERSION"),
                hex(&hash.finalize())
            ))
        })
        .clone()
}

/// The blood-anything executable that produced a recording. Its digest covers the generated
/// drivers embedded in the executable as well as the code that selects and runs them. Keep the
/// version separate so a later comparison can say which part changed without exposing a path.
pub(crate) fn producer_identity() -> Option<serde_json::Value> {
    let program = program()?;
    let (version, sha256) = program.split_once(' ')?;
    Some(serde_json::json!({
        "version": version,
        "sha256": sha256,
        "target": format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
    }))
}

fn variables(vars: impl Iterator<Item = (OsString, OsString)>) -> BTreeMap<String, OsString> {
    vars.filter_map(|(name, value)| Some((name.into_string().ok()?, value)))
        .filter(|(name, _)| {
            !PLACES.contains(&name.as_str())
                && (VARS.contains(&name.as_str()) || PREFIXES.iter().any(|p| name.starts_with(p)))
        })
        .collect()
}

fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            ["HOME", "USERPROFILE"]
                .iter()
                .find_map(|name| std::env::var_os(name).filter(|dir| !dir.is_empty()))
                .map(|home| PathBuf::from(home).join(".cargo"))
        })
}

fn read(path: &Path) -> Option<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Some(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
        Err(_) => None,
    }
}

/// The config files Cargo merges for a command run in `cwd`, nearest first, each followed by the
/// files it includes. In one folder `config` wins over `config.toml`, as in Cargo.
fn configs(cwd: &Path, home: Option<&Path>) -> Option<Vec<Vec<u8>>> {
    let mut folders: Vec<PathBuf> = cwd.ancestors().map(|dir| dir.join(".cargo")).collect();
    if let Some(home) = home.filter(|home| !folders.iter().any(|dir| dir == home)) {
        folders.push(home.to_path_buf());
    }
    let mut found = Vec::new();
    for dir in folders {
        for name in ["config", "config.toml"] {
            let path = dir.join(name);
            if let Some(bytes) = read(&path)? {
                with_included(&path, bytes, &mut found)?;
                break;
            }
        }
    }
    Some(found)
}

fn with_included(path: &Path, bytes: Vec<u8>, found: &mut Vec<Vec<u8>>) -> Option<()> {
    if found.len() >= MAX_CONFIG_FILES {
        return None;
    }
    let doc: toml_edit::DocumentMut = std::str::from_utf8(&bytes).ok()?.parse().ok()?;
    found.push(bytes);
    let Some(include) = doc.get("include") else {
        return Some(());
    };
    let entries: Vec<&toml_edit::Value> = match include.as_array() {
        Some(list) => list.iter().collect(),
        None => include.as_value().into_iter().collect(),
    };
    for entry in entries {
        let file = entry.as_str().or_else(|| {
            entry
                .as_inline_table()
                .and_then(|table| table.get("path")?.as_str())
        })?;
        let included = path.parent()?.join(file);
        match read(&included)? {
            Some(bytes) => with_included(&included, bytes, found)?,
            None => {
                if found.len() >= MAX_CONFIG_FILES {
                    return None;
                }
                found.push(Vec::new());
            }
        }
    }
    Some(())
}

/// The nearest toolchain file, as rustup looks for it.
fn toolchain_file(cwd: &Path) -> Option<Option<Vec<u8>>> {
    for dir in cwd.ancestors() {
        for name in ["rust-toolchain", "rust-toolchain.toml"] {
            if let Some(bytes) = read(&dir.join(name))? {
                return Some(Some(bytes));
            }
        }
    }
    Some(None)
}

pub(crate) fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn parts() -> Parts {
        Parts {
            program: "6.3.0 aa".into(),
            rustc: "rustc 1.97.0".into(),
            cargo: "cargo 1.97.0".into(),
            variables: BTreeMap::from([("RUSTFLAGS".to_string(), "-Copt-level=3".into())]),
            configs: vec![b"[build]\n".to_vec()],
            toolchain_file: Some(b"stable".to_vec()),
            runtime: r#"{"program":"node","version":"v24.15.0"}"#.into(),
        }
    }

    #[test]
    fn every_part_changes_the_id() {
        let Parts {
            program: _,
            rustc: _,
            cargo: _,
            variables: _,
            configs: _,
            toolchain_file: _,
            runtime: _,
        } = parts();
        type Change = (&'static str, fn(&mut Parts));
        let changes: [Change; 12] = [
            ("program", |p| p.program.push('x')),
            ("rustc", |p| p.rustc.push('x')),
            ("cargo", |p| p.cargo.push('x')),
            ("variable value", |p| {
                p.variables
                    .insert("RUSTFLAGS".into(), "-Cdebuginfo=1".into());
            }),
            ("variable removed", |p| p.variables.clear()),
            ("variable added", |p| {
                p.variables.insert("RUSTC_WRAPPER".into(), "".into());
            }),
            ("config text", |p| p.configs[0].push(b'x')),
            ("config added", |p| p.configs.push(Vec::new())),
            ("config removed", |p| p.configs.clear()),
            ("toolchain file", |p| p.toolchain_file = Some(Vec::new())),
            ("no toolchain file", |p| p.toolchain_file = None),
            ("runtime", |p| p.runtime.push('x')),
        ];
        let mut seen = std::collections::BTreeSet::from([parts().id()]);
        assert_eq!(parts().id(), parts().id());
        for (name, change) in changes {
            let mut other = parts();
            change(&mut other);
            assert!(seen.insert(other.id()), "{name} is not in the id");
        }
    }

    #[test]
    fn producer_identity_names_the_release_and_executable_digest() {
        let identity = producer_identity().unwrap();
        assert_eq!(identity["version"], env!("CARGO_PKG_VERSION"));
        let executable = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let expected = hex(&Sha256::digest(executable));
        assert_eq!(identity["sha256"], expected);
    }

    #[test]
    fn settings_count_and_places_do_not() {
        let found = variables(
            [
                ("RUSTFLAGS", "a"),
                ("CARGO_PROFILE_RELEASE_LTO", "b"),
                ("CARGO_BUILD_TARGET", "c"),
                ("CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER", "d"),
                ("CARGO_TARGET_DIR", "/one"),
                ("CARGO_BUILD_JOBS", "4"),
                ("CARGO_REGISTRY_TOKEN", "secret"),
                ("HOME", "/me"),
            ]
            .into_iter()
            .map(|(name, value)| (name.into(), value.into())),
        );
        assert_eq!(
            found.keys().map(String::as_str).collect::<Vec<_>>(),
            [
                "CARGO_BUILD_TARGET",
                "CARGO_PROFILE_RELEASE_LTO",
                "CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER",
                "RUSTFLAGS",
            ]
        );
    }

    #[test]
    fn config_files_are_found_from_the_folder_up_with_what_they_include() {
        let scratch = crate::harness::Scratch(crate::app::temp_dir("verifier-config").unwrap());
        let root = scratch.path().canonical().unwrap();
        let (home, inner) = (root.join("home"), root.join("repo/inner"));
        for dir in [
            home.clone(),
            inner.join(".cargo"),
            root.join("repo/.cargo/more"),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        let all = || configs(&inner, Some(&home)).unwrap();
        let none = all();
        fs::write(home.join("config.toml"), "[net]\n").unwrap();
        assert_eq!(all().len(), none.len() + 1);
        let outer = root.join("repo/.cargo/config.toml");
        fs::write(
            &outer,
            "include = [\"more/a.toml\", { path = \"gone.toml\" }]\n",
        )
        .unwrap();
        fs::write(root.join("repo/.cargo/more/a.toml"), "[build]\n").unwrap();
        let before = all();
        assert_eq!(before.len(), none.len() + 4);
        fs::write(
            root.join("repo/.cargo/more/a.toml"),
            "[build]\nrustflags = ['-Cpanic=abort']\n",
        )
        .unwrap();
        assert_ne!(all(), before, "an included file counts");
        fs::write(inner.join(".cargo/config"), "[term]\n").unwrap();
        assert_eq!(all()[0], b"[term]\n", "the nearest file comes first");
        fs::write(&outer, "include = 3\n").unwrap();
        assert!(configs(&inner, Some(&home)).is_none());
        fs::write(&outer, "not toml").unwrap();
        assert!(configs(&inner, Some(&home)).is_none());
    }

    #[test]
    fn a_missing_tool_gives_no_answer() {
        assert_eq!(
            answer("blood-anything-no-such-program".as_ref(), "-V"),
            None
        );
    }

    #[test]
    fn missing_includes_still_respect_the_config_file_limit() {
        let scratch = crate::harness::Scratch(crate::app::temp_dir("verifier-limit").unwrap());
        let root = scratch.path().canonical().unwrap();
        let cargo = root.join(".cargo");
        fs::create_dir_all(&cargo).unwrap();
        let mut includes: Vec<String> = (0..MAX_CONFIG_FILES)
            .map(|i| format!("\"missing-{i}.toml\""))
            .collect();
        includes.push("\"extra.toml\"".into());
        fs::write(
            cargo.join("config.toml"),
            format!("include = [{}]\n", includes.join(", ")),
        )
        .unwrap();
        fs::write(cargo.join("extra.toml"), "[build]\n").unwrap();
        assert!(configs(&root, None).is_none());
    }
}

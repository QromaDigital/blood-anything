//! A library counts as built from the crate's sources by their content. Cargo and the age check
//! compare dates, and a file moved into place keeps its old one.

use blood_anything::walk::Canonical as _;
mod common;

use std::path::{Path, PathBuf};
use std::process::Output;
use std::time::{Duration, SystemTime};

use serde_json::Value;

struct Fixture {
    _scratch: common::Scratch,
    unit: PathBuf,
    port: PathBuf,
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if ["target", ".blood-anything"]
            .iter()
            .any(|skip| name == *skip)
        {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &to.join(name));
        } else {
            std::fs::write(to.join(name), std::fs::read(entry.path()).unwrap()).unwrap();
        }
    }
}

fn edit(path: &Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains(from), "{} has no {from}", path.display());
    std::fs::write(path, text.replace(from, to)).unwrap();
}

fn fixture(name: &str) -> Option<Fixture> {
    common::python()?;
    // The C driver runs each case in a forked process, which Windows does not have.
    if cfg!(windows) || !common::have("cargo") {
        return None;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch = common::Scratch::unique(name);
    let repo = scratch.canonical().unwrap();
    let unit = repo.join("demo/fixtures/unit");
    copy(&root.join("demo/fixtures/c-checksum-blood"), &unit);
    copy(
        &root.join("tests/fixtures/c"),
        &repo.join("tests/fixtures/c"),
    );
    for file in ["Cargo.toml", "Cargo.lock", "blood-anything.json"] {
        edit(
            &unit.join(file),
            "\"checksum-blood\"",
            &format!("\"{name}\""),
        );
    }
    Some(Fixture {
        _scratch: scratch,
        port: unit.join("src/port.rs"),
        unit,
    })
}

fn put_with_an_old_date(path: &Path, text: &str) {
    let aside = path.with_extension("aside");
    std::fs::write(&aside, text).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&aside)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(365 * 86_400))
        .unwrap();
    std::fs::rename(aside, path).unwrap();
}

fn cli(command: &str, unit: &Path, args: &[&str]) -> Output {
    common::cli()
        .arg(command)
        .arg(unit)
        .args(args)
        .output()
        .unwrap()
}

fn expect(command: &str, unit: &Path, args: &[&str], status: i32) -> String {
    let out = cli(command, unit, args);
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(out.status.code(), Some(status), "{command}: {said}");
    said
}

fn gate_failures(unit: &Path) -> Vec<String> {
    let out = cli("gate", unit, &["--json"]);
    let gate: Value = serde_json::from_slice(&out.stdout).unwrap();
    serde_json::from_value(gate["failed"].clone()).unwrap()
}

#[test]
fn a_wrong_port_with_an_old_date_is_built_and_fails() {
    let Some(f) = fixture("built-from-port") else {
        return;
    };
    let good = std::fs::read_to_string(&f.port).unwrap();
    let wrong = good.replacen("        high\n", "        value\n", 1);
    assert_ne!(good, wrong);
    expect("build", &f.unit, &[], 0);
    expect("diff", &f.unit, &[], 0);

    put_with_an_old_date(&f.port, &wrong);
    let refused = expect("diff", &f.unit, &[], 2);
    assert!(
        refused.contains("blood-anything build"),
        "names the fix: {refused}"
    );
    let seen: Value = serde_json::from_str(&expect("confidence", &f.unit, &["--json"], 0)).unwrap();
    assert_eq!(seen["build"], "stale");
    assert!(gate_failures(&f.unit).contains(&"behavior".to_string()));
    expect("build", &f.unit, &[], 0);
    expect("diff", &f.unit, &[], 1);

    put_with_an_old_date(&f.port, &good);
    expect("diff", &f.unit, &[], 2);
    expect("build", &f.unit, &[], 0);
    expect("diff", &f.unit, &[], 0);
}

#[test]
fn a_wrong_test_with_an_old_date_reaches_cargo_test_in_gate() {
    let Some(f) = fixture("built-from-gate") else {
        return;
    };
    let good = std::fs::read_to_string(&f.port).unwrap();
    let test = |want: i32| {
        format!(
            "{good}\n#[cfg(test)]\nmod tests {{\n    #[test]\n    fn clamps() {{\n        \
             assert_eq!(super::clamp(9, 0, 5), {want});\n    }}\n}}\n"
        )
    };
    std::fs::write(&f.port, test(5)).unwrap();
    assert!(!gate_failures(&f.unit).contains(&"cargo test".to_string()));
    put_with_an_old_date(&f.port, &test(6));
    assert!(gate_failures(&f.unit).contains(&"cargo test".to_string()));
}

#[test]
fn a_path_dependency_with_an_old_date_is_built_too() {
    let Some(f) = fixture("built-from-dep") else {
        return;
    };
    let dep = f.unit.parent().unwrap().join("dep");
    std::fs::create_dir_all(dep.join("src")).unwrap();
    std::fs::write(
        dep.join("Cargo.toml"),
        "[package]\nname = \"built-from-dep-helper\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    let source = dep.join("src/lib.rs");
    let text = |n: &str| format!("pub fn offset() -> f64 {{\n    {n}\n}}\n");
    std::fs::write(&source, text("0.0")).unwrap();
    edit(
        &f.unit.join("Cargo.toml"),
        "[dependencies]\n",
        "[dependencies]\nbuilt-from-dep-helper = { path = \"../dep\" }\n",
    );
    edit(
        &f.port,
        "(a + b + c) / 3.0",
        "(a + b + c) / 3.0 + built_from_dep_helper::offset()",
    );
    expect("build", &f.unit, &[], 0);
    expect("diff", &f.unit, &[], 0);
    put_with_an_old_date(&source, &text("1.0"));
    expect("diff", &f.unit, &[], 2);
    expect("build", &f.unit, &[], 0);
    expect("diff", &f.unit, &[], 1);
}

#[test]
fn an_unchanged_crate_is_not_compiled_again() {
    let Some(f) = fixture("built-from-same") else {
        return;
    };
    expect("build", &f.unit, &[], 0);
    let seal = f.unit.join(".blood-anything/built-from.json");
    let first = std::fs::read(&seal).unwrap();
    let now = SystemTime::now();
    std::fs::File::options()
        .write(true)
        .open(&f.port)
        .unwrap()
        .set_modified(now - Duration::from_secs(7200))
        .unwrap();
    expect("diff", &f.unit, &[], 0);
    expect("build", &f.unit, &[], 0);
    assert_eq!(std::fs::read(&seal).unwrap(), first);
    expect("diff", &f.unit, &[], 0);
}

#[test]
fn a_library_without_a_record_or_from_elsewhere_is_refused() {
    let Some(f) = fixture("built-from-swap") else {
        return;
    };
    expect("build", &f.unit, &[], 0);
    let seal = f.unit.join(".blood-anything/built-from.json");
    let record = std::fs::read(&seal).unwrap();
    std::fs::remove_file(&seal).unwrap();
    let said = expect("diff", &f.unit, &[], 2);
    assert!(said.contains("no record of the sources"), "{said}");
    std::fs::write(&seal, "{").unwrap();
    let said = expect("diff", &f.unit, &[], 2);
    assert!(said.contains("no record of the sources"), "{said}");
    std::fs::write(&seal, &record).unwrap();
    expect("diff", &f.unit, &[], 0);

    let library = ["so", "dylib", "dll"]
        .iter()
        .flat_map(|ext| ["lib", ""].map(|pre| format!("{pre}built_from_swap.{ext}")))
        .map(|name| f.unit.join("target/release").join(name))
        .find(|path| path.is_file())
        .unwrap();
    let mut bytes = std::fs::read(&library).unwrap();
    bytes.push(0);
    let aside = library.with_extension("aside");
    std::fs::write(&aside, bytes).unwrap();
    std::fs::rename(aside, &library).unwrap();
    let said = expect("diff", &f.unit, &[], 2);
    assert!(said.contains("not the library the last build"), "{said}");
    expect("build", &f.unit, &[], 0);
    expect("diff", &f.unit, &[], 0);
}

#[test]
fn inputs_that_cannot_be_listed_build_but_are_not_replayed() {
    let Some(f) = fixture("built-from-scan") else {
        return;
    };
    let good = std::fs::read_to_string(&f.port).unwrap();
    std::fs::write(f.unit.join("src/note.txt"), "note").unwrap();
    std::fs::write(
        &f.port,
        format!(
            "{good}\nmacro_rules! note {{\n    () => {{\n        include_str!(\"note.txt\")\n    }};\n}}\n\npub const NOTE: &str = note!();\n"
        ),
    )
    .unwrap();
    expect("build", &f.unit, &[], 0);
    assert!(!f.unit.join(".blood-anything/built-from.json").exists());
    expect("diff", &f.unit, &[], 2);
    let said = expect("fuzz", &f.unit, &[], 2);
    assert!(said.contains("call site of a literal include"), "{said}");
}

#[test]
fn files_only_cargo_knows_about_are_bound_by_content_too() {
    let Some(f) = fixture("built-from-cargo") else {
        return;
    };
    let spaced = f.unit.join("more blood");
    std::fs::create_dir(&spaced).unwrap();
    let (module, declared) = (spaced.join("top.rs"), f.unit.join("offset.txt"));
    let text = |n: i32| format!("pub const TOP: i32 = {n};\n");
    std::fs::write(&module, text(0)).unwrap();
    std::fs::write(&declared, "0").unwrap();
    std::fs::write(
        f.unit.join("build.rs"),
        "fn main() {\n    println!(\"cargo:rerun-if-changed=offset.txt\");\n    \
         let text = std::fs::read_to_string(\"offset.txt\").unwrap();\n    \
         let out = std::env::var(\"OUT_DIR\").unwrap();\n    \
         let made = format!(\"pub const OFFSET: i32 = {text};\");\n    \
         std::fs::write(format!(\"{out}/offset.rs\"), made).unwrap();\n}\n",
    )
    .unwrap();
    edit(
        &f.port,
        "use std::ffi",
        "#[path = \"../more blood/top.rs\"]\nmod top;\nmod made {\n    \
         include!(concat!(env!(\"OUT_DIR\"), \"/offset.rs\"));\n}\n\nuse std::ffi",
    );
    edit(
        &f.port,
        "        high\n",
        "        high + top::TOP + made::OFFSET\n",
    );
    expect("build", &f.unit, &[], 0);
    expect("diff", &f.unit, &[], 0);
    let seal = f.unit.join(".blood-anything/built-from.json");
    let first = std::fs::read(&seal).unwrap();
    expect("build", &f.unit, &[], 0);
    assert_eq!(std::fs::read(&seal).unwrap(), first);

    for (file, wrong, good) in [
        (&module, text(1), text(0)),
        (&declared, "1".into(), "0".into()),
    ] {
        put_with_an_old_date(file, &wrong);
        expect("diff", &f.unit, &[], 2);
        expect("build", &f.unit, &[], 0);
        expect("diff", &f.unit, &[], 1);
        put_with_an_old_date(file, &good);
        expect("build", &f.unit, &[], 0);
        expect("diff", &f.unit, &[], 0);
    }
}

#[test]
fn a_test_file_with_an_old_date_reaches_cargo_test_in_gate() {
    let Some(f) = fixture("built-from-tests") else {
        return;
    };
    let file = f.unit.join("tests/sum.rs");
    std::fs::create_dir(file.parent().unwrap()).unwrap();
    let test = |sum: i32| format!("#[test]\nfn sum() {{\n    assert_eq!(1 + 1, {sum});\n}}\n");
    std::fs::write(&file, test(2)).unwrap();
    assert!(!gate_failures(&f.unit).contains(&"cargo test".to_string()));
    let seal = f.unit.join(".blood-anything/built-from.json");
    let first = std::fs::read(&seal).unwrap();
    gate_failures(&f.unit);
    assert_eq!(std::fs::read(&seal).unwrap(), first);
    put_with_an_old_date(&file, &test(3));
    expect("diff", &f.unit, &[], 0);
    assert!(gate_failures(&f.unit).contains(&"cargo test".to_string()));
}

#[test]
fn a_moved_build_folder_does_not_keep_a_stale_library() {
    let Some(f) = fixture("built-from-moved") else {
        return;
    };
    let expect = |command: &str, status: i32| {
        let out = common::cli()
            .env("CARGO_BUILD_BUILD_DIR", f.unit.join("made/elsewhere"))
            .arg(command)
            .arg(&f.unit)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(status), "{command}: {said}");
    };
    expect("build", 0);
    std::fs::remove_file(f.unit.join(".blood-anything/built-from.json")).unwrap();
    expect("diff", 2);
    expect("build", 0);
    expect("diff", 0);
    let good = std::fs::read_to_string(&f.port).unwrap();
    put_with_an_old_date(
        &f.port,
        &good.replacen("        high\n", "        value\n", 1),
    );
    expect("build", 0);
    expect("diff", 1);
}

#[cfg(unix)]
const SLOWER: &str = "#![allow(long_running_const_eval)]
const N: u64 = {
    let mut n = 0;
    while n < 20_000_000 {
        n += 1;
    }
    n
};

fn main() {
    println!(\"{N}\");
}
";

struct App {
    _scratch: common::Scratch,
    repo: PathBuf,
    unit: PathBuf,
}

const ANSWER: &str = "pub fn answer() -> &'static str {\n    \"hi\"\n}\n";

fn app(name: &str) -> Option<App> {
    if !common::have("node") || !common::have("cargo") {
        return None;
    }
    let scratch = common::Scratch::unique(name);
    let repo = scratch.canonical().unwrap();
    let manifest = |package: &str, rest: &str| {
        format!("[package]\nname = \"{package}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{rest}")
    };
    let unit = format!("{name}-unit");
    for (file, text) in [
        (
            "blood/app/blood-anything.json",
            format!(
                r#"{{"schema":"blood-anything/front-door@1","name":"tool","commands":[],"units":[{{"name":"u","crate":"{unit}","path":"../unit","commands":[],"switch":"BLOOD_ANYTHING_UNIT_U"}}]}}"#
            ),
        ),
        (
            "blood/app/Cargo.toml",
            manifest(
                name,
                &format!(
                    "\n[[bin]]\nname = \"{name}\"\npath = \"src/main.rs\"\n\n[dependencies]\nunit = {{ path = \"../unit\", package = \"{unit}\" }}\n\n[workspace]\n"
                ),
            ),
        ),
        (
            "blood/app/Cargo.lock",
            format!(
                "version = 4\n\n[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\ndependencies = [\n \"{unit}\",\n]\n\n[[package]]\nname = \"{unit}\"\nversion = \"0.1.0\"\n"
            ),
        ),
        (
            "blood/app/src/main.rs",
            "fn main() {\n    println!(\"{}\", unit::answer());\n}\n".into(),
        ),
        (
            "blood/app/src/original.rs",
            "const RUN: &[&str] = &[\"node\", \"node_modules/tool/bin/tool.js\"];\n".into(),
        ),
        ("blood/unit/Cargo.toml", manifest(&unit, "")),
        ("blood/unit/src/lib.rs", ANSWER.into()),
        (
            "node_modules/tool/package.json",
            r#"{"name":"tool","version":"1.2.3","license":"MIT"}"#.into(),
        ),
        (
            "node_modules/tool/bin/tool.js",
            "console.log('hi')\n".into(),
        ),
    ] {
        let path = repo.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let out = common::cli()
        .args(["app", "record"])
        .arg(&repo)
        .args(["--", "node", "node_modules/tool/bin/tool.js"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(App {
        _scratch: scratch,
        unit: repo.join("blood/unit/src/lib.rs"),
        repo,
    })
}

impl App {
    fn run(&self, args: &[&str], status: i32) -> String {
        let out = common::cli()
            .args(args)
            .current_dir(&self.repo)
            .output()
            .unwrap();
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.status.code(), Some(status), "{args:?}: {said}");
        said
    }

    fn file(&self, rel: &str) -> PathBuf {
        self.repo.join("blood/app/target").join(rel)
    }
}

#[test]
fn a_front_door_built_before_an_old_dated_port_is_compiled_again() {
    let name = "built-from-door";
    let Some(app) = app(name) else {
        return;
    };
    app.run(&["app", "drift", "."], 0);
    let exe = app.file(&format!("debug/{name}{}", std::env::consts::EXE_SUFFIX));
    let built = || exe.metadata().unwrap().modified().unwrap();
    let first = built();
    assert!(
        app.file("CACHEDIR.TAG").is_file(),
        "cargo marks the target folder as a cache only when it makes the folder itself"
    );
    app.run(&["app", "drift", "."], 0);
    assert_eq!(built(), first, "an unchanged app is not compiled again");

    put_with_an_old_date(&app.unit, &ANSWER.replace("hi", "wrong"));
    let said = app.run(&["app", "drift", "."], 1);
    assert!(!said.contains("No drift"), "{said}");
    put_with_an_old_date(&app.unit, ANSWER);
    app.run(&["app", "drift", "."], 0);
}

#[cfg(unix)]
#[test]
fn package_ships_only_a_binary_of_the_current_sources() {
    use std::os::unix::fs::PermissionsExt;
    let name = "built-from-ship";
    let Some(app) = app(name) else {
        return;
    };
    if blood_anything::package::host_key().is_none() {
        return;
    }
    let release = app.file(&format!("release/{name}"));
    std::fs::create_dir_all(release.parent().unwrap()).unwrap();
    let stand_in = "#!/bin/sh\necho hi\n";
    let put = || {
        std::fs::write(&release, stand_in).unwrap();
        std::fs::set_permissions(&release, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    let slower = app.repo.join("blood/app/src/bin/slower.rs");
    std::fs::create_dir_all(slower.parent().unwrap()).unwrap();
    std::fs::write(&slower, SLOWER).unwrap();
    let package = ["package", "blood/app", "-o", "out"];
    put();
    let said = app.run(&["package", "blood/app", "-o", "out", "--dry-run"], 0);
    assert!(
        said.contains("without --dry-run, package builds it again"),
        "{said}"
    );
    assert_eq!(std::fs::read(&release).unwrap(), stand_in.as_bytes());
    let said = app.run(&package, 0);
    assert!(said.contains("Verified: 1/1"), "{said}");
    assert_ne!(std::fs::read(&release).unwrap(), stand_in.as_bytes());

    let built = std::fs::read(&release).unwrap();
    let dated = release.metadata().unwrap().modified().unwrap();
    app.run(&package, 0);
    assert_eq!(
        dated,
        release.metadata().unwrap().modified().unwrap(),
        "an unchanged binary is not compiled again"
    );
    put();
    app.run(&package, 0);
    assert_eq!(std::fs::read(&release).unwrap(), built);

    put_with_an_old_date(&app.unit, &ANSWER.replace("hi", "wrong"));
    let said = app.run(&package, 2);
    assert!(said.contains("recorded cases fail against"), "{said}");

    std::fs::write(app.repo.join("blood/unit/src/note.txt"), "note").unwrap();
    let note = "macro_rules! note {\n    () => {\n        include_str!(\"note.txt\")\n    };\n}\n\npub const NOTE: &str = note!();\n";
    put_with_an_old_date(&app.unit, &format!("{ANSWER}\n{note}"));
    let said = app.run(&package, 2);
    assert!(said.contains("is older than"), "{said}");
}

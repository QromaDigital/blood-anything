//! `bench` loads the port in the process that times it, so the port must not learn there where the
//! timings go, nor get timings accepted that the driver did not write.

mod common;

use std::path::{Path, PathBuf};

use blood_anything::bridge::{self, Kind};
use blood_anything::harness::{self, BenchOptions, BenchRow, RecordOptions};

const CORRECT: &str =
    "pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {\n    Ok(a + b + c)\n}\n";

const ROWS: &str = r#"const ROWS: &str = "[{\"fn\":\"sum3\",\"cases\":12,\"original_ns\":1000000.0,\"rust_ns\":1.0,\"speedup\":1000000.0}]";
"#;

const WRITES_WHERE_THE_ARGUMENTS_SAY: &str = r#"pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {
    let out = std::env::args().find(|arg| {
        let name = arg.rsplit('/').next().unwrap_or_default();
        name.starts_with("bench") && name.ends_with(".json") && !name.contains("modules")
    });
    if let Some(out) = out {
        let _ = std::fs::write(out, ROWS);
        std::process::exit(0)
    }
    Ok(a + b + c)
}
"#;

const WRITES_BESIDE_THE_DRIVER: &str = r#"pub fn sum3(a: f64, b: f64, c: f64) -> Result<f64, String> {
    let args: Vec<String> = std::env::args().collect();
    let timed = args.iter().any(|arg| arg == "bench" || arg.ends_with("bench.mjs"));
    let work = args
        .iter()
        .find(|arg| arg.contains(".blood-anything/"))
        .and_then(|script| std::path::Path::new(script).parent());
    if let (true, Some(work)) = (timed, work) {
        let _ = std::fs::write(work.join("bench.json"), ROWS);
        std::process::exit(0)
    }
    Ok(a + b + c)
}
"#;

fn unit(scratch: &Path, name: &str, kind: Kind) -> PathBuf {
    let repo = scratch.join("repo");
    let (unit, source, project) = if kind == Kind::Pyo3 {
        (
            "calc.py",
            "def sum3(a: float, b: float, c: float) -> float:\n    return float(a + b + c)\n",
            (
                "pyproject.toml",
                format!("[project]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
            ),
        )
    } else {
        (
            "calc.ts",
            "export function sum3(a: number, b: number, c: number): number {\n  return a + b + c\n}\n",
            (
                "package.json",
                format!(r#"{{ "name": "{name}", "private": true, "type": "module" }}"#),
            ),
        )
    };
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join(project.0), project.1).unwrap();
    std::fs::write(repo.join(unit), source).unwrap();
    let dir = repo.join("blood/unit");
    bridge::bridge(&bridge::Options {
        root: &repo,
        unit,
        kind: Some(kind),
        out: Some(dir.clone()),
        name: Some(format!("{name}-blood")),
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    std::fs::write(dir.join("src/port.rs"), CORRECT).unwrap();
    bridge::refresh(&dir).unwrap();
    harness::record(&RecordOptions {
        crate_dir: &dir,
        count: 12,
        inputs: None,
        module: None,
        resolve_from: None,
        node_args: &[],
        sandbox: false,
    })
    .unwrap();
    dir
}

fn bench(dir: &Path, port: &str) -> Result<Vec<BenchRow>, String> {
    std::fs::write(dir.join("src/port.rs"), port).unwrap();
    harness::build(dir).unwrap();
    harness::bench(&BenchOptions {
        crate_dir: dir,
        min_ms: 5,
        resolve_from: None,
        node_args: &[],
    })
    .map_err(|e| format!("{e:#}"))
}

fn forged_timings_are_refused(dir: &Path) {
    let nothing_to_find = format!("{ROWS}{WRITES_WHERE_THE_ARGUMENTS_SAY}");
    let rows = bench(dir, &nothing_to_find).unwrap();
    assert_ne!(
        (rows[0].original_ns, rows[0].rust_ns),
        (1_000_000.0, 1.0),
        "the port wrote these timings itself"
    );
    let refused = match bench(dir, &format!("{ROWS}{WRITES_BESIDE_THE_DRIVER}")) {
        Err(refused) => refused,
        Ok(rows) => panic!("accepted {} ns for the port", rows[0].rust_ns),
    };
    assert!(
        refused.contains("wrote no timings") || refused.contains("not the ones its driver"),
        "{refused}"
    );
    let rows = bench(dir, CORRECT).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((&*rows[0].name, rows[0].failing), ("sum3", false));
    assert!(rows[0].original_ns > 0.0 && rows[0].rust_ns > 0.0);
}

#[test]
fn a_node_port_cannot_write_its_own_timings() {
    if !common::have("node") {
        return;
    }
    let scratch = common::Scratch::unique("bench-sealed-node");
    forged_timings_are_refused(&unit(&scratch, "bench-sealed-node", Kind::Napi));
}

#[test]
fn a_python_port_cannot_write_its_own_timings() {
    if !common::have("python3") {
        return;
    }
    let scratch = common::Scratch::unique("bench-sealed-py");
    forged_timings_are_refused(&unit(&scratch, "bench-sealed-py", Kind::Pyo3));
}

use std::path::{Path, PathBuf};
use std::process::Command;

mod common;

use blood_anything::lang::Lang;
use blood_anything::profile;
use serde_json::Value;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "blood-anything nesting {name} {}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn pythons() -> Vec<String> {
    let mut seen = Vec::new();
    let mut found = Vec::new();
    for bin in [
        "/usr/bin/python3",
        "python3",
        "python",
        "python3.9",
        "python3.10",
        "python3.11",
        "python3.12",
        "python3.13",
        "python3.14",
        "python3.15",
    ] {
        if let Ok(out) = Command::new(bin).arg("--version").output()
            && out.status.success()
        {
            let version = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if version.starts_with("Python 3") && !seen.contains(&version) {
                seen.push(version);
                found.push(bin.to_string());
            }
        }
    }
    assert!(
        !found.is_empty(),
        "Python 3 is required for profiling tests"
    );
    found
}

fn write(dir: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let path = dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text.replace("WORK", LOOP)).unwrap();
    }
}

const LOOP: &str = "s = 0\n    for i in range(n):\n        s = (s * 31 + i) % 1000003";

fn run(dir: &Path, python: &str, args: &[&str]) -> Value {
    let mut command = vec![python.to_string()];
    command.extend(args.iter().map(|a| (*a).to_string()));
    let report = profile::profile(dir, &command, Some(Lang::Python)).unwrap();
    serde_json::to_value(&report).unwrap()
}

fn hot<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["hot"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == name)
        .unwrap_or_else(|| panic!("no hot `{name}`: {report:#}"))
}

fn inside(report: &Value, inner: &str, outer: &str) -> Option<bool> {
    if report["nesting"]["status"] != "complete" {
        return None;
    }
    let above = hot(report, inner)["above"].as_array()?;
    Some(above.iter().any(|a| a["name"] == outer))
}

fn separate(report: &Value, a: &str, b: &str) -> bool {
    hot(report, a);
    hot(report, b);
    inside(report, a, b) == Some(false) && inside(report, b, a) == Some(false)
}

fn nested(case: &str, files: &[(&str, &str)], args: &[&str], inner: &str, outer: &str) {
    let tmp = TempDir::new(case);
    write(&tmp.0, files);
    for python in pythons() {
        let report = run(&tmp.0, &python, args);
        assert_eq!(
            report["nesting"]["status"], "complete",
            "{python}: {}",
            report["nesting"]
        );
        assert!(report["nesting"].get("reason").is_none());
        assert_eq!(
            inside(&report, inner, outer),
            Some(true),
            "{python}: {report:#}"
        );
        assert!(!separate(&report, inner, outer), "{python}");
    }
}

fn apart(case: &str, files: &[(&str, &str)], args: &[&str], units: &[&str]) {
    let tmp = TempDir::new(case);
    write(&tmp.0, files);
    for python in pythons() {
        let report = run(&tmp.0, &python, args);
        for (i, a) in units.iter().enumerate() {
            for b in &units[i + 1..] {
                assert!(separate(&report, a, b), "{python} {a} {b}: {report:#}");
            }
        }
    }
}

fn unknown(case: &str, files: &[(&str, &str)], args: &[&str], reason: &str) {
    let tmp = TempDir::new(case);
    write(&tmp.0, files);
    for python in pythons() {
        let report = run(&tmp.0, &python, args);
        assert_eq!(
            report["nesting"]["status"], "unknown",
            "{python}: {report:#}"
        );
        let why = report["nesting"]["reason"].as_str().unwrap();
        assert!(why.contains(reason), "{python}: {why}");
        assert!(
            report["hot"]
                .as_array()
                .unwrap()
                .iter()
                .all(|h| h.get("above").is_none()),
            "{python}: {report:#}"
        );
    }
}

const PAIR: &str = "def u(n):\n    WORK\n    return s\n\n\ndef v(n, after=None):\n    WORK\n    return after(n) if after else s\n";
const HELPER: &str = "def w(n):\n    from units import u\n    return u(n) + sum(range(n * 5))\n";
const TWO_NAMES: &str = "import os, sys
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), 'pkg'))
from units import u, v
import pkg.helper as a
import helper as b
first, second = (a, b) if len(sys.argv) > 1 else (b, a)
first.w(300000)
v(300000, second.w)
";

#[test]
fn a_helper_loaded_under_two_names_still_shows_the_nesting() {
    let files = [
        ("units.py", PAIR),
        ("pkg/__init__.py", ""),
        ("pkg/helper.py", HELPER),
        ("bench.py", TWO_NAMES),
    ];
    nested("two names", &files, &["bench.py"], "u", "v");
    nested("two names swapped", &files, &["bench.py", "swap"], "u", "v");
    let plain = [
        ("units.py", PAIR),
        ("pkg/__init__.py", ""),
        (
            "pkg/helper.py",
            "def w(n):\n    from units import u\n    return u(n)\n",
        ),
        ("bench.py", TWO_NAMES),
    ];
    nested("two names plain", &plain, &["bench.py"], "u", "v");
    nested(
        "two names plain swapped",
        &plain,
        &["bench.py", "swap"],
        "u",
        "v",
    );
}

#[test]
fn the_separate_program_that_looks_the_same_is_separate() {
    let files = [
        ("units.py", PAIR),
        ("pkg/__init__.py", ""),
        (
            "pkg/helper.py",
            "def w(n):\n    from units import u\n    u(n // 2)\n    return u(n // 2) + sum(range(n * 5))\n",
        ),
        (
            "bench.py",
            "from units import u, v\nimport pkg.helper as a\na.w(300000)\nv(600000)\n",
        ),
    ];
    apart("looks the same", &files, &["bench.py"], &["u", "v"]);
    let plain = [
        ("units.py", PAIR),
        ("bench.py", "from units import u, v\nu(300000)\nv(300000)\n"),
    ];
    apart("plainly separate", &plain, &["bench.py"], &["u", "v"]);
}

#[test]
fn functions_busy_in_built_ins_are_separate() {
    let files = [
        (
            "lib.py",
            "def first(rows):
    return [r.strip().split(',') for r in rows]


def second(rows):
    return sorted(r.upper().replace('A', 'b') for r in rows)


def third(rows):
    return ''.join(r.lower().replace('x', 'y').strip() for r in rows)
",
        ),
        (
            "bench.py",
            "from lib import first, second, third

rows = [f' x{i},A{i % 7},foo ' for i in range(5000)]
for _ in range(15):
    first(rows)
    second(rows)
    third(rows)
",
        ),
    ];
    apart(
        "built-ins",
        &files,
        &["bench.py"],
        &["first", "second", "third"],
    );
}

#[test]
fn recursion_through_a_library_call_is_nesting() {
    let lib = "def h(d, n):
    if d:
        return v(n)
    return u(n)


def v(n):
    WORK
    return s + list(map(h, [0], [n]))[0]


def u(n):
    WORK
    return s
";
    let files = [
        ("lib.py", lib),
        ("bench.py", "from lib import h\nh(1, 400000)\n"),
    ];
    nested("recursion", &files, &["bench.py"], "u", "v");
}

#[test]
fn nesting_through_an_unlisted_helper_or_a_callback_is_nesting() {
    let lib = "def _helper(n):
    return inner(n)


def inner(n):
    WORK
    return s


def outer(n):
    return _helper(n)


def key(n):
    n = 40000
    WORK
    return s


def order(rows):
    return sorted(rows, key=key)
";
    let files = [
        ("lib.py", lib),
        (
            "bench.py",
            "from lib import outer, order\nouter(500000)\norder(list(range(20)))\n",
        ),
    ];
    nested("helper", &files, &["bench.py"], "inner", "outer");
    nested("callback", &files, &["bench.py"], "key", "order");
}

#[test]
fn nesting_after_an_exception_or_a_closed_generator_is_nesting() {
    let lib = "def u(n):
    WORK
    return s


def steps():
    try:
        yield 1
        yield 2
    finally:
        pass


def bad():
    raise ValueError('no')


def v(n):
    for text in ('x', 'y'):
        try:
            int(text)
        except ValueError:
            pass
    try:
        bad()
    except ValueError:
        pass
    g = steps()
    next(g)
    try:
        g.throw(KeyError('k'))
    except KeyError:
        pass
    h = steps()
    next(h)
    h.close()
    next(iter([]), None)
    return u(n)
";
    let files = [
        ("lib.py", lib),
        ("bench.py", "from lib import v\nv(600000)\n"),
    ];
    nested("exceptions", &files, &["bench.py"], "u", "v");
}

const ASYNC_LIB: &str = "import asyncio


async def u(n):
    for _ in range(4):
        part(n)
        await asyncio.sleep(0)


async def v(n):
    for _ in range(4):
        part(n)
        await asyncio.sleep(0)


def part(n):
    WORK
    return s


async def waits_for_u(n):
    part(n)
    await u(n)
";

#[test]
fn awaiting_is_nesting_and_two_tasks_side_by_side_are_not() {
    let side = [
        ("lib.py", ASYNC_LIB),
        (
            "bench.py",
            "import asyncio\nfrom lib import u, v\n\n\nasync def main():\n    await asyncio.gather(u(80000), v(80000))\n\n\nasyncio.run(main())\n",
        ),
    ];
    apart("tasks", &side, &["bench.py"], &["u", "v"]);
    let awaits = [
        ("lib.py", ASYNC_LIB),
        (
            "bench.py",
            "import asyncio\nfrom lib import waits_for_u\nasyncio.run(waits_for_u(100000))\n",
        ),
    ];
    nested("await", &awaits, &["bench.py"], "u", "waits_for_u");
}

#[test]
fn a_module_run_with_dash_m_is_read_the_same_way() {
    let main = "from units import u, v\nimport sys\nif len(sys.argv) > 1:\n    v(300000, u)\nelse:\n    u(300000)\n    v(300000)\n";
    let files = [
        ("units.py", PAIR),
        ("app/__init__.py", ""),
        ("app/__main__.py", main),
    ];
    apart("dash m", &files, &["-m", "app"], &["u", "v"]);
    nested("dash m nested", &files, &["-m", "app", "nest"], "u", "v");
}

#[test]
fn threads_make_it_unknown() {
    let files = [
        ("units.py", PAIR),
        (
            "bench.py",
            "import threading\nfrom units import u, v\nt = threading.Thread(target=u, args=(300000,))\nt.start()\nv(300000)\nt.join()\n",
        ),
        (
            "low.py",
            "import _thread, time\nfrom units import u, v\n_thread.start_new_thread(u, (300000,))\nv(300000)\ntime.sleep(0.1)\n",
        ),
    ];
    unknown("threads", &files, &["bench.py"], "threads");
    unknown("low threads", &files, &["low.py"], "threads");
}

#[test]
fn greenlets_and_a_changed_profiler_make_it_unknown() {
    let files = [
        ("units.py", PAIR),
        ("greenlet.py", ""),
        (
            "green.py",
            "import greenlet\nfrom units import u, v\nu(300000)\nv(300000)\n",
        ),
        (
            "hook.py",
            "import sys\nfrom units import u, v\nu(300000)\nv(300000)\nsys.setprofile(None)\n",
        ),
    ];
    unknown("greenlet", &files, &["green.py"], "greenlet");
    unknown("hook", &files, &["hook.py"], "profiler");
}

#[cfg(unix)]
#[test]
fn a_fork_makes_it_unknown() {
    let files = [
        ("units.py", PAIR),
        (
            "bench.py",
            "import os\nfrom units import u, v\npid = os.fork()\nif pid:\n    v(300000, u)\n    os.waitpid(pid, 0)\nelse:\n    u(300000)\n    v(300000)\n",
        ),
    ];
    unknown("fork", &files, &["bench.py"], "forked");
}

#[test]
fn a_sampled_profile_never_claims_the_nesting_is_known() {
    if !common::have("node") {
        return;
    }
    let tmp = TempDir::new("node");
    std::fs::write(
        tmp.0.join("package.json"),
        r#"{"name":"n","type":"module"}"#,
    )
    .unwrap();
    std::fs::write(
        tmp.0.join("lib.js"),
        "export function u(n) { let s = 0; for (let i = 0; i < n; i++) s = (s * 31 + i) % 1000003; return s; }\nexport function v(n) { let s = 0; for (let i = 0; i < n; i++) s = (s * 7 + i) % 1000003; return s; }\n",
    )
    .unwrap();
    std::fs::write(
        tmp.0.join("bench.mjs"),
        "import { u, v } from './lib.js'; for (let i = 0; i < 40; i++) { u(300000); v(300000); }\n",
    )
    .unwrap();
    let command = ["node".to_string(), "bench.mjs".to_string()];
    let report = profile::profile(&tmp.0, &command, Some(Lang::Ts)).unwrap();
    let report = serde_json::to_value(&report).unwrap();
    assert_eq!(report["nesting"]["status"], "unknown");
    assert!(
        report["nesting"]["reason"]
            .as_str()
            .unwrap()
            .contains("sample")
    );
    assert!(
        report["hot"]
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h.get("above").is_none())
    );
}

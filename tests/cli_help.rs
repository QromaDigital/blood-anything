//! What every command's `--help` says.

mod common;

fn help_of(path: &[&str]) -> String {
    let out = common::cli().args(path).arg("--help").output().unwrap();
    assert!(
        out.status.success(),
        "`blood-anything {} --help` failed",
        path.join(" ")
    );
    String::from_utf8(out.stdout).unwrap()
}

/// The subcommands a help text lists under `Commands:`, without `help`.
fn subcommands(help: &str) -> Vec<String> {
    let Some((_, rest)) = help.split_once("\nCommands:\n") else {
        return Vec::new();
    };
    rest.split("\n\n")
        .next()
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let name: String = line
                .strip_prefix("  ")?
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                .collect();
            let after = line[2 + name.len()..].chars().next();
            let named = name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && after.is_some_and(char::is_whitespace);
            (named && name != "help").then_some(name)
        })
        .collect()
}

/// Every command's name (empty for the top level) and its `--help`, parents before children.
fn current() -> Vec<(String, String)> {
    fn walk(path: &mut Vec<String>, out: &mut Vec<(String, String)>) {
        let args: Vec<&str> = path.iter().map(String::as_str).collect();
        let help = help_of(&args);
        let subs = subcommands(&help);
        out.push((path.join(" "), help));
        for sub in subs {
            path.push(sub);
            walk(path, out);
            path.pop();
        }
    }
    let mut out = Vec::new();
    walk(&mut Vec::new(), &mut out);
    out
}

/// Every command of rust-anything 6.3.0, the tool this one is a fork of.
const UPSTREAM: &str = "analyze bridge coverage confidence next mutate equiv contract refresh record cases build diff \
    bench fuzz explore profile worth-it projects go enable disable report clean shadow gate selftest package app mcp \
    setup drift map brief explain log obligations result doctor new spec rules";

#[test]
fn every_command_of_the_original_tool_is_here() {
    let names: Vec<String> = current().into_iter().map(|(name, _)| name).collect();
    for command in UPSTREAM.split_whitespace() {
        assert!(names.iter().any(|n| n == command), "{command} is missing");
    }
}

#[test]
fn json_help_describes_the_output() {
    for command in [
        "coverage",
        "confidence",
        "next",
        "mutate",
        "contract",
        "app inspect",
    ] {
        let args: Vec<_> = command.split_whitespace().collect();
        let help = help_of(&args);
        let mut lines = help.lines();
        let row = lines
            .find(|line| line.split_whitespace().next() == Some("--json"))
            .unwrap_or_else(|| panic!("{command}: missing --json"));
        let indent = row.len() - row.trim_start().len();
        assert!(
            row.split_whitespace().nth(1).is_some()
                || lines.next().is_some_and(|next| {
                    !next.trim().is_empty() && next.len() - next.trim_start().len() > indent
                }),
            "{command}: empty --json description"
        );
    }
}

#[test]
fn unit_record_is_not_said_to_run_the_original_twice() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let page = "docs/how-it-works.md";
    let text = std::fs::read_to_string(root.join(page)).unwrap();
    assert!(
        !text.contains("`record` runs the original twice"),
        "{page} says unit `record` runs the original twice; only `app record` does"
    );
}

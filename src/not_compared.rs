use crate::walk::Canonical as _;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Instant;

use serde_json::Value;

use crate::bridge::Manifest;
use crate::evidence::{Against, Claim};
use crate::gate::Check;
use crate::harness::CASES;
use crate::obligations::Obligation;
use crate::obligations::evidence::{
    BINDINGS_FILE, Opened, Reach, UnitCase, open, parse_cases, reach,
};
use crate::obligations::standing::{standing_and_bound, waived_ids};
use crate::obligations::unit_sources::{self, UnitSources};
use crate::report::count;

const LISTED: usize = 3;

pub(crate) fn checks(crate_dir: &Path, manifest: &Manifest, error_cases: Check) -> Vec<Check> {
    let started = Instant::now();
    let sources = unit_sources::read(manifest);
    let cases = recorded(crate_dir);
    let error_cases = match &cases {
        Some(cases) if error_cases.passed => {
            error_paths(crate_dir, manifest, &sources, cases, error_cases)
        }
        _ => error_cases,
    };
    let side_effects = side_effects(manifest, &sources);
    let results = cases
        .filter(|_| manifest.language == crate::lang::Lang::Ts)
        .and_then(|cases| function_results(&cases));
    let mut out = vec![error_cases.took(started), side_effects];
    out.extend(results);
    out
}

fn recorded(crate_dir: &Path) -> Option<Vec<UnitCase>> {
    let root = crate_dir.canonical().ok()?;
    match open(&root, CASES) {
        Opened::Text(text) => Some(parse_cases(&text)),
        Opened::Absent | Opened::Refused(_) => None,
    }
}

fn decided(manifest: &Manifest) -> BTreeSet<String> {
    let mut ids = waived_ids(&manifest.root, manifest.language).unwrap_or_default();
    if manifest.root.join(BINDINGS_FILE).exists()
        && let Ok((_, bound)) = standing_and_bound(&manifest.root)
    {
        ids.extend(bound);
    }
    ids
}

fn error_paths(
    crate_dir: &Path,
    manifest: &Manifest,
    sources: &UnitSources,
    cases: &[UnitCase],
    check: Check,
) -> Check {
    let mut missed: Vec<(Obligation, String)> = Vec::new();
    let mut unknown: Vec<(Obligation, String)> = Vec::new();
    for (path, found) in reach(manifest, cases.to_vec(), sources.errors.clone()) {
        match found {
            Reach::Reached => {}
            Reach::Missed(candidate) => missed.push((path, candidate)),
            Reach::Unknown(why) => unknown.push((path, why)),
        }
    }
    if !missed.is_empty() || !unknown.is_empty() {
        let decided = decided(manifest);
        missed.retain(|(o, _)| !decided.contains(&o.id));
        unknown.retain(|(o, _)| !decided.contains(&o.id));
    }
    let mut detail = check.detail.clone();
    let owner = missed.first().map(|(first, candidate)| {
        detail.push_str(&format!(
            "\nno recorded call reached {}, so nothing compared the port there:\n{}\nadd an input that gets there to a file, such as {candidate}, and run `blood-anything record {} --inputs <file>`",
            count(missed.len(), "error path"),
            listed(missed.iter().map(|(o, _)| written(o)), "\n"),
            crate::app::cli_path(crate_dir),
        ));
        format!(
            "if it is not worth a case, run `blood-anything obligations waive {} --reason \"<why>\" --repo {}`",
            crate::app::cli_arg(&first.id),
            crate::app::cli_path(&manifest.root)
        )
    });
    if !unknown.is_empty() {
        detail.push_str(&format!(
            "\nnot known whether a recorded call reached {}:\n{}",
            count(unknown.len(), "error path"),
            listed(
                unknown
                    .iter()
                    .map(|(o, why)| format!("{}: {why}", written(o))),
                "\n"
            )
        ));
    }
    if !sources.unread.is_empty() {
        detail.push_str(&format!(
            "\nnot every error path is listed: {} could not be read whole",
            sources.unread.join(", ")
        ));
    }
    let places = |found: &[(Obligation, String)]| {
        format!(
            "{} ({})",
            count(found.len(), "error path"),
            listed(
                found
                    .iter()
                    .map(|(o, _)| format!("{} at {}", o.name, o.site)),
                ", "
            )
        )
    };
    let them = |found: &[_]| if found.len() == 1 { "it" } else { "them" };
    let mut claims = Vec::new();
    if !missed.is_empty() {
        claims.push(Claim::warning(
            "error-paths-missed",
            Against::Original,
            places(&missed),
            format!("no recorded call reached {}", them(&missed)),
        ));
    }
    if !unknown.is_empty() {
        claims.push(Claim::warning(
            "error-paths-unread",
            Against::Original,
            places(&unknown),
            format!(
                "not known whether a recorded call reached {}",
                them(&unknown)
            ),
        ));
    }
    if !sources.unread.is_empty() {
        claims.push(Claim::not_run(
            "unit-source-unread",
            Against::Original,
            format!(
                "the error paths and outside calls of {}",
                sources.unread.join(", ")
            ),
            "the source could not be read whole",
        ));
    }
    let check = if missed.is_empty() {
        Check::new(check.name, true, detail)
    } else {
        Check::warning(check.name, "no recorded call reached an error path", detail)
            .with_owner_options(owner)
    };
    claims.into_iter().fold(check, Check::with_claim)
}

fn written(o: &Obligation) -> String {
    format!(
        "{} {}: {}",
        o.site,
        o.name,
        o.detail.as_deref().unwrap_or_default()
    )
}

fn listed(items: impl ExactSizeIterator<Item = String>, between: &str) -> String {
    let more = items.len().saturating_sub(LISTED);
    let mut shown: Vec<String> = items.take(LISTED).collect();
    if more > 0 {
        shown.push(format!("and {more} more"));
    }
    shown.join(between)
}

fn side_effects(manifest: &Manifest, sources: &UnitSources) -> Check {
    let name = "side effects";
    let lang = manifest.language;
    if !unit_sources::reads_calls(lang) {
        return Check::unsupported(
            name,
            "direct calls are read in TypeScript, JavaScript and Python only",
            format!(
                "nothing looked for calls that change files, use the network or start programs in {}",
                lang.name()
            ),
        )
        .with_claim(Claim::unsupported(
            "side-effects",
            Against::Original,
            "files, network and programs",
            format!("nothing looked for them in {}", lang.name()),
        ));
    }
    if sources.outside.is_empty() {
        if !sources.unread.is_empty() {
            return Check::warning(
                name,
                "the original could not be read whole",
                format!(
                    "not known: {} could not be read whole",
                    sources.unread.join(", ")
                ),
            );
        }
        return Check::new(
            name,
            true,
            "found no direct call that changes a file, uses the network or starts a program (direct calls only: what a method of another object, another file or a package does is not read)"
                .into(),
        );
    }
    let calls = &sources.outside;
    let unread = if sources.unread.is_empty() {
        String::new()
    } else {
        format!(
            "\nthere can be more: {} could not be read whole",
            sources.unread.join(", ")
        )
    };
    let claims = {
        let mut by_effect: BTreeMap<_, Vec<String>> = BTreeMap::new();
        for (file, o) in calls {
            by_effect
                .entry(o.effect)
                .or_default()
                .push(format!("{} at {file}:{}", o.call, o.line));
        }
        by_effect.into_iter().map(|(effect, places)| {
            Claim::warning(
                "side-effects",
                Against::Original,
                format!(
                    "{} that {} ({})",
                    count(places.len(), "direct call"),
                    effect.words(places.len()),
                    listed(places.into_iter(), ", ")
                ),
                "only returned values, errors and printed text are compared",
            )
        })
    };
    let check = Check::warning(
        name,
        "the original changes something the recording does not hold",
        format!(
            "the original makes {} whose effect is not compared, so a port that skips it still matches; compare it by hand or with a test of your own (direct calls only):\n{}{unread}",
            count(calls.len(), "direct call"),
            listed(
                calls.iter().map(|(file, o)| format!(
                    "{file}:{} {}: `{}` {}",
                    o.line,
                    o.owner,
                    o.call,
                    o.effect.words(1)
                )),
                "\n"
            )
        ),
    );
    claims.fold(check, Check::with_claim)
}

fn is_function(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|o| o.len() == 1 && o.get("$function").is_some_and(Value::is_string))
}

fn holds_function(value: &Value) -> bool {
    is_function(value)
        || match value {
            Value::Array(items) => items.iter().any(holds_function),
            Value::Object(map) => match (map.len(), map.get("$object")) {
                (1, Some(Value::Object(data))) => data.values().any(holds_function),
                _ => map.values().any(holds_function),
            },
            _ => false,
        }
}

fn function_results(cases: &[UnitCase]) -> Option<Check> {
    let mut whole: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut inside: BTreeSet<String> = BTreeSet::new();
    for case in cases {
        let value = &case.value;
        let results: Vec<(String, &Value)> = match (value["fn"].as_str(), value["class"].as_str()) {
            (Some(name), _) => vec![(name.to_string(), value)],
            (None, Some(class)) => {
                let calls = value["calls"].as_array().into_iter().flatten();
                let results = value["results"].as_array().into_iter().flatten().skip(1);
                calls
                    .zip(results)
                    .filter_map(|(call, r)| {
                        Some((format!("{class}.{}", call["method"].as_str()?), r))
                    })
                    .collect()
            }
            _ => continue,
        };
        for (name, result) in results {
            let Some(ok) = result.get("ok") else { continue };
            let seen = whole.entry(name.clone()).or_default();
            seen.1 += 1;
            if is_function(ok) {
                seen.0 += 1;
            } else if holds_function(ok) {
                inside.insert(name);
            }
        }
    }
    whole.retain(|_, (functions, _)| *functions > 0);
    let name = "function results";
    if whole.is_empty() && inside.is_empty() {
        return None;
    }
    let names = |all: Vec<&String>| listed(all.into_iter().map(|n| format!("`{n}`")), ", ");
    let claim = (!inside.is_empty()).then(|| {
        Claim::warning(
            "functions-inside-results",
            Against::Original,
            format!(
                "functions inside the results of {}",
                names(inside.iter().collect())
            ),
            "only their names are recorded",
        )
    });
    let check = if whole.is_empty() {
        Check::warning(
            name,
            "a recorded result holds a function",
            format!(
                "{} returned data with a function inside: only the function's name is recorded, so what it does is not compared",
                names(inside.iter().collect())
            ),
        )
    } else {
        let lines = whole
            .iter()
            .map(|(name, (functions, returned))| {
                format!(
                    "`{name}` returned a function on {functions} of its {returned} recorded returns"
                )
            })
            .collect::<Vec<_>>();
        let keep: Vec<String> = whole
            .keys()
            .map(|n| format!("--keep {}", n.split('.').next().unwrap_or(n)))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Check::new(
            name,
            false,
            format!(
                "{}\nonly the function's name is recorded, so a port that returns any function with that name would match",
                listed(lines.into_iter(), "\n")
            ),
        )
        .with_fix(Some(format!(
            "keep it in the original: bridge the unit again with `{}`",
            keep.join(" ")
        )))
    };
    Some(claim.into_iter().fold(check, Check::with_claim))
}

pub(crate) fn almost_only_errors(crate_dir: &Path, manifest: &Manifest) -> Vec<String> {
    let functions: Vec<Value> = recorded(crate_dir)
        .unwrap_or_default()
        .into_iter()
        .map(|c| c.value)
        .filter(|v| {
            manifest
                .exports
                .iter()
                .any(|f| v["fn"].as_str() == Some(f.name.as_str()))
        })
        .collect();
    crate::cases::almost_only_errors(&crate::cases::summaries(&functions))
        .into_iter()
        .map(|s| {
            format!(
                "almost-only-errors-from:{} ({} of {} recorded calls returned)",
                s.name,
                s.cases - s.threw,
                s.cases
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::Outcome;
    use crate::lang::Lang;
    use serde_json::json;

    const LEVY: &str = "import { appendFileSync } from 'node:fs'\n\
        export function levy(amount: number): number {\n\
        \x20 if (amount < 0) throw new RangeError('negative')\n\
        \x20 if (amount % 9973 === 7608) throw new TypeError('blocked amount')\n\
        \x20 return Math.floor(amount * 0.02)\n}\n\
        export function note(text: string): string {\n\
        \x20 // appendFileSync('a.log', text)\n\
        \x20 return open(text)\n}\n\
        function open(text: string) { return text }\n";

    fn unit(
        tag: &str,
        file: &str,
        source: &str,
        cases: &[Value],
    ) -> (std::path::PathBuf, Manifest) {
        let root = std::env::temp_dir().join(format!(
            "blood-anything-not-compared-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("crate")).unwrap();
        std::fs::write(root.join(file), source).unwrap();
        let lines: String = cases.iter().map(|c| format!("{c}\n")).collect();
        std::fs::write(root.join("crate").join(CASES), lines).unwrap();
        let language = if file.ends_with(".py") {
            Lang::Python
        } else {
            Lang::Ts
        };
        let (exports, classes) = if language == Lang::Ts {
            (
                crate::ts::exports::exported_functions(file, source),
                crate::ts::exports::exported_classes(file, source),
            )
        } else {
            crate::lang::exports(language, file, source)
        };
        let manifest: Manifest = serde_json::from_value(json!({
            "schema": "blood-anything/bridge@1", "root": root, "unit": file,
            "language": language, "kind": "napi", "crate_name": "unit-blood",
            "exports": exports, "classes": classes,
        }))
        .unwrap();
        (root, manifest)
    }

    fn run(tag: &str, file: &str, source: &str, cases: &[Value]) -> Vec<Check> {
        let (root, manifest) = unit(tag, file, source, cases);
        let before = Check::new(
            "error cases",
            true,
            "each has a recorded failing case".into(),
        );
        let out = checks(&root.join("crate"), &manifest, before);
        std::fs::remove_dir_all(&root).unwrap();
        out
    }

    fn named<'a>(checks: &'a [Check], name: &str) -> &'a Check {
        checks.iter().find(|c| c.name == name).unwrap()
    }

    fn fails(arg: i64, name: &str, message: &str) -> Value {
        json!({ "fn": "levy", "args": [arg], "error": { "name": name, "message": message } })
    }

    #[test]
    fn an_error_path_no_call_reached_is_a_warning_with_the_next_command() {
        let cases = [
            json!({ "fn": "levy", "args": [100], "ok": 2 }),
            fails(-1, "RangeError", "negative"),
        ];
        let out = run("missed", "levy.ts", LEVY, &cases);
        let check = named(&out, "error cases");
        assert!(
            check.passed && check.outcome() == Outcome::Warning,
            "{check:?}"
        );
        for part in [
            "levy.ts:4 levy: throw new TypeError('blocked amount')",
            "--inputs <file>",
        ] {
            assert!(check.detail.contains(part), "{part}: {}", check.detail);
        }
        assert!(!check.detail.contains("levy.ts:3"), "{}", check.detail);
        let owner = check.owner_options.as_deref().unwrap();
        assert!(owner.contains("obligations waive"), "{owner}");
        assert!(
            owner.contains("error:levy.ts#levy:throw new TypeError"),
            "{owner}"
        );
        assert_eq!(check.claims[0].scope(), "1 error path (levy at levy.ts:4)");
    }

    #[test]
    fn every_error_path_reached_stays_a_pass() {
        let cases = [
            fails(-1, "RangeError", "negative"),
            fails(7608, "TypeError", "blocked amount"),
        ];
        let out = run("reached", "levy.ts", LEVY, &cases);
        let check = named(&out, "error cases");
        assert_eq!(check.outcome(), Outcome::Passed, "{check:?}");
        assert!(check.claims.is_empty());
    }

    #[test]
    fn an_error_path_the_rule_cannot_read_is_listed_and_does_not_warn() {
        let source = LEVY.replace("'blocked amount'", "`blocked ${amount}`");
        let cases = [fails(-1, "RangeError", "negative")];
        let out = run("unread", "levy.ts", &source, &cases);
        let check = named(&out, "error cases");
        assert_eq!(check.outcome(), Outcome::Passed, "{check:?}");
        assert!(check.detail.contains("levy.ts:4"), "{}", check.detail);
        assert_eq!(check.claims.len(), 1);
    }

    #[test]
    fn a_python_key_error_is_matched_with_the_quotes_python_adds() {
        let source = "def find(a: str) -> str:\n    if a == '':\n        raise KeyError('empty')\n    if a == 'x':\n        raise ValueError('x')\n    return a\n";
        let cases = [json!({ "fn": "find", "args": [""], "error": "KeyError: 'empty'" })];
        let out = run("key", "find.py", source, &cases);
        let check = named(&out, "error cases");
        assert_eq!(check.claims.len(), 1, "{check:?}");
        assert_eq!(check.claims[0].scope(), "1 error path (find at find.py:5)");
    }

    #[test]
    fn a_python_key_with_an_apostrophe_and_two_raises_of_one_key_are_read() {
        let source = "def find(a: str) -> str:\n    if a == '':\n        raise KeyError(\"can't\")\n    return a\n";
        let cases = [json!({ "fn": "find", "args": [""], "error": "KeyError: \"can't\"" })];
        let out = run("key-apostrophe", "find.py", source, &cases);
        let check = named(&out, "error cases");
        assert!(check.claims.is_empty(), "{check:?}");

        let source = "def find(a: str) -> str:\n    if a == '':\n        raise KeyError('empty')\n    if a == 'x':\n        raise KeyError('empty')\n    return a\n";
        let cases = [json!({ "fn": "find", "args": [""], "error": "KeyError: 'empty'" })];
        let out = run("key-twins", "find.py", source, &cases);
        let check = named(&out, "error cases");
        assert_eq!(check.outcome(), Outcome::Passed, "{check:?}");
        assert!(
            check
                .detail
                .contains("not known whether a recorded call reached 2 error paths"),
            "{}",
            check.detail
        );
    }

    #[test]
    fn an_error_of_a_constructor_is_read_from_the_first_result() {
        let source = "export class Box {\n  private n: number\n  constructor(n: number) {\n    if (n < 1) throw new RangeError('too small')\n    this.n = n\n  }\n  get(): number { return this.n }\n}\n";
        let ok = json!({
            "class": "Box", "ctor": [1], "calls": [{ "method": "get", "args": [] }],
            "results": [{ "ok": null }, { "ok": 1 }],
        });
        let threw = json!({
            "class": "Box", "ctor": [0], "calls": [],
            "results": [{ "error": { "name": "RangeError", "message": "too small" } }],
        });
        let missed = run("ctor-missed", "box.ts", source, std::slice::from_ref(&ok));
        let check = named(&missed, "error cases");
        assert_eq!(check.outcome(), Outcome::Warning, "{check:?}");
        assert!(check.detail.contains("\"ctor\":["), "{}", check.detail);
        let reached = run("ctor-reached", "box.ts", source, &[ok, threw]);
        let check = named(&reached, "error cases");
        assert!(check.claims.is_empty(), "{check:?}");
    }

    #[test]
    fn a_waived_error_path_is_quiet_until_its_function_changes() {
        let cases = [fails(-1, "RangeError", "negative")];
        let (root, manifest) = unit("waived", "levy.ts", LEVY, &cases);
        std::fs::write(root.join("package.json"), "{ \"name\": \"levy\" }").unwrap();
        let id = "error:levy.ts#levy:throw new TypeError('blocked amount')".to_string();
        crate::obligations::standing::waive(&root, &[id], "blocked by the bank").unwrap();
        let outcome = || {
            let before = Check::new("error cases", true, String::new());
            let out = checks(&root.join("crate"), &manifest, before);
            named(&out, "error cases").outcome()
        };
        assert_eq!(outcome(), Outcome::Passed);
        std::fs::write(
            root.join("levy.ts"),
            LEVY.replace("amount % 9973 === 7608", "amount > 100"),
        )
        .unwrap();
        assert_eq!(outcome(), Outcome::Warning);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_file_write_is_named_and_a_local_open_or_a_comment_is_not() {
        let out = run("quiet", "levy.ts", LEVY, &[]);
        let check = named(&out, "side effects");
        assert_eq!(check.outcome(), Outcome::Passed, "{check:?}");
        assert!(
            check.detail.contains("direct calls only"),
            "{}",
            check.detail
        );

        let source = LEVY.replace(
            "return open(text)",
            "appendFileSync('a.log', text); return text",
        );
        let out = run("writes", "levy.ts", &source, &[]);
        let check = named(&out, "side effects");
        assert!(
            check.passed && check.outcome() == Outcome::Warning,
            "{check:?}"
        );
        assert_eq!(
            check.claims[0].scope(),
            "1 direct call that changes a file (fs.appendFileSync at levy.ts:9)"
        );
    }

    #[test]
    fn the_function_a_module_exports_without_a_name_is_read() {
        let body = "{ if (s === 'zz') throw new TypeError('rare one'); fs.writeFileSync('/tmp/x', s); return s }";
        let fs = "const fs = require('fs')\n";
        let sources = [
            (
                "a.cjs",
                format!("{fs}module.exports = function (s) {body}\n"),
            ),
            (
                "a.cjs",
                format!("{fs}exports = module.exports = function (s) {body}\n"),
            ),
            (
                "a.cjs",
                format!("{fs}module.exports = async (s) => {body}\n"),
            ),
            (
                "a.cjs",
                format!("{fs}const fix = (s) => {body}\nmodule.exports = (s) => fix(s)\n"),
            ),
            (
                "a.mjs",
                format!("import fs from 'node:fs'\nexport default function (s) {body}\n"),
            ),
            (
                "a.mjs",
                format!("import fs from 'node:fs'\nexport default (s) => {body}\n"),
            ),
        ];
        let cases = [json!({ "fn": "default", "args": ["a"], "ok": "a" })];
        for (file, source) in sources {
            let out = run("anonymous", file, &source, &cases);
            let effects = named(&out, "side effects");
            assert!(
                effects.detail.contains("writeFileSync"),
                "{source}: {effects:?}"
            );
            let errors = named(&out, "error cases");
            assert!(errors.detail.contains("rare one"), "{source}: {errors:?}");
        }
    }

    #[test]
    fn an_export_whose_body_is_not_found_is_unknown_and_not_clean() {
        let (root, mut manifest) = unit("no-body", "levy.ts", LEVY, &[]);
        manifest.exports[0].name = "elsewhere".into();
        manifest.exports[0].line = 900;
        let before = Check::new("error cases", true, String::new());
        let out = checks(&root.join("crate"), &manifest, before);
        std::fs::remove_dir_all(&root).unwrap();
        let effects = named(&out, "side effects");
        assert!(
            effects
                .detail
                .starts_with("not known: elsewhere in levy.ts"),
            "{effects:?}"
        );
        assert!(!named(&out, "error cases").claims.is_empty());
    }

    #[test]
    fn an_error_of_a_function_exported_under_another_name_is_matched() {
        let source = "function slug(s) {\n  if (s === '') throw new TypeError('empty one')\n  return s\n}\nmodule.exports = slug\n";
        let failing = json!({ "fn": "default", "args": [""], "error": { "name": "TypeError", "message": "empty one" } });
        let out = run("alias", "a.cjs", source, &[failing]);
        let check = named(&out, "error cases");
        assert_eq!(check.outcome(), Outcome::Passed, "{check:?}");
        let quiet = json!({ "fn": "default", "args": ["a"], "ok": "a" });
        let out = run("alias-missed", "a.cjs", source, &[quiet]);
        let check = named(&out, "error cases");
        assert_eq!(check.outcome(), Outcome::Warning, "{check:?}");
        assert!(
            check.detail.contains("\"fn\":\"default\""),
            "{}",
            check.detail
        );
    }

    #[test]
    fn a_language_without_a_reader_says_nothing_looked() {
        let (root, mut manifest) = unit("go", "levy.ts", LEVY, &[]);
        manifest.language = Lang::Go;
        let check = side_effects(&manifest, &UnitSources::default());
        assert_eq!(check.outcome(), Outcome::Unsupported);
        assert!(
            check.detail.contains("nothing looked for"),
            "{}",
            check.detail
        );
        assert_eq!(check.claims.len(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }

    fn results(cases: &[Value]) -> Option<Check> {
        let text: String = cases.iter().map(|c| format!("{c}\n")).collect();
        function_results(&parse_cases(&text))
    }

    #[test]
    fn a_result_that_is_a_function_fails_and_a_function_inside_one_is_unknown() {
        let check =
            results(&[json!({ "fn": "adder", "args": [1], "ok": { "$function": "" } })]).unwrap();
        assert!(!check.passed);
        assert!(check.fix.unwrap().contains("--keep adder"));

        let method = json!({
            "class": "Box", "ctor": [], "calls": [{ "method": "get", "args": [] }],
            "results": [{ "ok": null }, { "ok": { "$function": "g" } }],
        });
        assert!(results(&[method]).unwrap().detail.contains("`Box.get`"));

        let inside =
            json!({ "fn": "box", "args": [], "ok": { "n": 1, "on": { "$function": "on" } } });
        let check = results(&[inside]).unwrap();
        assert!(check.passed && check.outcome() == Outcome::Warning);
        assert_eq!(check.claims.len(), 1);

        for data in [
            json!({ "n": 1 }),
            json!({ "$object": { "$function": "status" } }),
            json!([{ "$object": { "$function": "status" } }]),
        ] {
            assert!(results(&[json!({ "fn": "box", "args": [], "ok": data })]).is_none());
        }
    }

    #[test]
    fn almost_only_errors_is_said_for_one_return_and_not_for_a_hundred() {
        let record = |returned: usize, threw: usize| {
            let mut cases = vec![json!({ "fn": "levy", "args": [1], "ok": 2 }); returned];
            cases.extend(vec![fails(-1, "RangeError", "negative"); threw]);
            let (root, manifest) = unit(&format!("a3-{returned}"), "levy.ts", LEVY, &cases);
            let said = almost_only_errors(&root.join("crate"), &manifest);
            std::fs::remove_dir_all(&root).unwrap();
            said
        };
        assert_eq!(
            record(1, 230),
            ["almost-only-errors-from:levy (1 of 231 recorded calls returned)"]
        );
        assert!(record(100, 20).is_empty());
    }
}

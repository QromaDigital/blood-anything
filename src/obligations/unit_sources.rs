use std::collections::{BTreeMap, BTreeSet};

use super::facts::on_stack_for;
use super::outside::{self, Call, Outside};
use super::{
    Family, Obligation, ast_errors, disambiguate, draft, error_id, py_file, statement, ts_file,
};
use crate::bridge::Manifest;
use crate::lang::Lang;

#[derive(Debug, Default)]
pub(crate) struct UnitSources {
    pub errors: Vec<Obligation>,
    pub outside: Vec<(String, Outside)>,
    pub unread: Vec<String>,
}

pub(crate) fn reads_calls(lang: Lang) -> bool {
    ast_errors(lang)
}

pub(crate) fn read(manifest: &Manifest) -> UnitSources {
    let lang = manifest.language;
    let mut out = UnitSources::default();
    let mut drafts = Vec::new();
    let unit = manifest.unit.replace('\\', "/");
    let mut error = |file: &str, owner: &str, line: u32, text: String| {
        drafts.push(draft(
            Family::ErrorPath,
            error_id(file, owner, &text),
            owner,
            file,
            line,
            Some(&unit),
            Some(text),
        ));
    };
    if ast_errors(lang) {
        for (file, ported) in ported(manifest) {
            let Some(text) = crate::recording::original_text(&manifest.root.join(&file)) else {
                out.unread.push(file);
                continue;
            };
            let (facts, calls) = on_stack_for(&text, &|| file_facts(lang, &file, &text));
            if facts.parse_errors > 0
                || facts
                    .unreadable
                    .iter()
                    .any(|(_, why)| why.starts_with("the file nests"))
            {
                out.unread.push(file.clone());
            }
            let (roots, missing) = roots(&ported, &facts, &text);
            out.unread
                .extend(missing.iter().map(|name| format!("{name} in {file}")));
            let reached = outside::reached(&calls, roots);
            for r in facts.raises {
                if reached.contains(&r.owner) {
                    error(&file, &r.owner, r.line, r.statement);
                }
            }
            let effect = if lang == Lang::Ts {
                outside::ts_effect
            } else {
                outside::py_effect
            };
            let found = outside::found(&calls, &reached, effect);
            out.outside
                .extend(found.into_iter().map(|o| (file.clone(), o)));
        }
    } else {
        let exports: Vec<(String, String, u32)> = manifest
            .exports
            .iter()
            .map(|f| (f.name.clone(), f.file.clone(), f.line))
            .collect();
        for site in crate::error_paths::raise_sites(lang, &manifest.root, &exports) {
            let file = site.file.replace('\\', "/");
            error(&file, &site.export, site.line, statement(&site.text));
        }
    }
    out.errors = disambiguate(drafts)
        .into_iter()
        .map(|d| d.obligation)
        .collect();
    out
}

fn file_facts(lang: Lang, file: &str, text: &str) -> (super::facts::FileFacts, Vec<Call>) {
    if lang == Lang::Ts {
        let mut facts = ts_file::read(file, text);
        let calls = std::mem::take(&mut facts.calls);
        return (facts, calls);
    }
    let tree = crate::lang::python::parse(text);
    let facts = py_file::read(file, text, tree.as_ref(), &Default::default());
    let calls = tree.map_or_else(Vec::new, |t| outside::python_calls(text, &t));
    (facts, calls)
}

fn ported(manifest: &Manifest) -> BTreeMap<String, Vec<(String, u32, bool)>> {
    let functions = manifest
        .exports
        .iter()
        .map(|f| (&f.file, &f.name, f.line, false));
    let classes = manifest
        .classes
        .iter()
        .map(|c| (&c.file, &c.name, c.line, true));
    let mut out: BTreeMap<String, Vec<(String, u32, bool)>> = BTreeMap::new();
    for (file, name, line, class) in functions.chain(classes) {
        out.entry(file.replace('\\', "/"))
            .or_default()
            .push((name.clone(), line, class));
    }
    out
}

fn roots(
    ported: &[(String, u32, bool)],
    facts: &super::facts::FileFacts,
    text: &str,
) -> (BTreeSet<String>, Vec<String>) {
    let lines = super::facts::Lines::new(text);
    let bodies = &facts.bodies;
    let mut out = BTreeSet::new();
    let mut missing = Vec::new();
    for (name, line, class) in ported {
        let alias = facts
            .aliases
            .iter()
            .rev()
            .find(|(public, _)| public == name);
        let local = alias.map_or(name, |(_, local)| local);
        if *class {
            if !bodies.iter().any(|(owner, _)| owner == local) {
                missing.push(name.clone());
            }
            let member = format!("{local}.");
            out.extend(
                bodies
                    .iter()
                    .map(|(owner, _)| owner)
                    .filter(|owner| owner.starts_with(&member))
                    .cloned(),
            );
        } else if bodies.iter().any(|(owner, _)| owner == local) {
            out.insert(local.clone());
        } else {
            let there: Vec<String> = bodies
                .iter()
                .filter(|(_, (from, _))| u32::try_from(*from).is_ok_and(|f| lines.at(f) == *line))
                .map(|(owner, _)| owner.clone())
                .collect();
            if there.is_empty() {
                missing.push(name.clone());
            }
            out.extend(there);
        }
    }
    (out, missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_class_exported_under_another_name_brings_its_methods() {
        let text = "class Inner {\n  get() { throw new Error('x') }\n}\nexport { Inner as Box }\nexport default Inner\n";
        let facts = ts_file::read("a.ts", text);
        for name in ["Box", "default"] {
            let (found, missing) = roots(&[(name.to_string(), 1, true)], &facts, text);
            assert!(found.contains("Inner.get"), "{name}: {found:?}");
            assert_eq!(missing, Vec::<String>::new());
        }
        let text = "function api() { throw new Error('a') }\nfunction impl() { throw new Error('b') }\nexport { impl as api }\n";
        let other = ts_file::read("a.ts", text);
        let (found, _) = roots(&[("api".to_string(), 2, false)], &other, text);
        assert_eq!(found, BTreeSet::from(["impl".to_string()]));
        let (found, missing) = roots(&[("Gone".to_string(), 1, true)], &facts, text);
        assert_eq!((found.len(), missing), (0, vec!["Gone".to_string()]));
    }
}

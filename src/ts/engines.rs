use std::path::Path;

const TOOL_VERSIONS_SOURCE: &str = "`.tool-versions`";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    pub source: String,
    pub range: String,
}

pub fn wanted(root: &Path) -> Vec<Wanted> {
    let mut out = Vec::new();
    let mut add = |source: &str, range: &str| {
        let range = range.trim();
        if !range.is_empty() && !is_alias(range) {
            out.push(Wanted {
                source: source.to_string(),
                range: range.to_string(),
            });
        }
    };
    if let Ok(text) = std::fs::read_to_string(root.join("package.json"))
        && let Ok(json) =
            serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}'))
        && let Some(range) = json["engines"]["node"].as_str()
    {
        add("package.json `engines.node`", range);
    }
    for file in [".nvmrc", ".node-version"] {
        if let Ok(text) = std::fs::read_to_string(root.join(file))
            && let Some(line) = crate::lang::without_bom(&text)
                .lines()
                .map(|l| l.split('#').next().unwrap_or("").trim())
                .find(|l| !l.is_empty())
        {
            add(&format!("`{file}`"), line);
        }
    }
    for file in ["mise.toml", ".mise.toml"] {
        if let Ok(text) = std::fs::read_to_string(root.join(file))
            && let Ok(doc) = crate::lang::without_bom(&text).parse::<toml_edit::DocumentMut>()
            && let Some(node) = doc.get("tools").and_then(|t| t.get("node"))
        {
            let version = node
                .as_str()
                .map(str::to_string)
                .or_else(|| {
                    node.as_array()
                        .and_then(|a| a.get(0))
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .or_else(|| {
                    node.as_inline_table()
                        .and_then(|t| t.get("version"))
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                });
            if let Some(version) = version {
                add(&format!("`{file}` `tools.node`"), &version);
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(root.join(".tool-versions")) {
        for line in crate::lang::without_bom(&text).lines() {
            let mut words = line.split('#').next().unwrap_or("").split_whitespace();
            if matches!(words.next(), Some("nodejs" | "node")) {
                let versions: Vec<_> = words.collect();
                if versions.is_empty() {
                    continue;
                }
                if !versions.contains(&"system") && (versions.len() > 1 || !is_alias(versions[0])) {
                    out.push(Wanted {
                        source: TOOL_VERSIONS_SOURCE.to_string(),
                        range: versions.join(" || "),
                    });
                }
                break;
            }
        }
    }
    out
}

fn is_alias(range: &str) -> bool {
    let lower = range.to_ascii_lowercase();
    lower.starts_with("lts")
        || matches!(
            lower.as_str(),
            "node" | "stable" | "latest" | "current" | "system" | "iojs"
        )
}

pub fn parse_version(text: &str) -> Option<[u64; 3]> {
    let parts = partial(text.trim())?;
    (parts.len() == 3).then(|| [parts[0], parts[1], parts[2]])
}

pub fn satisfies(version: [u64; 3], range: &str) -> Option<bool> {
    let mut any = false;
    for alternative in range.split("||") {
        any |= alternative_holds(version, alternative.trim())?;
    }
    Some(any)
}

fn satisfies_tool_versions(version: [u64; 3], range: &str) -> Option<bool> {
    let mut all_readable = true;
    for alternative in range.split(" || ") {
        match alternative_holds(version, alternative) {
            Some(true) => return Some(true),
            Some(false) => {}
            None => all_readable = false,
        }
    }
    all_readable.then_some(false)
}

fn alternative_holds(v: [u64; 3], text: &str) -> Option<bool> {
    if let Some((low, high)) = text.split_once(" - ") {
        let low = partial(low.trim())?;
        let prerelease = has_prerelease(high.trim());
        let high = partial(high.trim())?;
        return Some(
            v >= pad(&low)
                && match high.len() {
                    3 if prerelease => v < pad(&high),
                    3 => v <= pad(&high),
                    0 => true,
                    _ => match bump(&high) {
                        Some(b) => v < b,
                        // No next version: nothing lies beyond the bound.
                        None => true,
                    },
                },
        );
    }
    let mut tokens: Vec<String> = Vec::new();
    let mut pending = String::new();
    for word in text.split_whitespace() {
        if word
            .chars()
            .all(|c| matches!(c, '<' | '>' | '=' | '^' | '~'))
        {
            pending.push_str(word);
        } else {
            tokens.push(format!("{pending}{word}"));
            pending.clear();
        }
    }
    if !pending.is_empty() {
        return None;
    }
    let mut holds = true;
    for token in &tokens {
        holds &= comparator_holds(v, token)?;
    }
    Some(holds)
}

fn has_prerelease(text: &str) -> bool {
    text.split('+').next().unwrap_or_default().contains('-')
}

fn comparator_holds(v: [u64; 3], token: &str) -> Option<bool> {
    let split = token
        .find(|c: char| !matches!(c, '<' | '>' | '=' | '^' | '~'))
        .unwrap_or(token.len());
    let (op, rest) = token.split_at(split);
    let p = partial(rest)?;
    let low = pad(&p);
    // A stable runtime sorts after every prerelease with the same core.
    if p.len() == 3 && v == low && has_prerelease(rest) {
        return match op {
            ">" | ">=" | "~" | "~>" | "^" => Some(true),
            "<" | "<=" | "" | "=" => Some(false),
            _ => None,
        };
    }
    Some(match op {
        ">=" => v >= low,
        ">" if p.len() == 3 => v > low,
        ">" => !p.is_empty() && bump(&p).is_some_and(|b| v >= b),
        "<" => !p.is_empty() && v < low,
        "<=" if p.len() == 3 => v <= low,
        "<=" => p.is_empty() || bump(&p).is_none_or(|b| v < b),
        "" | "=" if p.len() == 3 => v == low,
        "" | "=" => p.is_empty() || (v >= low && bump(&p).is_none_or(|b| v < b)),
        "~" | "~>" => {
            p.is_empty() || (v >= low && bump(&p[..p.len().min(2)]).is_none_or(|b| v < b))
        }
        "^" => {
            if p.is_empty() {
                true
            } else {
                let keep = p
                    .iter()
                    .position(|&n| n != 0)
                    .map_or(p.len(), |i| i + 1)
                    .min(p.len());
                v >= low && bump(&p[..keep]).is_none_or(|b| v < b)
            }
        }
        _ => return None,
    })
}

fn partial(text: &str) -> Option<Vec<u64>> {
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let text = text.split(['-', '+']).next().unwrap_or(text);
    let mut parts = Vec::new();
    if text.is_empty() {
        return Some(parts);
    }
    let components = text.split('.');
    if components.clone().count() > 3 {
        return None;
    }
    for part in components {
        if matches!(part, "x" | "X" | "*") {
            break;
        }
        parts.push(part.parse().ok()?);
    }
    Some(parts)
}

fn pad(p: &[u64]) -> [u64; 3] {
    [
        p.first().copied().unwrap_or(0),
        p.get(1).copied().unwrap_or(0),
        p.get(2).copied().unwrap_or(0),
    ]
}

/// The next version at the given partial's granularity, or `None` when the
/// boundary is unrepresentable (a `u64::MAX` component has no successor).
fn bump(p: &[u64]) -> Option<[u64; 3]> {
    let mut out = pad(p);
    match p.len() {
        0 => Some([u64::MAX; 3]),
        // The successor of a partial walks its last component up; when that
        // component is full the successor lives in an earlier one (`1.2.MAX`
        // is followed by `1.3.0`). A fully saturated prefix has no successor.
        n => {
            if out[n - 1] == u64::MAX {
                let mut carried = false;
                for i in (0..n - 1).rev() {
                    if out[i] != u64::MAX {
                        out[i] += 1;
                        for slot in out.iter_mut().skip(i + 1) {
                            *slot = 0;
                        }
                        carried = true;
                        break;
                    }
                }
                if !carried {
                    return None;
                }
            } else {
                out[n - 1] += 1;
            }
            for slot in out.iter_mut().skip(n) {
                *slot = 0;
            }
            Some(out)
        }
    }
}

pub fn mismatches(root: &Path, running: &str) -> Vec<String> {
    let Some(version) = parse_version(running) else {
        return Vec::new();
    };
    wanted(root)
        .into_iter()
        .filter_map(|w| {
            let satisfies = if w.source == TOOL_VERSIONS_SOURCE {
                satisfies_tool_versions(version, &w.range)
            } else {
                satisfies(version, &w.range)
            };
            match satisfies {
                Some(true) => None,
                Some(false) => Some(format!(
                    "this machine runs Node {} and {} asks for `{}`: `npm ci` may refuse it, and \
                 `record`, `diff`, `gate` and `bench` would run the original under another Node \
                 than the project's. Switch Node (`nvm use`, `mise use`) before recording",
                    running.trim(),
                    w.source,
                    w.range
                )),
                None => Some(format!(
                    "{} asks for Node `{}`, which this check cannot read: compare it with this \
                 machine's Node {} by hand",
                    w.source,
                    w.range,
                    running.trim()
                )),
            }
        })
        .collect()
}

pub fn check(root: &Path) -> Vec<String> {
    if wanted(root).is_empty() {
        return Vec::new();
    }
    match crate::doctor::probe("node", &["--version"]) {
        Some(running) => mismatches(root, &running),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_node_follows_prerelease() {
        for range in [">22.23.1-rc.1", ">=22.23.1-rc.1", "^22.23.1-rc.1"] {
            assert_eq!(holds("22.23.1", range), Some(true));
        }
        for range in [
            "<=22.23.1-rc.1",
            "22.23.1-rc.1",
            "20 - 22.23.1-rc.1",
            ">22.23.1+build-x",
        ] {
            assert_eq!(holds("22.23.1", range), Some(false));
        }
    }

    fn holds(v: &str, range: &str) -> Option<bool> {
        satisfies(parse_version(v).unwrap(), range)
    }

    #[test]
    fn rejects_extra_version_components() {
        assert_eq!(parse_version("v22.1.0.4"), None);
        assert_eq!(holds("v22.1.0", ">=22.1.0.4"), None);
        assert_eq!(holds("v22.1.0", "22.x.x.x"), None);
        assert_eq!(holds("v22.1.0", "22.x.x"), Some(true));
    }

    #[test]
    fn reads_npm_ranges() {
        assert_eq!(holds("v22.23.5", ">= 24.16.0"), Some(false));
        assert_eq!(holds("v24.16.0", ">= 24.16.0"), Some(true));
        assert_eq!(holds("v24.15.0", ">=24.16"), Some(false));
        assert_eq!(holds("v20.1.0", "^18 || >=20"), Some(true));
        assert_eq!(holds("v19.9.0", "^18 || >=20"), Some(false));
        assert_eq!(holds("v18.20.4", "18.x"), Some(true));
        assert_eq!(holds("v19.0.0", "18.x"), Some(false));
        assert_eq!(holds("v18.20.4", "~18.19"), Some(false));
        assert_eq!(holds("v18.19.9", "~18.19"), Some(true));
        assert_eq!(holds("v21.0.0", "20.1 - 22"), Some(true));
        assert_eq!(holds("v23.0.0", "20.1 - 22"), Some(false));
        assert_eq!(holds("v0.2.9", "^0.2.3"), Some(true));
        assert_eq!(holds("v0.3.0", "^0.2.3"), Some(false));
        assert_eq!(holds("v20.0.0", ">=18 <20"), Some(false));
        assert_eq!(holds("v18.5.0", ">18"), Some(false));
        assert_eq!(holds("v19.1.0", ">18"), Some(true));
        assert_eq!(holds("v19.1.0", ">18.0.0"), Some(true));
        assert_eq!(holds("v24.1.0", "*"), Some(true));
        assert_eq!(holds("v24.1.0", "24"), Some(true));
        assert_eq!(holds("v24.1.0", "v24.1.0"), Some(true));
        assert_eq!(holds("v24.1.1", "24.1.0"), Some(false));
        assert_eq!(holds("v24.1.0", "banana"), None);
    }

    #[test]
    fn respects_tool_versions_fallbacks() {
        let root =
            std::env::temp_dir().join(format!("ra-node-asdf-fallbacks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let versions = root.join(".tool-versions");
        std::fs::write(&versions, "nodejs 22.1.0 24.1.0 # no system fallback\n").unwrap();
        let primary = mismatches(&root, "v22.1.0");
        let fallback = mismatches(&root, "v24.1.0");
        let mismatch = mismatches(&root, "v20.1.0");

        std::fs::write(&versions, "nodejs 22.1.0 system\n").unwrap();
        let system = mismatches(&root, "v20.1.0");
        std::fs::write(root.join(".node-version"), "22.1.0").unwrap();
        let independent = mismatches(&root, "v20.1.0");
        std::fs::remove_dir_all(&root).unwrap();

        assert!(primary.is_empty(), "{primary:?}");
        assert!(fallback.is_empty(), "{fallback:?}");
        assert_eq!(mismatch.len(), 1, "{mismatch:?}");
        assert!(mismatch[0].contains("`22.1.0 || 24.1.0`"), "{mismatch:?}");
        assert!(system.is_empty(), "{system:?}");
        assert_eq!(independent.len(), 1, "{independent:?}");
    }

    #[test]
    fn tool_versions_accepts_a_known_match_with_an_unreadable_fallback() {
        let root =
            std::env::temp_dir().join(format!("ra-node-asdf-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let versions = root.join(".tool-versions");

        for pins in [
            "22.1.0 ref:main",
            "ref:main 22.1.0",
            "22.1.0 latest",
            "lts/* 22.1.0",
        ] {
            std::fs::write(&versions, format!("nodejs {pins}\n")).unwrap();
            let matching = mismatches(&root, "v22.1.0");
            assert!(matching.is_empty(), "{pins}: {matching:?}");
            let unmatched = mismatches(&root, "v20.1.0");
            assert_eq!(unmatched.len(), 1, "{pins}: {unmatched:?}");
            assert!(
                unmatched[0].contains("which this check cannot read"),
                "{pins}: {unmatched:?}"
            );
        }

        for alias in ["latest", "lts/*", "node"] {
            std::fs::write(&versions, format!("nodejs {alias}\n")).unwrap();
            assert!(mismatches(&root, "v22.1.0").is_empty(), "{alias}");
        }
        std::fs::write(&versions, "nodejs ref:main\n").unwrap();
        let unknown_only = mismatches(&root, "v22.1.0");
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(unknown_only.len(), 1, "{unknown_only:?}");
        assert!(
            unknown_only[0].contains("which this check cannot read"),
            "{unknown_only:?}"
        );
    }

    #[test]
    fn a_maximum_sized_component_does_not_overflow_the_exclusive_bound() {
        // `bump()` used `+= 1`, which overflowed on a `u64::MAX` component and
        // panicked the checker on a range like `>18446744073709551615`.
        assert_eq!(
            holds("18446744073709551615.0.0", ">18446744073709551615"),
            Some(false)
        );
        assert_eq!(
            holds("22.23.1", ">18446744073709551615"),
            Some(false),
            "a real runtime sits below the unrepresentable bound"
        );
        assert_eq!(
            holds("18446744073709551615.0.0", ">=18446744073709551615"),
            Some(true)
        );
        assert_eq!(
            holds("18446744073709551615.0.0", "18446744073709551615"),
            Some(true),
            "the partial range keeps its floor when no next major exists"
        );
    }

    #[test]
    fn an_overflowing_component_carries_into_the_earlier_one() {
        // A partial whose bound overflows in a minor or patch slot still has
        // a successor: it lives one up in an earlier component, so versions
        // below that successor stay inside the range and above it fall out.
        assert_eq!(
            holds("1.18446744073709551615.0", ">1.18446744073709551615"),
            Some(false),
            "the bound itself is excluded"
        );
        assert_eq!(
            holds("2.0.0", ">1.18446744073709551615"),
            Some(true),
            "2.0.0 is past the successor 2.0.0 of 1.MAX"
        );
        assert_eq!(
            holds("1.18446744073709551615.9", "<=1.18446744073709551615"),
            Some(true),
            "a version inside 1.MAX stays under <=1.MAX"
        );
        assert_eq!(holds("2.0.0", "<=1.18446744073709551615"), Some(false));
        assert_eq!(
            holds("1.18446744073709551615.0", "~1.18446744073709551615.0"),
            Some(true),
            "the tilde successor of 1.MAX.0 is 2.0.0, so 1.MAX.0 itself is inside"
        );
        assert_eq!(holds("2.0.0", "~1.18446744073709551615.0"), Some(false));
        assert_eq!(
            holds("0.18446744073709551615.0", "^0.18446744073709551615"),
            Some(true),
            "the caret successor of 0.MAX is 1.0.0"
        );
        assert_eq!(holds("1.0.0", "^0.18446744073709551615"), Some(false));
        assert_eq!(
            holds(
                "1.18446744073709551615.9",
                "1.18446744073709551615 - 1.18446744073709551615"
            ),
            Some(true),
            "the hyphen successor of 1.MAX is 2.0.0, so 1.MAX.9 is inside"
        );
        assert_eq!(
            holds("2.0.0", "1.18446744073709551615 - 1.18446744073709551615"),
            Some(false)
        );
        // A fully saturated prefix genuinely has no successor: everything
        // remaining stays inside the bound, as before.
        assert_eq!(
            holds(
                "18446744073709551615.18446744073709551615.18446744073709551615",
                "<=18446744073709551615"
            ),
            Some(true)
        );
    }

    #[test]
    fn reads_every_place_a_version_is_pinned_and_skips_aliases() {
        let root = std::env::temp_dir().join(format!("ra-engines-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("package.json"),
            r#"{"name":"x","engines":{"node":">= 24.16.0"}}"#,
        )
        .unwrap();
        std::fs::write(root.join(".nvmrc"), "# pinned\nv24.16.0\n").unwrap();
        std::fs::write(root.join(".node-version"), "lts/*\n").unwrap();
        std::fs::write(root.join("mise.toml"), "[tools]\nnode = \"24\"\n").unwrap();
        std::fs::write(root.join(".tool-versions"), "python 3.12\nnodejs 22.1.0\n").unwrap();
        let found: Vec<(String, String)> = wanted(&root)
            .into_iter()
            .map(|w| (w.source, w.range))
            .collect();
        let warnings = mismatches(&root, "v22.23.5\n");
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            found,
            [
                ("package.json `engines.node`".into(), ">= 24.16.0".into()),
                ("`.nvmrc`".into(), "v24.16.0".into()),
                ("`mise.toml` `tools.node`".into(), "24".into()),
                ("`.tool-versions`".into(), "22.1.0".into()),
            ]
        );
        assert_eq!(warnings.len(), 4, "{warnings:?}");
        assert!(
            warnings[0].starts_with(
                "this machine runs Node v22.23.5 and package.json `engines.node` asks for \
                 `>= 24.16.0`"
            ),
            "{}",
            warnings[0]
        );
        assert!(
            warnings[3].contains("`.tool-versions` asks for `22.1.0`"),
            "{}",
            warnings[3]
        );
    }

    #[test]
    fn version_files_saved_with_a_byte_order_mark_are_read() {
        let root = std::env::temp_dir().join(format!("ra-node-wanted-bom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".nvmrc"), "\u{feff}v18.0.0\n").unwrap();
        std::fs::write(root.join(".tool-versions"), "\u{feff}nodejs 20.1.0\n").unwrap();
        std::fs::write(
            root.join("mise.toml"),
            "\u{feff}[tools]\nnode = \"22.0.0\"\n",
        )
        .unwrap();
        let found: Vec<(String, String)> = wanted(&root)
            .into_iter()
            .map(|w| (w.source, w.range))
            .collect();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            found,
            [
                ("`.nvmrc`".into(), "v18.0.0".into()),
                ("`mise.toml` `tools.node`".into(), "22.0.0".into()),
                ("`.tool-versions`".into(), "20.1.0".into()),
            ]
        );
    }
}

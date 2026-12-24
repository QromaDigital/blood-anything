use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    pub file: PathBuf,
    pub source: &'static str,
    pub spec: String,
}

impl Requirement {
    /// Whether the Node `version` is one this file asks for; `None` when that cannot be read.
    pub fn met_by(&self, version: &str) -> Option<bool> {
        if self.source == TOOL_VERSIONS {
            satisfies_tool_versions(version, &self.spec)
        } else {
            satisfies(version, &self.spec)
        }
    }
}

const TOOL_VERSIONS: &str = ".tool-versions";

pub fn requirements(dir: &Path) -> Vec<Requirement> {
    let mut found: Vec<Requirement> = Vec::new();
    for folder in dir.ancestors() {
        for (source, name) in [
            ("engines.node", "package.json"),
            (".nvmrc", ".nvmrc"),
            (".node-version", ".node-version"),
            ("mise.toml", "mise.toml"),
            ("mise.toml", ".mise.toml"),
            (TOOL_VERSIONS, ".tool-versions"),
        ] {
            if found.iter().any(|r| r.source == source) {
                continue;
            }
            let file = folder.join(name);
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            let spec = match source {
                "engines.node" => engines_node(&text),
                "mise.toml" => mise_node(&text),
                TOOL_VERSIONS => tool_versions(&text),
                _ => version_file(&text),
            };
            if let Some(spec) = spec {
                found.push(Requirement { file, source, spec });
            }
        }
    }
    found
}

pub(crate) fn engines_node(text: &str) -> Option<String> {
    let package: Value = serde_json::from_str(crate::lang::without_bom(text)).ok()?;
    Some(package["engines"]["node"].as_str()?.trim().to_string())
}

pub(crate) fn version_file(text: &str) -> Option<String> {
    crate::lang::without_bom(text)
        .lines()
        .map(|l| l.split('#').next().unwrap_or_default().trim())
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

/// The versions `.tool-versions` lists for Node, joined with ` || `: asdf takes the first one
/// that is installed.
pub(crate) fn tool_versions(text: &str) -> Option<String> {
    crate::lang::without_bom(text).lines().find_map(|line| {
        let mut words = line.split('#').next()?.split_whitespace();
        if !matches!(words.next(), Some("nodejs" | "node")) {
            return None;
        }
        let versions: Vec<&str> = words.collect();
        (!versions.is_empty()).then(|| versions.join(" || "))
    })
}

pub(crate) fn mise_node(text: &str) -> Option<String> {
    let doc: toml_edit::DocumentMut = crate::lang::without_bom(text).parse().ok()?;
    let node = doc.get("tools")?.get("node")?;
    let first = match node.as_array() {
        Some(versions) => versions.get(0).and_then(|v| {
            v.as_str().map(str::to_string).or_else(|| {
                v.as_inline_table()?
                    .get("version")?
                    .as_str()
                    .map(str::to_string)
            })
        }),
        None => node.as_str().map(str::to_string).or_else(|| {
            node.as_table_like()?
                .get("version")?
                .as_str()
                .map(str::to_string)
        }),
    };
    first.map(|s| s.trim().to_string())
}

pub fn parse_version(text: &str) -> Option<[u64; 3]> {
    let parts = partial(text.trim())?;
    (parts.len() == 3).then(|| [parts[0], parts[1], parts[2]])
}

/// Whether a Node `version` is in an npm range; `None` when either cannot be read.
pub fn satisfies(version: &str, spec: &str) -> Option<bool> {
    let version = parse_version(version)?;
    let mut any = false;
    for alternative in spec.split("||") {
        any |= alternative_holds(version, alternative)?;
    }
    Some(any)
}

/// `satisfies` for `tool_versions`: one version that matches is enough, whatever the others are,
/// and `system` is the Node already on `PATH`.
pub(crate) fn satisfies_tool_versions(version: &str, spec: &str) -> Option<bool> {
    let version = parse_version(version)?;
    let mut all_readable = true;
    for alternative in spec.split(" || ") {
        if alternative == "system" {
            return Some(true);
        }
        match alternative_holds(version, alternative) {
            Some(true) => return Some(true),
            Some(false) => {}
            None => all_readable = false,
        }
    }
    all_readable.then_some(false)
}

fn alternative_holds(v: [u64; 3], text: &str) -> Option<bool> {
    static SPACED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let spaced = SPACED.get_or_init(|| regex::Regex::new(r"([<>=~^])\s+").unwrap());
    let text = spaced.replace_all(text, "$1");
    let words: Vec<&str> = text.split_whitespace().collect();
    if let [low, "-", high] = words[..] {
        let prerelease = has_prerelease(high);
        let (low, high) = (partial(low)?, partial(high)?);
        return Some(
            v >= pad(&low)
                && match high.len() {
                    0 => true,
                    3 if prerelease => v < pad(&high),
                    3 => v <= pad(&high),
                    // No next version: nothing lies beyond the bound.
                    _ => bump(&high).is_none_or(|b| v < b),
                },
        );
    }
    let mut holds = true;
    for word in words {
        holds &= comparator_holds(v, word)?;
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
    if rest.is_empty() {
        return None;
    }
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
    let version = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let core = version.split(['-', '+']).next()?;
    let components: Vec<&str> = core.split('.').collect();
    if components.len() > 3 {
        return None;
    }
    let mut parts = Vec::new();
    let mut wildcard = false;
    for part in components {
        if matches!(part, "x" | "X" | "*") {
            wildcard = true;
            continue;
        }
        let number = part.parse().ok()?;
        // What follows a wildcard is read, so that `2.x.bad` is refused, and does not count.
        if !wildcard {
            parts.push(number);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_read_as_npm_reads_them() {
        let cases = [
            (">= 24.16.0", "v24.16.0", true),
            (">= 24.16.0", "v22.23.5", false),
            (">=24.16.0", "v25.0.0", true),
            ("^18 || >=20", "v19.1.0", false),
            ("^18 || >=20", "v18.20.1", true),
            ("^18 || >=20", "v24.15.0", true),
            (">=18.0.0 <22", "v21.9.9", true),
            (">=18.0.0 <22", "v22.0.0", false),
            ("20.x", "v20.11.1", true),
            ("20.x", "v21.0.0", false),
            ("~20.1", "v20.1.9", true),
            ("~20.1", "v20.2.0", false),
            ("24", "v24.15.0", true),
            ("24", "v25.0.0", false),
            ("v24.16.0", "v24.16.0", true),
            ("v24.16.0", "v24.16.1", false),
            ("24.16", "v24.16.3", true),
            ("1.2.3 - 2.3", "v2.3.9", true),
            ("1.2.3 - 2.3", "v2.4.0", false),
            ("1.2.3 - 2.3.4", "v2.3.4", true),
            ("*", "v1.0.0", true),
            ("", "v1.0.0", true),
            (">20", "v20.9.0", false),
            (">20", "v21.0.0", true),
            ("<=20", "v20.9.0", true),
            ("<=20", "v21.0.0", false),
            ("^0.2.3", "v0.2.9", true),
            ("^0.2.3", "v0.3.0", false),
            ("^0.0.3", "v0.0.4", false),
            ("^22.6.0", "v22.23.5", true),
            ("^22.6.0", "v23.0.0", false),
        ];
        for (spec, version, want) in cases {
            assert_eq!(
                satisfies(version, spec),
                Some(want),
                "{version} in `{spec}`"
            );
        }
        assert_eq!(satisfies("v24.0.0", "lts/iron"), None);
        assert_eq!(satisfies("v24.0.0", "node"), None);
        assert_eq!(satisfies("not a version", "24"), None);
    }

    #[test]
    fn hyphen_ranges_allow_extra_whitespace() {
        assert_eq!(satisfies("v2.3.4", "1.2.3 - x.x"), Some(true));
        assert_eq!(satisfies("v2.3.4", "1.2.3 - 2.x.bad"), None);
        assert_eq!(satisfies("v2.3.4", "1.2.3 - 2.x.4.5"), None);
        assert_eq!(satisfies("v2.3.4", "1.2.3  -  2.3.4"), Some(true));
        assert_eq!(satisfies("v2.3.4", "1.2.3\t-\t2.3.4"), Some(true));
        assert_eq!(satisfies("v2.3.4", "1.2.3\t-\t-"), None);
        assert_eq!(satisfies("v20.0.0", "1.2.3\t-\t-bogus"), None);
        assert_eq!(satisfies("v20.0.0", "-bogus\t-\t999"), None);
        assert_eq!(satisfies("v20.0.0", "1.2.3\t-\t--"), None);
        assert_eq!(satisfies("v20.0.0", "1.2.3\t-\t-1"), None);
        assert_eq!(satisfies("v20.0.0", "1.2.3\t-\t*"), Some(true));
        assert_eq!(satisfies("v20.0.0", "1.2.3\t-\tx"), Some(true));
        assert_eq!(satisfies("v20.0.0", "1.2.3\t-\tX"), Some(true));
        assert_eq!(satisfies("v2.3.4", "1.2.3 - 2.3.4 <3"), None);
    }

    #[test]
    fn the_nearest_file_of_each_kind_is_read() {
        let root = std::env::temp_dir().join(format!("ra-node-engines-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let inner = root.join("packages").join("a");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(
            root.join("package.json"),
            r#"{"engines": {"node": ">= 24.16.0"}}"#,
        )
        .unwrap();
        std::fs::write(inner.join("package.json"), r#"{"name": "a"}"#).unwrap();
        std::fs::write(root.join(".nvmrc"), "# pinned\nv24.16.0\n").unwrap();
        std::fs::write(root.join("mise.toml"), "[tools]\nnode = \"22\"\n").unwrap();
        let found = requirements(&inner);
        std::fs::remove_dir_all(&root).unwrap();
        let got: Vec<(&str, &str)> = found.iter().map(|r| (r.source, r.spec.as_str())).collect();
        assert_eq!(
            got,
            [
                ("engines.node", ">= 24.16.0"),
                (".nvmrc", "v24.16.0"),
                ("mise.toml", "22")
            ]
        );
        assert_eq!(found[0].file, root.join("package.json"));
    }

    #[test]
    fn mise_reads_a_string_a_list_and_a_table() {
        assert_eq!(mise_node("[tools]\nnode = \"24\"\n").as_deref(), Some("24"));
        assert_eq!(
            mise_node("[tools]\nnode = [\"22\", \"20\"]\n").as_deref(),
            Some("22")
        );
        assert_eq!(
            mise_node("[tools]\nnode = { version = \"24.1\" }\n").as_deref(),
            Some("24.1")
        );
        assert_eq!(
            mise_node("[tools.node]\nversion = \"23\"\n").as_deref(),
            Some("23")
        );
        assert_eq!(mise_node("[tools]\npython = \"3\"\n"), None);
        assert_eq!(
            mise_node("\u{feff}[tools]\nnode = \"24\"\n").as_deref(),
            Some("24")
        );
    }

    #[test]
    fn version_files_saved_with_a_byte_order_mark_are_read() {
        let root = std::env::temp_dir().join(format!("ra-node-bom-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(".nvmrc"), "\u{feff}v18.0.0\n").unwrap();
        let found = requirements(&root);
        std::fs::remove_dir_all(&root).unwrap();
        let spec = found
            .iter()
            .find(|r| r.source == ".nvmrc")
            .unwrap()
            .spec
            .as_str();
        assert_eq!(spec, "v18.0.0");
        assert_eq!(satisfies("v18.0.0", spec), Some(true));
    }

    fn holds(version: &str, range: &str) -> Option<bool> {
        satisfies(version, range)
    }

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
    fn a_range_that_is_not_one_is_unreadable() {
        for range in ["-", "-rc.1", "v", ">", ">=20 <", "20 -", "2.x.bad"] {
            assert_eq!(holds("22.23.1", range), None, "{range}");
        }
    }

    #[test]
    fn tool_versions_is_read_from_the_nearest_folder() {
        let root = std::env::temp_dir().join(format!("ra-node-asdf-near-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let inner = root.join("packages").join("a");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(
            root.join(".tool-versions"),
            "python 3.12\nnodejs 22.1.0 24.1.0 # two\n",
        )
        .unwrap();
        let outer = requirements(&inner);
        std::fs::write(inner.join(".tool-versions"), "nodejs 20.1.0 system\n").unwrap();
        let nearest = requirements(&inner);
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(outer.len(), 1, "{outer:?}");
        assert_eq!(outer[0].file, root.join(".tool-versions"));
        assert_eq!(outer[0].spec, "22.1.0 || 24.1.0");
        assert_eq!(outer[0].met_by("v24.1.0"), Some(true));
        assert_eq!(outer[0].met_by("v20.1.0"), Some(false));
        assert_eq!(nearest.len(), 1, "{nearest:?}");
        assert_eq!(
            nearest[0].met_by("v18.0.0"),
            Some(true),
            "system is any Node"
        );
    }
}

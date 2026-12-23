use std::path::{Path, PathBuf};

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    pub file: PathBuf,
    pub source: &'static str,
    pub spec: String,
}

pub fn requirements(dir: &Path) -> Vec<Requirement> {
    let mut found: Vec<Requirement> = Vec::new();
    for folder in dir.ancestors() {
        for (source, name) in [
            ("engines.node", "package.json"),
            (".nvmrc", ".nvmrc"),
            (".node-version", ".node-version"),
            ("mise.toml", "mise.toml"),
            ("mise.toml", ".mise.toml"),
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

fn version_file(text: &str) -> Option<String> {
    crate::lang::without_bom(text)
        .lines()
        .map(|l| l.split('#').next().unwrap_or_default().trim())
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

fn mise_node(text: &str) -> Option<String> {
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

type Version = (u64, u64, u64);

#[derive(Debug, Clone, Copy)]
enum Bound {
    Ge(Version),
    Gt(Version),
    Le(Version),
    Lt(Version),
}

impl Bound {
    fn holds(self, v: Version) -> bool {
        match self {
            Bound::Ge(b) => v >= b,
            Bound::Gt(b) => v > b,
            Bound::Le(b) => v <= b,
            Bound::Lt(b) => v < b,
        }
    }
}

pub fn parse_version(text: &str) -> Option<Version> {
    let parts = partial(text)?;
    (parts.len() == 3).then(|| (parts[0], parts[1], parts[2]))
}

fn partial(text: &str) -> Option<Vec<u64>> {
    let text = text.trim();
    if text == "-" {
        return None;
    }
    let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let text = text.split(['+', '-']).next().unwrap_or_default();
    let mut parts = Vec::new();
    if text.is_empty() {
        return Some(parts);
    }
    for part in text.split('.') {
        if matches!(part, "x" | "X" | "*") {
            break;
        }
        if parts.len() == 3 {
            return None;
        }
        parts.push(part.parse().ok()?);
    }
    Some(parts)
}

fn hyphen_endpoint(text: &str) -> Option<Vec<u64>> {
    let text = text.trim();
    let version = text.strip_prefix(['v', 'V']).unwrap_or(text);
    let core = version.split(['+', '-']).next()?;
    for (index, part) in core.split('.').enumerate() {
        if index >= 3
            || part.is_empty()
            || !(matches!(part, "x" | "X" | "*") || part.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
    }
    partial(text)
}

fn fill(p: &[u64]) -> Version {
    (
        p.first().copied().unwrap_or(0),
        p.get(1).copied().unwrap_or(0),
        p.get(2).copied().unwrap_or(0),
    )
}

fn above(p: &[u64]) -> Version {
    match p.len() {
        1 => (p[0] + 1, 0, 0),
        2 => (p[0], p[1] + 1, 0),
        _ => fill(p),
    }
}

fn simple(token: &str) -> Option<Vec<Bound>> {
    let (op, rest) = [">=", "<=", "~>", ">", "<", "=", "~", "^"]
        .iter()
        .find_map(|op| token.strip_prefix(op).map(|rest| (*op, rest)))
        .unwrap_or(("", token));
    let p = partial(rest)?;
    let exact = p.len() == 3;
    let f = fill(&p);
    let none = Bound::Lt((0, 0, 0));
    Some(match op {
        _ if p.is_empty() => match op {
            ">" | "<" => vec![none],
            _ => Vec::new(),
        },
        "" | "=" if exact => vec![Bound::Ge(f), Bound::Le(f)],
        "" | "=" => vec![Bound::Ge(f), Bound::Lt(above(&p))],
        ">=" => vec![Bound::Ge(f)],
        ">" if exact => vec![Bound::Gt(f)],
        ">" => vec![Bound::Ge(above(&p))],
        "<" => vec![Bound::Lt(f)],
        "<=" if exact => vec![Bound::Le(f)],
        "<=" => vec![Bound::Lt(above(&p))],
        "~" | "~>" if p.len() == 1 => vec![Bound::Ge(f), Bound::Lt((p[0] + 1, 0, 0))],
        "~" | "~>" => vec![Bound::Ge(f), Bound::Lt((p[0], p[1] + 1, 0))],
        _ => {
            let upper = if p[0] > 0 || p.len() == 1 {
                (p[0] + 1, 0, 0)
            } else if p[1] > 0 || p.len() == 2 {
                (0, p[1] + 1, 0)
            } else {
                (0, 0, p[2] + 1)
            };
            vec![Bound::Ge(f), Bound::Lt(upper)]
        }
    })
}

fn range(text: &str) -> Option<Vec<Bound>> {
    static SPACED: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let spaced = SPACED.get_or_init(|| regex::Regex::new(r"(>=|<=|~>|>|<|=|~|\^)\s+").unwrap());
    let text = spaced.replace_all(text.trim(), "$1");
    let mut words = text.split_whitespace();
    if let (Some(low), Some("-"), Some(high), None) =
        (words.next(), words.next(), words.next(), words.next())
    {
        let (low, high) = (hyphen_endpoint(low)?, hyphen_endpoint(high)?);
        let mut bounds = vec![Bound::Ge(fill(&low))];
        match high.len() {
            0 => {}
            3 => bounds.push(Bound::Le(fill(&high))),
            _ => bounds.push(Bound::Lt(above(&high))),
        }
        return Some(bounds);
    }
    let mut bounds = Vec::new();
    for token in text.split_whitespace() {
        bounds.extend(simple(token)?);
    }
    Some(bounds)
}

pub fn satisfies(version: &str, spec: &str) -> Option<bool> {
    let v = parse_version(version)?;
    let mut any = false;
    for alternative in spec.split("||") {
        let bounds = range(alternative)?;
        any |= bounds.iter().all(|b| b.holds(v));
    }
    Some(any)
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
}

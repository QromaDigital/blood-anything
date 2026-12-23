//! Likely personal data and keys in the inputs a person supplied: which kinds, in how many cases,
//! and never a value. Nothing here can say that a recording holds none.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use toml_edit::DocumentMut;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    EmailAddress,
    CardNumber,
    PrivateKey,
    AccessKey,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Kind::EmailAddress => "an email address",
            Kind::CardNumber => "a card number",
            Kind::PrivateKey => "a private key",
            Kind::AccessKey => "an access key",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Found {
    pub cases: usize,
    pub kinds: BTreeMap<Kind, usize>,
    pub warning: String,
}

impl Found {
    fn count(cases: impl IntoIterator<Item = BTreeSet<Kind>>) -> Option<Found> {
        let mut total = 0;
        let mut kinds: BTreeMap<Kind, usize> = BTreeMap::new();
        for found in cases.into_iter().filter(|found| !found.is_empty()) {
            total += 1;
            for kind in found {
                *kinds.entry(kind).or_default() += 1;
            }
        }
        (total > 0).then(|| {
            let listed: Vec<String> = kinds
                .iter()
                .map(|(kind, n)| format!("{} in {n}", kind.name()))
                .collect();
            let warning = format!(
                "{} recorded from the inputs you supplied {} what looks like personal data or a \
                 key: {}. The recording is meant to be committed. If it is real, replace it in \
                 your inputs with made-up values (addresses at example.com) and record again. \
                 Only common forms of these four are looked for: email addresses, card numbers, \
                 private keys and access keys",
                crate::report::count(total, "case"),
                if total == 1 { "holds" } else { "hold" },
                listed.join(", ")
            );
            Found {
                cases: total,
                kinds,
                warning,
            }
        })
    }
}

static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)([a-z0-9._%+'-]*[a-z0-9_+-])(?:@|%40)((?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+(?:[a-z]{2,}|xn--[a-z0-9-]+))",
    )
    .expect("the email pattern")
});
static CARD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"[0-9]{14,16}|[0-9]{4} [0-9]{4} [0-9]{4} [0-9]{4}|[0-9]{4}-[0-9]{4}-[0-9]{4}-[0-9]{4}|[0-9]{4} [0-9]{6} [0-9]{4,5}|[0-9]{4}-[0-9]{6}-[0-9]{4,5}",
    )
    .expect("the card pattern")
});
static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY(?: BLOCK)?-----")
        .expect("the private key pattern")
});
static ACCESS_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:(?:AKIA|ASIA)[A-Z0-9]{16}|gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{22,}|glpat-[A-Za-z0-9_-]{20,}|npm_[A-Za-z0-9]{36}|[sr]k_live_[A-Za-z0-9]{16,}|sk-(?:ant|proj)-[A-Za-z0-9_-]{20,}|xox[abeoprs]-[A-Za-z0-9-]{10,}|AIza[A-Za-z0-9_-]{35})",
    )
    .expect("the access key pattern")
});

const FILE_ENDINGS: [&str; 22] = [
    "avif", "css", "gif", "html", "ico", "jpeg", "jpg", "js", "json", "jsx", "md", "mjs", "pdf",
    "png", "scss", "svg", "ts", "tsx", "txt", "webp", "xml", "yml",
];

fn reserved_domain(domain: &str) -> bool {
    let domain = domain.to_ascii_lowercase();
    let labels: Vec<&str> = domain.split('.').collect();
    let last = labels.last().copied().unwrap_or_default();
    if matches!(last, "example" | "test" | "invalid" | "localhost" | "local") {
        return true;
    }
    labels.len() >= 2
        && labels[labels.len() - 2] == "example"
        && matches!(last, "com" | "net" | "org" | "edu")
}

fn email(text: &str) -> bool {
    EMAIL.captures_iter(text).any(|found| {
        let (Some(local), Some(domain)) = (found.get(1), found.get(2)) else {
            return false;
        };
        let name = domain.as_str().to_ascii_lowercase();
        let mut labels = name.split('.');
        let first = labels.next().unwrap_or_default();
        let second = labels.next().unwrap_or_default();
        let digits = |label: &str| !label.is_empty() && label.bytes().all(|b| b.is_ascii_digit());
        let version = digits(first) && second.starts_with(|c: char| c.is_ascii_digit());
        let file = name
            .rsplit('.')
            .next()
            .is_some_and(|end| FILE_ENDINGS.contains(&end));
        let placeholder = local.len() == 1 && first.len() == 1;
        let in_address = text[..local.start()]
            .rsplit(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>'))
            .next()
            .and_then(|before| before.rsplit_once("://"))
            .is_some_and(|(_, rest)| !rest.contains(['/', '?', '#']));
        !(reserved_domain(&name)
            || version
            || file
            || placeholder
            || in_address
            || local.as_str().eq_ignore_ascii_case("git"))
    })
}

fn check_digit(digits: &[u8]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, d)| {
            let d = u32::from(d - b'0');
            match i % 2 {
                0 => d,
                _ if d > 4 => d * 2 - 9,
                _ => d * 2,
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

fn card_network(digits: &str) -> bool {
    let prefix = |n: usize| digits[..n].parse::<u32>().unwrap_or(0);
    match digits.len() {
        14 => matches!(prefix(3), 300..=305) || matches!(prefix(2), 36 | 38 | 39),
        15 => matches!(prefix(2), 34 | 37),
        16 => {
            prefix(1) == 4
                || matches!(prefix(2), 51..=55 | 62 | 65)
                || matches!(prefix(3), 644..=649)
                || matches!(prefix(4), 2221..=2720 | 3528..=3589 | 6011)
        }
        _ => false,
    }
}

fn card(text: &str) -> bool {
    let joined = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_');
    CARD.find_iter(text).any(|found| {
        let before = text[..found.start()].chars().next_back();
        let mut after = text[found.end()..].chars();
        let ends = match after.next() {
            Some('.' | '-') => !after.next().is_some_and(char::is_alphanumeric),
            next => !next.is_some_and(joined),
        };
        let digits: String = found
            .as_str()
            .chars()
            .filter(char::is_ascii_digit)
            .collect();
        !before.is_some_and(joined)
            && ends
            && card_network(&digits)
            && check_digit(digits.as_bytes())
    })
}

fn in_text(text: &str, found: &mut BTreeSet<Kind>) {
    for (kind, present) in [
        (Kind::EmailAddress, email(text)),
        (Kind::CardNumber, card(text)),
        (Kind::PrivateKey, PRIVATE_KEY.is_match(text)),
        (Kind::AccessKey, ACCESS_KEY.is_match(text)),
    ] {
        if present {
            found.insert(kind);
        }
    }
}

fn in_value(value: &Value, found: &mut BTreeSet<Kind>) {
    match value {
        Value::String(text) => in_text(text, found),
        Value::Number(n) if card(&n.to_string()) => {
            found.insert(Kind::CardNumber);
        }
        Value::Array(items) => items.iter().for_each(|item| in_value(item, found)),
        Value::Object(fields) => {
            for (key, item) in fields {
                in_text(key, found);
                in_value(item, found);
            }
        }
        _ => {}
    }
}

pub(crate) fn likely(text: &str) -> bool {
    let mut found = BTreeSet::new();
    in_text(text, &mut found);
    !found.is_empty()
}

pub(crate) fn supplied(case: &Value) -> bool {
    use crate::inputs::{BOUNDARY, DOMAIN};
    use crate::reach::SEARCH;
    case[crate::recording::FROM]["source"]
        .as_str()
        .is_some_and(|source| ![BOUNDARY, DOMAIN, SEARCH, "fuzz", "generated"].contains(&source))
}

pub fn in_cases(cases: &[Value]) -> Option<Found> {
    Found::count(cases.iter().filter(|case| supplied(case)).map(|case| {
        let mut found = BTreeSet::new();
        for field in ["args", "kwargs", "ctor", "calls"] {
            in_value(&case[field], &mut found);
        }
        found
    }))
}

fn in_item(item: &toml_edit::Item, found: &mut BTreeSet<Kind>) {
    if let Some(text) = item.as_str() {
        in_text(text, found);
    } else if let Some(items) = item.as_array() {
        for value in items {
            in_item(&toml_edit::Item::Value(value.clone()), found);
        }
    } else if let Some(table) = item.as_table_like() {
        for (key, item) in table.iter() {
            in_text(key, found);
            in_item(item, found);
        }
    }
}

fn in_files(path: &Path, found: &mut BTreeSet<Kind>) -> std::io::Result<()> {
    let kind = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta.file_type(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if kind.is_dir() {
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            in_text(&entry.file_name().to_string_lossy(), found);
            in_files(&entry.path(), found)?;
        }
    } else if kind.is_file() {
        in_text(&String::from_utf8_lossy(&std::fs::read(path)?), found);
    }
    Ok(())
}

fn in_app_case(dir: &Path, name: &str) -> anyhow::Result<BTreeSet<Kind>> {
    let text = std::fs::read_to_string(dir.join(format!("{name}.toml")))?;
    let doc: DocumentMut = text.parse()?;
    let mut found = BTreeSet::new();
    if let Some(request) = doc.get("request") {
        in_item(request, &mut found);
        if let crate::http::RecordedBody::Bytes(body) =
            crate::http::recorded_request(name, &text)?.body
        {
            in_text(&String::from_utf8_lossy(&body), &mut found);
        }
        return Ok(found);
    }
    for field in ["args", "stdin", "env"] {
        if let Some(item) = doc.get(field) {
            in_item(item, &mut found);
        }
    }
    for ext in ["stdin", "in"] {
        in_files(&dir.join(format!("{name}.{ext}")), &mut found)?;
    }
    Ok(found)
}

pub fn in_app_recording(outcome: &mut crate::app::RecordOutcome) -> Option<Found> {
    for label in &mut outcome.duplicate_inputs {
        if likely(label) {
            let repeats = label.rfind(" (").map_or("", |at| &label[at..]);
            *label = format!("an input with likely personal data or a key{repeats}");
        }
    }
    if outcome.inputs == 0 {
        return None;
    }
    let mut unread = 0;
    let cases: Vec<BTreeSet<Kind>> = outcome
        .recorded
        .iter()
        .filter(|name| outcome.supplied.contains(name))
        .filter_map(|name| {
            in_app_case(&outcome.dir, name)
                .inspect_err(|_| unread += 1)
                .ok()
        })
        .collect();
    if unread > 0 {
        eprintln!(
            "warning: {} could not be read back, so whether the inputs hold personal data is \
             unknown there",
            crate::report::count(unread, "recorded case")
        );
    }
    Found::count(cases)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kinds(text: &str) -> Vec<Kind> {
        let mut found = BTreeSet::new();
        in_text(text, &mut found);
        found.into_iter().collect()
    }

    fn key(prefix: &str, n: usize) -> String {
        format!(
            "{prefix}{}",
            "A1b2C3d4E5".repeat(n / 10 + 1)[..n].to_owned()
        )
    }

    #[test]
    fn each_kind_is_seen_where_people_write_it() {
        for text in [
            "erika@corp-mail.com",
            "Erika <erika.m+shop@mail.corp.co.uk>, hello",
            "mailto:erika@corp.com",
            "https://shop.io/unsubscribe?email=erika@corp.com",
            "/users/erika%40corp.com",
            "{\"email\":\"ERIKA@CORP.COM\"}",
            "10001@163.com",
        ] {
            assert_eq!(kinds(text), [Kind::EmailAddress], "{text}");
        }
        for text in [
            "4111111111111111",
            "card 4111 1111 1111 1111.",
            "5500-0000-0000-0004,ok",
            "3782 822463 10005",
            "number=6011111111111117;",
        ] {
            assert_eq!(kinds(text), [Kind::CardNumber], "{text}");
        }
        for name in ["", "RSA ", "OPENSSH ", "ENCRYPTED "] {
            let text = format!("x\n-----BEGIN {name}PRIVATE{}KEY-----\nMII", " ");
            assert_eq!(kinds(&text), [Kind::PrivateKey], "{text}");
        }
        for text in [
            key("AKIA", 16).to_uppercase(),
            key("ghp_", 36),
            key("github_pat_", 30),
            format!("Bearer {}", key("sk_live_", 24)),
            key("sk-ant-", 30),
            key("xoxb-", 20),
            key("AIza", 35),
        ] {
            assert_eq!(kinds(&text), [Kind::AccessKey], "{text}");
        }
    }

    #[test]
    fn text_that_only_looks_similar_is_left_alone() {
        for text in [
            "user@example.com",
            "User@Mail.EXAMPLE.org",
            "a@shop.test",
            "a@b.com",
            "git@github.com:org/repo.git",
            "ssh://deploy@host.corp.com/repo",
            "postgres://app:secret@db.corp.com/main",
            "logo@2x.png",
            "lodash@4.17.21",
            "pkg@1.0.0-beta.rc",
            "@scope/name",
            "a @ b.com",
            "4111111111111112",
            "4111 1111 1111 1112",
            "1234567890123452",
            "1672552800000",
            "4398046511105",
            "4043406815764702962",
            "9007199254740993",
            "id-4111111111111111",
            "0.4111111111111111",
            "4111111111111111.5",
            "4111-1111 1111-1111",
            concat!("disk-", "ant-0123456789012345678901"),
            "sk_test_0123456789012345678901",
            "-----BEGIN PUBLIC KEY-----",
            "-----BEGIN CERTIFICATE-----",
            "",
        ] {
            assert_eq!(kinds(text), [], "{text}");
        }
    }

    #[test]
    fn only_supplied_cases_count_and_the_warning_holds_no_value() {
        let cases = [
            json!({"fn": "f", "args": ["erika@corp.com 4111 1111 1111 1111"], "ok": 1, "from": {"source": "inputs", "line": 1}}),
            json!({"fn": "f", "args": [{"to": ["bob@corp.com"]}], "ok": 1, "from": {"source": "tests"}}),
            json!({"class": "C", "ctor": [4111111111111111u64], "calls": [], "from": {"source": "shadow"}}),
            json!({"fn": "f", "args": ["ann@corp.com"], "ok": 1}),
            json!({"fn": "f", "args": ["ann@corp.com"], "ok": 1, "from": {"source": "boundary"}}),
            json!({"fn": "f", "args": ["x"], "ok": "ann@corp.com", "from": {"source": "inputs"}}),
            json!({"fn": "f", "args": ["ann@corp.com"], "ok": 1, "from": {"source": "search"}}),
        ];
        let found = in_cases(&cases).unwrap();
        assert_eq!(found.cases, 3);
        assert_eq!(
            serde_json::to_value(&found.kinds).unwrap(),
            json!({"email_address": 2, "card_number": 2})
        );
        assert!(
            found
                .warning
                .contains("an email address in 2, a card number in 2"),
            "{}",
            found.warning
        );
        for value in ["erika", "bob", "4111", "corp"] {
            assert!(!found.warning.contains(value), "{}", found.warning);
        }
        assert_eq!(in_cases(&cases[3..]), None);
    }
}

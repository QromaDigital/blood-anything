//! Inputs for an outcome no recorded input reached yet, made from one that came close: the values
//! both sides of the condition had on that input say what to change.

use std::borrow::Cow;
use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::sites::{Site, Test};
use crate::boundaries::{Literal, Step, at, at_mut};
use crate::harness::Rng;

const MAX_PLACES: usize = 40;
const MAX_TEXT: usize = 300;
const MAX_LIST: usize = 300;
const MAX_ITEMS: usize = 16;
const SAMPLES: usize = 8;

struct Place {
    path: Vec<Step>,
}

/// The values inside a list of arguments that a search may change.
fn places(args: &Value, fixed: &dyn Fn(usize) -> bool) -> Vec<Place> {
    let mut out = Vec::new();
    for (i, v) in args.as_array().into_iter().flatten().enumerate() {
        if !fixed(i) {
            collect(v, &mut vec![Step::Index(i)], &mut out);
        }
    }
    out.truncate(MAX_PLACES);
    out
}

fn collect(v: &Value, path: &mut Vec<Step>, out: &mut Vec<Place>) {
    if out.len() >= MAX_PLACES {
        return;
    }
    out.push(Place { path: path.clone() });
    match v {
        Value::Array(items) => {
            let last = items.len().saturating_sub(1);
            for i in [0, 1, last].into_iter().collect::<BTreeSet<_>>() {
                if let Some(item) = items.get(i) {
                    path.push(Step::Index(i));
                    collect(item, path, out);
                    path.pop();
                }
            }
        }
        Value::Object(o) if !o.keys().any(|k| k.starts_with('$')) => {
            for (k, item) in o {
                path.push(Step::Key(k.clone()));
                collect(item, path, out);
                path.pop();
            }
        }
        _ => {}
    }
}

pub(crate) struct Goal<'a> {
    pub site: &'a Site,
    pub operands: &'a [Value],
    /// The value switched on, for a `case`.
    pub subject: Option<&'a Value>,
}

pub(crate) struct Source<'a> {
    pub constants: &'a [Literal],
    /// Whether a text of the source may become an input.
    pub texts: bool,
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::Object(o) => o.get("$float").and_then(Value::as_f64).or_else(|| {
            o.get("$bigint")
                .and_then(Value::as_str)
                .and_then(|s| s.parse().ok())
        }),
        _ => None,
    }
}

/// `x` written the way `like` is: an integer stays one, a BigInt stays one.
fn written(x: f64, like: &Value) -> Option<Value> {
    if !x.is_finite() {
        return None;
    }
    let whole = x.fract() == 0.0 && x.abs() < 9.0e15;
    match like {
        Value::Number(n) if n.is_f64() => Some(crate::boundaries::float(x)),
        Value::Number(_) if whole => Some(json!(x as i64)),
        Value::Object(o) if o.contains_key("$bigint") && whole => {
            Some(json!({ "$bigint": (x as i64).to_string() }))
        }
        Value::Object(o) if o.contains_key("$float") => Some(json!(x)),
        _ => None,
    }
}

fn items(v: &Value) -> Option<&Vec<Value>> {
    v.get("$items").and_then(Value::as_array)
}

fn chars(s: &str) -> Vec<char> {
    s.chars().collect()
}

fn resized(v: &Value, n: usize) -> Option<Value> {
    match v {
        Value::String(s) if n <= MAX_TEXT => {
            let given = chars(s);
            let last = given.last().copied().unwrap_or('a');
            let out: String = (0..n)
                .map(|i| given.get(i).copied().unwrap_or(last))
                .collect();
            Some(json!(out))
        }
        Value::Array(list) if n <= MAX_LIST && !list.is_empty() => {
            Some(list.iter().cycle().take(n).cloned().collect())
        }
        _ => None,
    }
}

fn size(v: &Value) -> Option<usize> {
    match v {
        Value::String(s) => Some(s.encode_utf16().count()),
        Value::Array(a) => Some(a.len()),
        _ => None,
    }
}

fn text_replaced(s: &str, from: &str, to: &str) -> Vec<String> {
    if from.is_empty() {
        return vec![to.to_string(), format!("{s}{to}"), format!("{to}{s}")];
    }
    let mut out = Vec::new();
    for at in [s.find(from), s.rfind(from)].into_iter().flatten() {
        out.push(format!("{}{to}{}", &s[..at], &s[at + from.len()..]));
    }
    out
}

/// What to put at a place holding `here`, given that the condition compared `have` with `other`.
fn towards(here: &Value, have: &Value, other: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    if let (Some(a), Some(b)) = (number(have), number(other)) {
        let steps = [0.0, 1.0, -1.0];
        if let Some(x) = number(here) {
            for step in steps {
                out.extend(written(b + step, here).filter(|_| x == a));
            }
            for step in steps {
                out.extend(written(x + (b - a) + step, here));
                out.extend(written(x - (b - a) + step, here));
            }
            if a != 0.0 && x != 0.0 {
                let scaled = x * (b / a);
                out.extend(written(scaled, here));
                out.extend(written(scaled.ceil() + 1.0, here));
                out.extend(written(scaled.floor() - 1.0, here));
            }
        }
        if size(here).is_some_and(|n| n as f64 == a) && b.fract() == 0.0 {
            for step in steps {
                if b + step >= 0.0 {
                    out.extend(resized(here, (b + step) as usize));
                }
            }
        }
        if let Value::String(s) = here {
            for step in steps {
                for t in text_replaced(s, &a.to_string(), &(b + step).to_string()) {
                    out.push(json!(t));
                }
            }
        }
    }
    if let (Value::String(s), Value::String(a), Value::String(b)) = (here, have, other) {
        if s.contains(a.as_str()) {
            out.extend(text_replaced(s, a, b).into_iter().map(Value::String));
        } else if s.to_lowercase() == a.to_lowercase() {
            out.push(json!(b));
        }
    }
    if here == have && matches!(other, Value::Bool(_) | Value::Null) {
        out.push(other.clone());
    }
    out
}

/// Texts a regular expression accepts, or `None` when it is not read.
fn samples(pattern: &str, rng: &mut Rng) -> Option<Vec<String>> {
    let hir = regex_syntax::Parser::new().parse(pattern).ok()?;
    let mut out: Vec<String> = Vec::new();
    for turn in 0..SAMPLES * 2 {
        let mut text = String::new();
        sample(&hir, turn, rng, &mut text);
        if text.len() <= MAX_TEXT && !out.contains(&text) {
            out.push(text);
        }
    }
    out.truncate(SAMPLES);
    Some(out)
}

fn sample(hir: &regex_syntax::hir::Hir, turn: usize, rng: &mut Rng, out: &mut String) {
    use regex_syntax::hir::{Class, HirKind};
    if out.len() > MAX_TEXT {
        return;
    }
    match hir.kind() {
        HirKind::Literal(l) => out.push_str(&String::from_utf8_lossy(&l.0)),
        HirKind::Class(Class::Unicode(c)) => {
            let ranges = c.ranges();
            let ascii: Vec<char> = ranges
                .iter()
                .flat_map(|r| r.start()..=r.end().min('\u{7e}'))
                .filter(|c| !c.is_ascii_control())
                .take(96)
                .collect();
            if let Some(c) = ascii
                .get(rng.below(ascii.len()))
                .copied()
                .or_else(|| ranges.first().map(|r| r.start()))
            {
                out.push(c);
            }
        }
        HirKind::Class(Class::Bytes(c)) => {
            if let Some(r) = c.ranges().first() {
                out.push(char::from(r.start()));
            }
        }
        HirKind::Repetition(r) => {
            let cap = r.min.saturating_add(3);
            let most = r.max.unwrap_or(cap).min(cap);
            let n = r.min + rng.below((most - r.min) as usize + 1) as u32;
            for _ in 0..n.min(MAX_TEXT as u32 + 1) {
                sample(&r.sub, turn, rng, out);
            }
        }
        HirKind::Capture(c) => sample(&c.sub, turn, rng, out),
        HirKind::Concat(parts) => parts.iter().for_each(|p| sample(p, turn, rng, out)),
        HirKind::Alternation(parts) => sample(&parts[turn % parts.len()], turn, rng, out),
        HirKind::Empty | HirKind::Look(_) => {}
    }
}

/// Values for the place holding `here` that the condition itself asks for.
fn asked(goal: &Goal, here: &Value, rng: &mut Rng) -> Vec<Value> {
    let none = Value::Null;
    let left = goal.operands.first().unwrap_or(&none);
    let right = goal.operands.get(1).unwrap_or(&none);
    let third = goal.operands.get(2).unwrap_or(&none);
    let text = |v: &Value| v.as_str().map(str::to_string);
    let mut out = Vec::new();
    match &goal.site.test {
        Test::Case(Some(literal), _) => {
            if let (Some(subject), Ok(wanted)) =
                (goal.subject, serde_json::from_str::<Value>(literal))
            {
                out.extend(towards(here, subject, &wanted));
            }
        }
        Test::Eq | Test::Ne | Test::Lt | Test::Le | Test::Gt | Test::Ge => {
            out.extend(towards(here, left, right));
            out.extend(towards(here, right, left));
        }
        Test::In | Test::Holds => {
            let (item, holder) = if goal.site.test == Test::In {
                (left, right)
            } else {
                (right, left)
            };
            if let Some(all) = items(holder) {
                for wanted in all.iter().take(MAX_ITEMS) {
                    out.extend(towards(here, item, wanted));
                }
                if let Value::Array(list) = here {
                    let mut longer = list.clone();
                    longer.push(item.clone());
                    out.push(Value::Array(longer));
                }
            }
            if let (Some(s), Some(h), Some(item)) = (text(here), text(holder), text(item))
                && s.contains(&h)
            {
                out.push(json!(format!("{s}{item}")));
                out.push(json!(format!("{item}{s}")));
                out.push(json!(s.replace(&item, "")));
            }
        }
        Test::StartsWith | Test::EndsWith => {
            let wanted: Vec<String> = match items(right) {
                Some(all) => all.iter().filter_map(text).collect(),
                None => text(right).into_iter().collect(),
            };
            if let Some(s) = text(here) {
                for w in wanted.iter().take(MAX_ITEMS) {
                    let start = goal.site.test == Test::StartsWith;
                    out.push(json!(if start {
                        format!("{w}{s}")
                    } else {
                        format!("{s}{w}")
                    }));
                    out.push(json!(w));
                    let cut = if start {
                        s.strip_prefix(w.as_str())
                    } else {
                        s.strip_suffix(w.as_str())
                    };
                    out.extend(cut.map(|c| json!(c)));
                }
            }
        }
        Test::Matches => {
            let pattern = [left, right, third]
                .into_iter()
                .find_map(|v| v.get("$regex").and_then(Value::as_str))
                .map(str::to_string)
                .or_else(|| left.is_null().then(|| text(right)).flatten());
            if let (Some(p), Value::String(_)) = (pattern, here) {
                out.extend(
                    samples(&p, rng)
                        .unwrap_or_default()
                        .into_iter()
                        .map(Value::String),
                );
            }
        }
        Test::Class(of) => {
            if let (Some(s), Some(part)) = (text(here), text(left)) {
                let n = part.chars().count().max(1);
                let fill: String = of.chars().cycle().take(n).collect();
                out.extend(
                    text_replaced(&s, &part, &fill)
                        .into_iter()
                        .map(Value::String),
                );
            }
        }
        Test::Truthy | Test::Present => {
            if here == left {
                out.extend(match here {
                    Value::Bool(b) => vec![json!(!b)],
                    Value::Number(_) => [0.0, 1.0]
                        .into_iter()
                        .filter_map(|x| written(x, here))
                        .collect(),
                    Value::String(_) => vec![json!(""), json!("a")],
                    _ => Vec::new(),
                });
            }
            if matches!(here, Value::Array(_)) {
                out.push(json!([]));
            }
        }
        Test::Case(None, _) | Test::Branch(_) | Test::Subject => {}
    }
    out
}

/// Values for the place holding `here` that do not look at the condition.
fn general(source: &Source, here: &Value, rng: &mut Rng) -> Vec<Value> {
    let mut out = Vec::new();
    match here {
        Value::Bool(b) => out.push(json!(!b)),
        Value::String(s) => {
            let given = chars(s);
            for c in source.constants {
                match c {
                    Literal::Text(t) if t.len() <= MAX_TEXT => {
                        out.push(json!(t));
                        out.push(json!(format!("{t}{s}")));
                        out.push(json!(format!("{s}{t}")));
                    }
                    Literal::Int(n) if (0..=MAX_TEXT as i64).contains(n) => {
                        out.extend(resized(here, *n as usize));
                    }
                    _ => {}
                }
            }
            for _ in 0..4.min(given.len()) {
                let mut changed = given.clone();
                let i = rng.below(changed.len());
                changed[i] = if changed[i].is_ascii_digit() {
                    char::from(b'0' + rng.below(10) as u8)
                } else {
                    char::from(b'a' + rng.below(26) as u8)
                };
                out.push(json!(changed.into_iter().collect::<String>()));
            }
        }
        Value::Array(list) => {
            for c in source.constants {
                if let Literal::Int(n) = c
                    && (0..MAX_LIST as i64).contains(n)
                {
                    out.extend(resized(here, *n as usize));
                    out.extend(resized(here, *n as usize + 1));
                }
            }
            if let (Some(first), Some(last)) = (list.first(), list.last()) {
                let mut same = list.clone();
                let end = same.len() - 1;
                same[end] = first.clone();
                out.push(Value::Array(same));
                let mut longer = list.clone();
                longer.push(last.clone());
                out.push(Value::Array(longer));
                out.push(Value::Array(list[..end].to_vec()));
                let mut turned = list.clone();
                turned.reverse();
                out.push(Value::Array(turned));
            }
        }
        _ => {
            if let Some(x) = number(here) {
                for c in source.constants {
                    let n = match c {
                        Literal::Int(n) => *n as f64,
                        Literal::Float(n) => *n,
                        Literal::Text(_) => continue,
                    };
                    for step in [0.0, 1.0, -1.0] {
                        out.extend(written(n + step, here));
                    }
                }
                for y in [x + 1.0, x - 1.0, -x, x * 2.0, 0.0] {
                    out.extend(written(y, here));
                }
            }
        }
    }
    out
}

/// Whether `value` holds a text that `here` does not, at any depth.
fn new_text(value: &Value, here: &Value) -> bool {
    fn holds(value: &Value, text: &str) -> bool {
        match value {
            Value::String(s) => s == text,
            Value::Array(all) => all.iter().any(|v| holds(v, text)),
            Value::Object(all) => all.iter().any(|(k, v)| k == text || holds(v, text)),
            _ => false,
        }
    }
    match value {
        Value::String(s) => !holds(here, s),
        Value::Array(all) => all.iter().any(|v| new_text(v, here)),
        Value::Object(all) => all
            .iter()
            .any(|(k, v)| !holds(here, k) || new_text(v, here)),
        _ => false,
    }
}

/// One way to change a list of arguments. The list is only copied when the change is tried.
#[derive(Clone)]
pub(crate) struct Change<'a> {
    path: Vec<Step>,
    value: Cow<'a, Value>,
    also: Option<(usize, &'a Value)>,
}

impl Change<'_> {
    pub fn apply(self, args: &mut Value) {
        if let Some(slot) = at_mut(args, &self.path) {
            *slot = self.value.into_owned();
        }
        if let Some((i, value)) = self.also
            && let Some(slot) = args.get_mut(i)
        {
            *slot = value.clone();
        }
    }
}

/// Changes of `args` for `goal`, the ones the condition asks for first. `others` are
/// argument lists of the same function.
pub(crate) fn changes<'a>(
    goal: &Goal,
    args: &'a Value,
    others: &[&'a Value],
    source: &Source,
    fixed: &dyn Fn(usize) -> bool,
    rng: &mut Rng,
) -> Vec<Change<'a>> {
    let places = places(args, fixed);
    let mut direct = Vec::new();
    let mut rest = Vec::new();
    let put = |path: &[Step], value: Cow<'a, Value>| Change {
        path: path.to_vec(),
        value,
        also: None,
    };
    for p in &places {
        let Some(here) = at(args, &p.path) else {
            continue;
        };
        let allowed = |v: &Value| source.texts || !new_text(v, here);
        direct.extend(
            asked(goal, here, rng)
                .into_iter()
                .filter(allowed)
                .map(|v| put(&p.path, Cow::Owned(v))),
        );
        for q in &places {
            if let Some(v) = at(args, &q.path)
                && q.path != p.path
                && v != here
                && std::mem::discriminant(v) == std::mem::discriminant(here)
            {
                rest.push(put(&p.path, Cow::Borrowed(v)));
            }
        }
        for other in others {
            if let Some(v) = at(other, &p.path).filter(|v| *v != here) {
                rest.push(put(&p.path, Cow::Borrowed(v)));
            }
        }
        rest.extend(
            general(source, here, rng)
                .into_iter()
                .filter(allowed)
                .map(|v| put(&p.path, Cow::Owned(v))),
        );
    }
    let single = direct.len();
    let length = args.as_array().map_or(0, Vec::len);
    for _ in 0..single.min(12) {
        let base = rng.below(single);
        if let Some(other) = others.get(rng.below(others.len())) {
            let i = rng.below(length);
            if let Some(v) = other.get(i).filter(|_| !fixed(i)) {
                direct.push(Change {
                    also: Some((i, v)),
                    ..direct[base].clone()
                });
            }
        }
    }
    for i in (1..rest.len()).rev() {
        rest.swap(i, rng.below(i + 1));
    }
    direct.extend(rest);
    direct
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_do_not_copy_a_large_neighbour() {
        let big: Vec<Value> = (0..20_000).map(|n| json!(n)).collect();
        let mut args = vec![json!(big)];
        args.extend((0..30).map(|n| json!(n)));
        let args = Value::Array(args);
        let site = Site {
            secret: false,
            file: "a.ts".into(),
            line: 1,
            column: 1,
            text: String::new(),
            test: Test::Truthy,
        };
        let goal = Goal {
            site: &site,
            operands: &[],
            subject: None,
        };
        let source = Source {
            constants: &[],
            texts: true,
        };
        let made = changes(&goal, &args, &[], &source, &|_| false, &mut Rng::new(1));
        assert!(made.len() > 700, "{}", made.len());
        let owned = made
            .iter()
            .filter(|c| matches!(&c.value, Cow::Owned(v) if v.as_array().is_some_and(|a| a.len() > 1000)))
            .count();
        assert!(owned <= 4, "{owned}");
        let mut one = args.clone();
        let change = made.into_iter().find(|c| c.path.len() == 1).unwrap();
        change.apply(&mut one);
        assert_ne!(one, args);
    }

    #[test]
    fn a_huge_repetition_count_neither_overflows_nor_loops() {
        for pattern in ["^a{4294967295}$", "^(?:){4294967295}$", "^a{4294967294,}$"] {
            assert!(
                samples(pattern, &mut Rng::new(1))
                    .is_none_or(|found| { found.iter().all(|text| text.len() <= MAX_TEXT) })
            );
        }
        assert!(
            samples("^a{2,3}$", &mut Rng::new(1))
                .unwrap()
                .contains(&"aa".into())
        );
    }
}

//! Makes a failing input smaller. The caller runs the original and the port: this module only
//! proposes smaller inputs and keeps the ones the caller says still show the same mismatch.

use std::collections::{BTreeMap, HashSet, VecDeque};

use anyhow::{Result, ensure};
use serde::Serialize;
use serde_json::{Value, json};

use crate::boundaries::{Step, at_mut, float, required, undefined};
use crate::bridge::Manifest;
use crate::lang::Lang;
use crate::ts::exports::{LocalType, Param};
use crate::ts::shape::{self, Shape};

/// The fields of a case that are its input. What was recorded or compared is left behind.
const INPUT: [&str; 9] = [
    "fn", "module", "args", "kwargs", "class", "ctor", "calls", "snapshot", "ignore",
];
const MAX_CANDIDATES: usize = 2048;
const MAX_BYTES: usize = 32 << 20;
const MAX_OFFSETS: usize = 64;
const STEPS: usize = 16;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Calls of the checker at most, the last check of the result not counted.
    pub rounds: usize,
    /// Inputs in one call of the checker, the first of which holds the starting input too.
    pub batch: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            rounds: 20,
            batch: 64,
        }
    }
}

/// Why the search ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stop {
    /// Every smaller input this module proposes was tried and none shows the mismatch.
    Smallest,
    /// The same, but a large input has more smaller ones than are proposed.
    NotAllTried,
    Rounds,
    Time,
    /// The input itself did not show the mismatch again.
    NotReproduced,
    /// The smaller input showed the mismatch only after other inputs, so it is not used.
    DependsOnOrder,
    /// Inputs of this unit cannot be made smaller: `note` says why.
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Shrunk {
    /// The smallest input found, or the one given. Only input fields.
    pub case: Value,
    pub changed: bool,
    pub from_chars: usize,
    pub to_chars: usize,
    pub rounds: usize,
    /// Inputs the checker was asked about.
    pub tried: usize,
    pub complete: bool,
    pub stopped: Stop,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Candidates {
    /// Smaller inputs, the smallest first.
    pub cases: Vec<Value>,
    /// There were more smaller inputs than are proposed at once.
    pub truncated: bool,
}

/// The signatures of a unit: what a call may leave out, and which values its arguments take.
pub struct Signatures<'a> {
    manifest: &'a Manifest,
    types: BTreeMap<&'a str, Vec<LocalType>>,
}

/// An argument of a case, with the parameter it is for.
struct Slot<'a> {
    at: Vec<Step>,
    param: &'a Param,
    types: &'a [LocalType],
    /// The only values the argument takes, when they are listed.
    listed: Option<Vec<Value>>,
}

impl<'a> Signatures<'a> {
    pub fn of(manifest: &'a Manifest) -> Result<Self> {
        let files = manifest.exports.iter().map(|f| f.file.as_str());
        let mut types = BTreeMap::new();
        for file in files.chain(manifest.classes.iter().map(|c| c.file.as_str())) {
            if !types.contains_key(file) {
                types.insert(file, crate::boundaries::types_of(manifest, file)?);
            }
        }
        Ok(Self { manifest, types })
    }

    /// The smaller inputs one change away from `case`, each within its signature and the
    /// manifest's domain. `Err` says why there can be none.
    pub fn candidates(&self, case: &Value) -> Result<Candidates, String> {
        let m = self.manifest;
        if !matches!(m.language, Lang::Ts | Lang::Python) {
            return Err(format!(
                "inputs are not made smaller for {}",
                m.language.name()
            ));
        }
        if m.domain.generator.is_some() {
            return Err(
                "the domain has a generator, and a smaller input may not be one it gives".into(),
            );
        }
        let mut out = Proposals::new(case);
        let mut slots = Vec::new();
        if let Some(name) = case["class"].as_str() {
            let class = m
                .classes
                .iter()
                .find(|c| c.name == name)
                .ok_or_else(|| format!("`{name}` is not a class of this unit"))?;
            let types = &self.types[class.file.as_str()];
            let calls = case["calls"].as_array().map_or(&[][..], Vec::as_slice);
            out.without_items(case, &[key("calls")], calls);
            self.arguments(
                case,
                vec![key("ctor")],
                None,
                &class.constructor,
                types,
                &mut out,
                &mut slots,
            );
            for (i, call) in calls.iter().enumerate() {
                let Some(method) = class.methods.iter().find(|f| call["method"] == f.name) else {
                    continue;
                };
                self.arguments(
                    case,
                    vec![key("calls"), Step::Index(i), key("args")],
                    None,
                    &method.params,
                    types,
                    &mut out,
                    &mut slots,
                );
            }
        } else {
            let name = case["fn"].as_str().unwrap_or_default();
            let f = m
                .exports
                .iter()
                .find(|f| f.name == name)
                .ok_or_else(|| format!("`{name}` is not a function of this unit"))?;
            let types = &self.types[f.file.as_str()];
            self.arguments(
                case,
                vec![key("args")],
                Some(name),
                &f.params,
                types,
                &mut out,
                &mut slots,
            );
            for (k, _) in case["kwargs"].as_object().into_iter().flatten() {
                let Some(param) = f.params.iter().find(|p| p.name == *k) else {
                    continue;
                };
                if param.optional && !self.in_domain(Some(name), param) {
                    let mut smaller = case.clone();
                    if let Some(kwargs) = smaller["kwargs"].as_object_mut() {
                        kwargs.shift_remove(k);
                    }
                    out.push(smaller);
                }
                slots.push(Slot {
                    at: vec![key("kwargs"), key(k)],
                    param,
                    types,
                    listed: self.listed(Some(name), param),
                });
            }
        }
        out.values(case, &slots);
        Ok(out.finish())
    }

    fn in_domain(&self, function: Option<&str>, p: &Param) -> bool {
        function.is_some_and(|f| self.manifest.domain.values(f, &p.name).is_some())
    }

    fn listed(&self, function: Option<&str>, p: &Param) -> Option<Vec<Value>> {
        function
            .and_then(|f| self.manifest.domain.values(f, &p.name))
            .map(<[Value]>::to_vec)
            .or_else(|| {
                let ints = crate::lang::python::literal_ints(p.native_type.as_deref()?)?;
                Some(ints.into_iter().map(|n| json!(n)).collect())
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn arguments<'s>(
        &'s self,
        case: &Value,
        at: Vec<Step>,
        function: Option<&str>,
        params: &'s [Param],
        types: &'s [LocalType],
        out: &mut Proposals,
        slots: &mut Vec<Slot<'s>>,
    ) {
        let Some(args) = crate::boundaries::at(case, &at).and_then(Value::as_array) else {
            return;
        };
        let may_go = |p: &Param| p.optional && !self.in_domain(function, p);
        let positional: Vec<Param> = params
            .iter()
            .take(args.len())
            .map(|p| Param {
                optional: may_go(p),
                ..p.clone()
            })
            .filter(|p| !p.keyword_only)
            .collect();
        for n in required(&positional)..args.len() {
            out.push(replaced(case, &at, json!(args[..n])));
        }
        let rest = params.iter().position(|p| p.rest);
        if let Some(first) = rest.filter(|n| *n < args.len()) {
            let (ranges, more) = chunks(args.len() - first);
            out.truncated |= more;
            for r in ranges {
                let mut fewer = args.clone();
                fewer.drain(first + r.start..first + r.end);
                out.push(replaced(case, &at, Value::Array(fewer)));
            }
        }
        for (i, arg) in args.iter().enumerate() {
            let Some(param) = params.get(i).or(rest.map(|n| &params[n])) else {
                continue;
            };
            let mut here = at.clone();
            here.push(Step::Index(i));
            if may_go(param) && self.manifest.language == Lang::Ts && *arg != undefined() {
                out.push(replaced(case, &here, undefined()));
            }
            slots.push(Slot {
                at: here,
                param,
                types,
                listed: self.listed(function, param),
            });
        }
    }
}

fn key(k: &str) -> Step {
    Step::Key(k.to_string())
}

fn replaced(case: &Value, at: &[Step], value: Value) -> Value {
    let mut out = case.clone();
    if let Some(slot) = at_mut(&mut out, at) {
        *slot = value;
    }
    out
}

impl Slot<'_> {
    fn takes(&self, value: &Value) -> bool {
        let one = Param {
            rest: false,
            ..self.param.clone()
        };
        let list = self.param.rest && matches!(shape::parse(&one.ts_type), Shape::Array(_));
        let given = if list { json!([value]) } else { value.clone() };
        crate::fuzz::call_conforms(&[given], &[one], self.types)
    }
}

struct Proposals {
    size: Size,
    found: Vec<(Size, Value)>,
    seen: HashSet<String>,
    most: usize,
    truncated: bool,
}

impl Proposals {
    fn new(case: &Value) -> Self {
        let bytes = case.to_string().len().max(1);
        Self {
            size: size_of(case),
            found: Vec::new(),
            seen: HashSet::new(),
            most: (MAX_BYTES / bytes).clamp(8, MAX_CANDIDATES),
            truncated: false,
        }
    }

    fn full(&self) -> bool {
        self.found.len() >= self.most
    }

    fn push(&mut self, case: Value) {
        if self.full() {
            self.truncated = true;
            return;
        }
        let size = size_of(&case);
        if size < self.size && self.seen.insert(case.to_string()) {
            self.found.push((size, case));
        }
    }

    fn without_items(&mut self, case: &Value, at: &[Step], items: &[Value]) {
        let (ranges, more) = chunks(items.len());
        self.truncated |= more;
        for r in ranges {
            let mut fewer = items.to_vec();
            fewer.drain(r);
            self.push(replaced(case, at, Value::Array(fewer)));
        }
    }

    /// Changes inside the arguments, the outermost values first.
    fn values(&mut self, case: &Value, slots: &[Slot]) {
        let mut tries = 0;
        let mut queue: VecDeque<(&Slot, Vec<Step>)> =
            slots.iter().map(|s| (s, Vec::new())).collect();
        while let Some((slot, path)) = queue.pop_front() {
            let Some(arg) = crate::boundaries::at(case, &slot.at) else {
                continue;
            };
            if let Some(listed) = &slot.listed {
                for v in listed {
                    self.push(replaced(case, &slot.at, v.clone()));
                }
                continue;
            }
            let Some(value) = crate::boundaries::at(arg, &path) else {
                continue;
            };
            let (edits, more) = smaller(value);
            self.truncated |= more;
            let size = size_of_value(value);
            for edit in edits {
                if size_of_value(&edit) >= size {
                    continue;
                }
                tries += 1;
                if self.full() || tries > 2 * self.most {
                    self.truncated = true;
                    return;
                }
                let changed = replaced(arg, &path, edit);
                if slot.takes(&changed) {
                    self.push(replaced(case, &slot.at, changed));
                }
            }
            for inner in inside(value) {
                queue.push_back((slot, path.iter().cloned().chain(inner).collect()));
            }
        }
    }

    fn finish(mut self) -> Candidates {
        self.found.sort_by(|a, b| a.0.cmp(&b.0));
        Candidates {
            cases: self.found.into_iter().map(|(_, c)| c).collect(),
            truncated: self.truncated,
        }
    }
}

/// The codec marker a value is, with what it holds (`{"$num": "NaN"}`). An object with more keys
/// beside a `$` one is a descriptor, left alone.
enum Form<'v> {
    Plain,
    Marker(&'v str, &'v Value),
    Opaque,
}

fn form(v: &Value) -> Form<'_> {
    let Some(o) = v.as_object() else {
        return Form::Plain;
    };
    match o.iter().find(|(k, _)| k.starts_with('$')) {
        None => Form::Plain,
        Some((k, inner)) if o.len() == 1 => Form::Marker(k, inner),
        Some(_) => Form::Opaque,
    }
}

/// The paths of the values inside `v` that can be made smaller by themselves.
fn inside(v: &Value) -> Vec<Vec<Step>> {
    let items = |v: &Value| v.as_array().map_or(0, Vec::len);
    match (form(v), v) {
        (Form::Plain, Value::Array(a)) => (0..a.len()).map(|i| vec![Step::Index(i)]).collect(),
        (Form::Plain, Value::Object(o)) => o.keys().map(|k| vec![key(k)]).collect(),
        (Form::Marker(k @ ("$tuple" | "$bytes"), inner), _) => (0..items(inner))
            .map(|i| vec![key(k), Step::Index(i)])
            .collect(),
        (Form::Marker(k @ ("$map" | "$dict"), inner), _) => (0..items(inner))
            .map(|i| vec![key(k), Step::Index(i), Step::Index(1)])
            .collect(),
        (Form::Marker("$path", _), _) => vec![vec![key("$path")]],
        _ => Vec::new(),
    }
}

/// Smaller values of the same kind, and whether some were left out.
fn smaller(v: &Value) -> (Vec<Value>, bool) {
    match (form(v), v) {
        (Form::Opaque, _) => (Vec::new(), false),
        (Form::Marker("$num", _), _) => (vec![json!(0.0)], false),
        (Form::Marker(k @ ("$int" | "$bigint"), digits), _) => {
            let text = digits.as_str().unwrap_or_default();
            let fewer: Vec<String> = match text.parse::<i128>() {
                Ok(n) => toward_zero(n).into_iter().map(|n| n.to_string()).collect(),
                Err(_) => std::iter::once("0")
                    .chain(text.get(..text.len() / 2))
                    .filter(|d| d.ends_with(|c: char| c.is_ascii_digit()))
                    .map(String::from)
                    .collect(),
            };
            let wrap = |d: String| Value::Object([(k.to_string(), json!(d))].into_iter().collect());
            (fewer.into_iter().map(wrap).collect(), false)
        }
        (Form::Marker(k @ ("$bytes" | "$set" | "$map" | "$dict" | "$utf16"), inner), _) => {
            let Some(items) = inner.as_array() else {
                return (Vec::new(), false);
            };
            let (ranges, more) = chunks(items.len());
            let wrap = |r: std::ops::Range<usize>| {
                let mut fewer = items.clone();
                fewer.drain(r);
                if k == "$utf16"
                    && let Some(text) = well_formed(&fewer)
                {
                    return json!(text);
                }
                Value::Object([(k.to_string(), Value::Array(fewer))].into_iter().collect())
            };
            (ranges.into_iter().map(wrap).collect(), more)
        }
        (Form::Marker(..), _) => (Vec::new(), false),
        (Form::Plain, Value::Bool(b)) => (b.then(|| json!(false)).into_iter().collect(), false),
        (Form::Plain, Value::Number(n)) => (smaller_number(n), false),
        (Form::Plain, Value::String(s)) => smaller_text(s),
        (Form::Plain, Value::Array(items)) => {
            let (ranges, more) = chunks(items.len());
            let without = |r| {
                let mut fewer = items.clone();
                fewer.drain(r);
                Value::Array(fewer)
            };
            (ranges.into_iter().map(without).collect(), more)
        }
        (Form::Plain, Value::Object(o)) => {
            let without = |gone: &String| {
                let mut fewer = o.clone();
                fewer.shift_remove(gone);
                Value::Object(fewer)
            };
            let few = o.len() <= MAX_OFFSETS;
            let keys = o.keys().take(MAX_OFFSETS);
            (keys.map(without).collect(), !few)
        }
        (Form::Plain, Value::Null) => (Vec::new(), false),
    }
}

fn well_formed(units: &[Value]) -> Option<String> {
    let units: Option<Vec<u16>> = units
        .iter()
        .map(|u| u.as_u64().and_then(|u| u16::try_from(u).ok()))
        .collect();
    String::from_utf16(&units?).ok()
}

/// Which items of `n` to take out: all, halves, quarters, down to single ones, and cuts of a
/// sixteenth at either end. Of a size with too many places, only the two ends.
fn chunks(n: usize) -> (Vec<std::ops::Range<usize>>, bool) {
    let mut out = Vec::new();
    let mut more = false;
    let mut size = n;
    while size > 0 {
        if n.div_ceil(size) <= MAX_OFFSETS {
            out.extend((0..n).step_by(size).map(|i| i..(i + size).min(n)));
        } else {
            more = true;
            out.extend([0..size, n - size..n]);
        }
        size /= 2;
    }
    for i in 1..STEPS {
        let cut = n * i / STEPS;
        if cut > 0 {
            out.extend([0..cut, cut..n]);
        }
    }
    (out, more)
}

fn smaller_text(s: &str) -> (Vec<Value>, bool) {
    let chars: Vec<char> = s.chars().collect();
    let (ranges, mut more) = chunks(chars.len());
    let mut out: Vec<Value> = ranges
        .into_iter()
        .map(|r| {
            let kept = chars[..r.start].iter().chain(&chars[r.end..]);
            json!(kept.collect::<String>())
        })
        .collect();
    let odd: Vec<usize> = (0..chars.len()).filter(|&i| chars[i] != 'a').collect();
    if odd.len() > 1 {
        out.push(json!("a".repeat(chars.len())));
    }
    more |= odd.len() > MAX_OFFSETS;
    for &i in odd.iter().take(MAX_OFFSETS) {
        let mut plain = chars.clone();
        plain[i] = 'a';
        out.push(json!(plain.into_iter().collect::<String>()));
    }
    (out, more)
}

fn toward_zero(n: i128) -> Vec<i128> {
    let sign = n.signum();
    let size = n.saturating_abs();
    let mut out: Vec<i128> = (0..STEPS as i128)
        .map(|i| sign * (size / STEPS as i128 * i))
        .collect();
    let mut step = size / 2;
    let mut power = 1;
    while step > 0 {
        out.extend([sign * (size - step), sign * power]);
        step /= 2;
        power *= 2;
    }
    if size > 0 {
        out.push(sign * (size - 1));
    }
    if sign < 0 {
        out.push(size);
    }
    out
}

fn smaller_number(n: &serde_json::Number) -> Vec<Value> {
    if let Some(n) = n
        .as_i64()
        .map(i128::from)
        .or_else(|| n.as_u64().map(i128::from))
    {
        return toward_zero(n)
            .into_iter()
            .filter_map(|n| {
                i64::try_from(n)
                    .map(|n| json!(n))
                    .or_else(|_| u64::try_from(n).map(|n| json!(n)))
                    .ok()
            })
            .collect();
    }
    let Some(x) = n.as_f64() else {
        return Vec::new();
    };
    let size = x.abs();
    let whole = size.trunc();
    let part = size - whole;
    let mut sizes = vec![0.0, whole];
    for i in 1..STEPS {
        sizes.push((whole * i as f64 / STEPS as f64).trunc());
    }
    let mut step = (whole / 2.0).trunc();
    let mut power = 1.0;
    while step >= 1.0 && sizes.len() < 2 * MAX_OFFSETS {
        sizes.extend([whole - step, power]);
        step = (step / 2.0).trunc();
        power *= 2.0;
    }
    sizes.push(whole - 1.0);
    if part > 0.0 {
        let short = (part * 10.0).round() / 10.0;
        let near: Vec<f64> = sizes.iter().map(|w| w + short).collect();
        sizes.extend(near);
        sizes.extend([1e1, 1e2, 1e3].map(|k| (size * k).round() / k));
        sizes.push(0.5);
    }
    let mut out: Vec<Value> = sizes
        .into_iter()
        .filter(|s| *s >= 0.0 && s.is_finite())
        .map(|s| json!(if x < 0.0 && s > 0.0 { -s } else { s }))
        .collect();
    if x < 0.0 {
        out.push(float(size));
    }
    out
}

/// What "smaller" means: first the number of values and characters, then how plain they are. Every
/// accepted input is smaller than the one before, so a search ends.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Size {
    parts: usize,
    plain: Vec<(u8, usize, u128)>,
}

fn size_of(case: &Value) -> Size {
    let mut size = Size::default();
    for field in ["args", "kwargs", "ctor", "calls"] {
        if let Some(v) = case.get(field) {
            size.add(v);
        }
    }
    size
}

fn size_of_value(v: &Value) -> Size {
    let mut size = Size::default();
    size.add(v);
    size
}

impl Size {
    fn add(&mut self, v: &Value) {
        self.parts += 2;
        match (form(v), v) {
            (Form::Marker("$undefined", _), _) => self.parts -= 1,
            (Form::Marker("$num", _), _) => self.plain.push((2, 0, 0)),
            (Form::Marker("$int" | "$bigint", Value::String(digits)), _) => {
                self.plain.push(match digits.parse::<i128>() {
                    Ok(n) => (0, 0, whole_size(n)),
                    Err(_) => (3, digits.len(), 0),
                });
            }
            (_, Value::Null) => {}
            (_, Value::Bool(b)) => self.plain.push((0, 0, u128::from(*b))),
            (_, Value::Number(n)) => self.plain.push(number_size(n)),
            (_, Value::String(s)) => {
                self.parts += s.chars().count();
                let odd = s.chars().filter(|c| *c != 'a');
                self.plain
                    .push((0, 0, odd.map(|c| u128::from(u32::from(c)) + 1).sum()));
            }
            (_, Value::Array(items)) => items.iter().for_each(|i| self.add(i)),
            (_, Value::Object(o)) => {
                for (k, v) in o {
                    self.parts += k.chars().count();
                    self.add(v);
                }
            }
        }
    }
}

fn whole_size(n: i128) -> u128 {
    n.unsigned_abs().saturating_mul(2) + u128::from(n < 0)
}

fn number_size(n: &serde_json::Number) -> (u8, usize, u128) {
    if let Some(n) = n.as_i64() {
        return (0, 0, whole_size(n.into()));
    }
    if let Some(n) = n.as_u64() {
        return (0, 0, whole_size(n.into()));
    }
    let x = n.as_f64().unwrap_or(f64::MAX);
    let size = u128::from(x.abs().to_bits()) * 2 + u128::from(x.is_sign_negative());
    if x.fract() == 0.0 {
        (0, 0, size)
    } else {
        (1, format!("{x:e}").len(), size)
    }
}

fn input_of(case: &Value) -> Value {
    let mut out: serde_json::Map<String, Value> = case
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| INPUT.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if let Some(calls) = out.get_mut("calls").and_then(Value::as_array_mut) {
        for call in calls {
            *call = json!({ "method": call["method"], "args": call["args"] });
        }
    }
    Value::Object(out)
}

fn chars(case: &Value) -> usize {
    ["args", "kwargs", "ctor", "calls"]
        .iter()
        .filter_map(|f| case.get(f))
        .map(|v| v.to_string().chars().count())
        .sum()
}

/// Looks for the smallest input that still shows the mismatch `start` shows.
///
/// `same` gets a batch of inputs and says for each, in order, whether it shows that mismatch: the
/// original answers it the same way twice, the port differs, and the difference is in the same
/// group. An input the original cannot answer is `false`. Its error ends the search.
///
/// The first batch asks about `start` too, and the result is asked about once more alone, so an
/// original that answers at random or a state left by another input does not give a smaller case.
pub fn search(
    signatures: &Signatures,
    start: &Value,
    limits: Limits,
    expired: &dyn Fn() -> bool,
    same: &mut dyn FnMut(&[Value]) -> Result<Vec<bool>>,
) -> Result<Shrunk> {
    ensure!(
        limits.rounds > 0 && limits.batch > 1,
        "shrinking needs at least 1 round and 2 inputs in a batch"
    );
    let input = input_of(start);
    let from_chars = chars(&input);
    let mut out = Shrunk {
        case: input.clone(),
        changed: false,
        from_chars,
        to_chars: from_chars,
        rounds: 0,
        tried: 0,
        complete: false,
        stopped: Stop::Unsupported,
        note: None,
    };
    let mut next = match signatures.candidates(&input) {
        Ok(c) => c,
        Err(note) => {
            out.note = Some(note);
            return Ok(out);
        }
    };
    let mut ask = |batch: &[Value]| -> Result<Vec<bool>> {
        let answers = same(batch)?;
        ensure!(
            answers.len() == batch.len(),
            "the checker answered {} of {} inputs",
            answers.len(),
            batch.len()
        );
        Ok(answers)
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut waiting: VecDeque<Value> = std::mem::take(&mut next.cases).into();
    out.stopped = loop {
        let first = out.rounds == 0;
        if !first && waiting.is_empty() {
            break if next.truncated {
                Stop::NotAllTried
            } else {
                Stop::Smallest
            };
        }
        if out.rounds == limits.rounds {
            break Stop::Rounds;
        }
        if expired() {
            break Stop::Time;
        }
        let mut batch: Vec<Value> = first.then(|| input.clone()).into_iter().collect();
        let room = limits.batch - batch.len();
        batch.extend(waiting.drain(..room.min(waiting.len())));
        let answers = ask(&batch)?;
        out.rounds += 1;
        out.tried += batch.len();
        if first && !answers[0] {
            break Stop::NotReproduced;
        }
        seen.extend(batch.iter().map(Value::to_string));
        let found = answers.iter().skip(usize::from(first)).position(|a| *a);
        if let Some(i) = found {
            out.case = batch.swap_remove(i + usize::from(first));
            next = signatures
                .candidates(&out.case)
                .map_err(anyhow::Error::msg)?;
            waiting = std::mem::take(&mut next.cases)
                .into_iter()
                .filter(|c| !seen.contains(&c.to_string()))
                .collect();
        }
    };
    if out.case != input && !ask(std::slice::from_ref(&out.case))?[0] {
        out.case = input.clone();
        out.stopped = Stop::DependsOnOrder;
    }
    out.changed = out.case != input;
    out.to_chars = chars(&out.case);
    out.complete = out.stopped == Stop::Smallest;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn param(name: &str, ty: &str) -> Value {
        json!({ "name": name.trim_end_matches('?'), "ts_type": ty,
                "optional": name.ends_with('?'), "rest": false })
    }

    fn function(name: &str, params: &[(&str, &str)]) -> Value {
        let params: Vec<Value> = params.iter().map(|(n, t)| param(n, t)).collect();
        json!({ "name": name, "file": "none", "line": 1, "params": params,
                "returns": "unknown", "is_async": false })
    }

    fn manifest(language: &str, exports: &[Value], classes: &[Value]) -> Manifest {
        let kind = if language == "python" { "pyo3" } else { "napi" };
        serde_json::from_value(json!({
            "schema": "blood-anything/bridge@1",
            "root": std::env::temp_dir().join("blood-anything-shrink-no-such-folder"),
            "unit": "unit",
            "language": language,
            "kind": kind,
            "crate_name": "unit-blood",
            "exports": exports,
            "classes": classes,
        }))
        .unwrap()
    }

    fn signatures<'a>(m: &'a Manifest, types: &[LocalType]) -> Signatures<'a> {
        let files = m.exports.iter().map(|f| f.file.as_str());
        Signatures {
            manifest: m,
            types: files
                .chain(m.classes.iter().map(|c| c.file.as_str()))
                .map(|f| (f, types.to_vec()))
                .collect(),
        }
    }

    type Side<'a> = &'a dyn Fn(&Value) -> Value;

    fn group(case: &Value, original: Side, port: Side) -> Option<String> {
        let (expected, actual) = (original(case), port(case));
        (expected != actual).then(|| {
            crate::mismatch::group_of(&json!({
                "fn": case["fn"], "args": case["args"], "expected": expected, "actual": actual,
            }))
        })
    }

    fn shrink(m: &Manifest, start: &Value, original: Side, port: Side) -> Shrunk {
        let wanted = group(start, original, port);
        search(
            &signatures(m, &[]),
            start,
            Limits::default(),
            &|| false,
            &mut |batch| {
                Ok(batch
                    .iter()
                    .map(|c| wanted.is_some() && group(c, original, port) == wanted)
                    .collect())
            },
        )
        .unwrap()
    }

    fn ok(v: impl Into<Value>) -> Value {
        json!({ "ok": v.into() })
    }

    fn text_len(c: &Value) -> usize {
        c["args"][0].as_str().unwrap_or_default().len()
    }

    #[test]
    fn a_text_wrong_from_36_bytes_shrinks_to_36() {
        let m = manifest("ts", &[function("shout", &[("text", "string")])], &[]);
        let original = |c: &Value| ok(format!("{}!", c["args"][0].as_str().unwrap()));
        let port = |c: &Value| {
            let mark = if text_len(c) >= 36 { "?" } else { "!" };
            ok(format!("{}{mark}", c["args"][0].as_str().unwrap()))
        };
        for n in [36, 37, 60, 200, 1500] {
            let start = json!({ "fn": "shout", "args": ["The quick fox! ".repeat(100)[..n]] });
            let s = shrink(&m, &start, &original, &port);
            assert_eq!(s.case["args"], json!(["a".repeat(36)]), "{n}: {s:?}");
            assert!(s.complete, "{n}: {s:?}");
            assert!(s.rounds <= 20);
            assert_eq!(s.to_chars, 40);
        }
        let shorter = json!({ "fn": "shout", "args": ["a".repeat(35)] });
        assert_eq!(original(&shorter), port(&shorter));
    }

    #[test]
    fn a_number_shrinks_to_the_threshold_and_the_other_arguments_go_plain() {
        let params = [("n", "number"), ("name", "string"), ("list?", "number[]")];
        let m = manifest("ts", &[function("f", &params)], &[]);
        let original = |_: &Value| ok(true);
        let port = |c: &Value| ok(c["args"][0].as_f64().unwrap() < 90.0);
        for n in [90.0, 91.0, 1000.0, 123_456.75, 9_007_199_254_740_992.0] {
            let start = json!({ "fn": "f", "args": [n, "noise", [1.0, 2.0]] });
            let s = shrink(&m, &start, &original, &port);
            assert_eq!(
                s.case,
                json!({ "fn": "f", "args": [90.0, ""] }),
                "{n}: {s:?}"
            );
            assert_eq!(s.stopped, Stop::Smallest, "{n}");
        }
        let below = |c: &Value| ok(c["args"][0].as_f64().unwrap() > -90.0);
        let start = json!({ "fn": "f", "args": [-4000.0, ""] });
        let s = shrink(&m, &start, &original, &below);
        assert_eq!(s.case["args"], json!([-90.0, ""]));
    }

    #[test]
    fn two_bugs_give_two_cases_and_neither_slips_into_the_other() {
        let m = manifest("ts", &[function("f", &[("text", "string")])], &[]);
        let original = |c: &Value| ok(text_len(c));
        let port = |c: &Value| match text_len(c) {
            0..8 => ok(text_len(c)),
            8..20 => ok("text"),
            _ => json!({ "error": "Error: long" }),
        };
        let shrunk = |n: usize| {
            let start = json!({ "fn": "f", "args": ["b".repeat(n)] });
            shrink(&m, &start, &original, &port).case["args"].clone()
        };
        assert_eq!(shrunk(50), json!(["a".repeat(20)]));
        assert_eq!(shrunk(15), json!(["a".repeat(8)]));
    }

    #[test]
    fn an_honest_port_and_a_random_original_give_no_smaller_case() {
        let m = manifest("ts", &[function("f", &[("text", "string")])], &[]);
        let start = json!({ "fn": "f", "args": ["some text"] });
        let same = |c: &Value| ok(text_len(c));
        let s = shrink(&m, &start, &same, &same);
        assert_eq!(s.stopped, Stop::NotReproduced);
        assert!(!s.changed && !s.complete && s.rounds == 1);
        assert_eq!(s.case, start);

        let counter = std::cell::Cell::new(0);
        let steady = |_: &Value| {
            counter.set(counter.get() + 1);
            counter.get()
        };
        let s = search(
            &signatures(&m, &[]),
            &start,
            Limits::default(),
            &|| false,
            &mut |batch| Ok(batch.iter().map(|c| steady(c) == steady(c)).collect()),
        )
        .unwrap();
        assert_eq!((s.stopped, s.case), (Stop::NotReproduced, start));
    }

    #[test]
    fn a_mismatch_that_needs_the_inputs_before_it_is_not_made_smaller() {
        let m = manifest("ts", &[function("f", &[("text", "string")])], &[]);
        let start = json!({ "fn": "f", "args": ["some text"] });
        let s = search(
            &signatures(&m, &[]),
            &start,
            Limits::default(),
            &|| false,
            &mut |batch| Ok(vec![batch.len() > 1; batch.len()]),
        )
        .unwrap();
        assert_eq!(s.stopped, Stop::DependsOnOrder);
        assert!(!s.changed && !s.complete);
        assert_eq!(s.case, start);
    }

    #[test]
    fn a_class_scenario_keeps_only_the_calls_it_needs() {
        let class = json!({
            "name": "Stack", "file": "none", "line": 1, "blocker": null,
            "constructor": [param("size", "number"), param("label?", "string")],
            "methods": [function("push", &[("x", "string")]), function("pop", &[])],
        });
        let m = manifest("ts", &[], &[class]);
        let pushes_then_pop = |c: &Value| {
            let names: Vec<&str> = c["calls"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|c| c["method"].as_str())
                .collect();
            names.windows(3).any(|w| w == ["push", "push", "pop"])
        };
        let call = |m: &str, args: Value| json!({ "method": m, "args": args, "ok": 1 });
        let start = json!({
            "class": "Stack", "ctor": [8.0, "name"], "results": [1, 2],
            "calls": [call("pop", json!([])), call("push", json!(["one"])), call("pop", json!([])),
                      call("push", json!(["two"])), call("push", json!(["three"])),
                      call("pop", json!([])), call("push", json!(["four"]))],
        });
        let s = search(
            &signatures(&m, &[]),
            &start,
            Limits::default(),
            &|| false,
            &mut |batch| Ok(batch.iter().map(pushes_then_pop).collect()),
        )
        .unwrap();
        assert!(s.complete, "{s:?}");
        assert_eq!(
            s.case,
            json!({ "class": "Stack", "ctor": [0.0], "calls": [
                { "method": "push", "args": [""] },
                { "method": "push", "args": [""] },
                { "method": "pop", "args": [] },
            ] })
        );
    }

    #[test]
    fn candidates_are_smaller_distinct_and_within_the_signature() {
        let types = [LocalType {
            name: "Entry".into(),
            text: "interface Entry { key: string; size?: number; kind: 'a' | 'b' }".into(),
            alias: false,
        }];
        let params = [
            ("entries", "readonly Entry[]"),
            ("limit", "number"),
            ("deep?", "boolean"),
        ];
        let m = manifest("ts", &[function("f", &params)], &[]);
        let case = json!({ "fn": "f", "module": "m", "args": [
            [{ "key": "k1", "size": -2.5, "kind": "b" }, { "key": "", "kind": "a" }], 7.0, true,
        ] });
        let sig = signatures(&m, &types);
        let found = sig.candidates(&case).unwrap();
        assert!(!found.truncated);
        assert!(found.cases.len() > 10);
        let texts: HashSet<String> = found.cases.iter().map(Value::to_string).collect();
        assert_eq!(texts.len(), found.cases.len());
        for c in &found.cases {
            let args = c["args"].as_array().unwrap();
            assert!(size_of(c) < size_of(&case), "{c}");
            assert!(args.len() >= 2, "{c}");
            assert!(
                crate::fuzz::call_conforms(args, &m.exports[0].params, &types),
                "{c}"
            );
            assert_eq!(c["module"], "m");
        }
        assert_eq!(found, sig.candidates(&case).unwrap());
        let has = |args: Value| found.cases.iter().any(|c| c["args"] == args);
        assert!(has(
            json!([[{ "key": "k1", "size": -2.5, "kind": "b" }], 7.0, true])
        ));
        assert!(has(json!([[], 7.0, true])));
    }

    #[test]
    fn a_whole_search_ends_at_the_smallest_call_the_signature_allows() {
        let params = [
            ("entries", "{ key: string, n?: number }[]"),
            ("rest", "number"),
        ];
        let mut m = manifest("ts", &[function("f", &params)], &[]);
        m.exports[0].params[1].rest = true;
        let start = json!({ "fn": "f", "args": [[{ "key": "abc", "n": 5.0 }], 1.0, 2.0, 3.0] });
        let s = shrink(&m, &start, &|_| ok(1), &|_| ok(2));
        assert_eq!(s.case["args"], json!([[]]));
        assert!(s.complete);
        let needs = |c: &Value| {
            ok(i32::from(
                c["args"][0].get(0).is_some() && c["args"][2] != Value::Null,
            ))
        };
        let s = shrink(&m, &start, &|_| ok(0), &needs);
        assert_eq!(s.case["args"], json!([[{ "key": "" }], 0.0, 0.0]));
    }

    #[test]
    fn python_values_keep_their_type_and_keyword_arguments_shrink() {
        let params = [
            ("n", "int"),
            ("x", "number"),
            ("sep?", "string"),
            ("end?", "string"),
        ];
        let m = manifest("python", &[function("f", &params)], &[]);
        let start = json!({ "fn": "f", "args": [500, 8.0], "kwargs": { "sep": "--", "end": "!!" },
                            "ok": 3, "from": { "source": "fuzz" } });
        let found = signatures(&m, &[]).candidates(&input_of(&start)).unwrap();
        for c in &found.cases {
            assert!(c["args"][0].is_i64() && c["args"][1].is_f64(), "{c}");
        }
        let port =
            |c: &Value| ok(c["args"][0].as_i64() < Some(13) || c["kwargs"]["end"] == Value::Null);
        let s = shrink(&m, &start, &|_| ok(true), &port);
        assert_eq!(
            s.case,
            json!({ "fn": "f", "args": [13, 0.0], "kwargs": { "end": "" } })
        );
    }

    #[test]
    fn codec_values_shrink_to_codec_values() {
        let m = manifest("ts", &[function("f", &[("v", "unknown")])], &[]);
        let smallest = |v: Value, keep: &dyn Fn(&Value) -> bool| {
            let start = json!({ "fn": "f", "args": [v] });
            let port = |c: &Value| ok(keep(&c["args"][0]));
            shrink(&m, &start, &|_| ok(false), &port).case["args"][0].clone()
        };
        assert_eq!(
            smallest(json!({ "$bytes": [9, 200, 7] }), &|v| {
                let bytes = v["$bytes"].as_array();
                bytes.is_some_and(|b| b.iter().any(|b| b.as_u64() > Some(99)))
            }),
            json!({ "$bytes": [100] })
        );
        assert_eq!(
            smallest(json!({ "$set": ["x", "y"] }), &|v| v["$set"].is_array()),
            json!({ "$set": [] })
        );
        assert_eq!(
            smallest(json!({ "$map": [["k", "long"], ["j", 2.0]] }), &|v| {
                v["$map"][0][0] == "k"
            }),
            json!({ "$map": [["k", ""]] })
        );
        assert_eq!(
            smallest(json!({ "$bigint": "-9007199254740993" }), &|v| {
                v["$bigint"].as_str().and_then(|n| n.parse::<i64>().ok()) < Some(-5)
            }),
            json!({ "$bigint": "-6" })
        );
        let lone = json!({ "$utf16": [97, 55357, 98] });
        assert_eq!(
            smallest(lone.clone(), &|v| v.get("$utf16").is_some()),
            json!({ "$utf16": [55357] })
        );
        assert_eq!(smallest(lone, &|_| true), json!(""));
        assert_eq!(
            smallest(json!({ "$num": "NaN" }), &|v| v.get("$num").is_some()),
            json!({ "$num": "NaN" })
        );
        let object = json!({ "$object": "m.Point", "attrs": { "x": 5 } });
        assert_eq!(smallest(object.clone(), &Value::is_object), object);
    }

    #[test]
    fn a_listed_domain_is_kept_and_unsupported_units_say_so() {
        let params = [("mode", "string"), ("n", "number")];
        let mut m = manifest("ts", &[function("f", &params)], &[]);
        m.domain.params.insert(
            "f".into(),
            [(
                "mode".to_string(),
                vec![json!("on"), json!("fast"), json!("slower")],
            )]
            .into_iter()
            .collect(),
        );
        let start = json!({ "fn": "f", "args": ["slower", 5.0] });
        let port = |c: &Value| ok(c["args"][0] != "on");
        let s = shrink(&m, &start, &|_| ok(false), &port);
        assert_eq!(s.case["args"], json!(["fast", 0.0]));

        let refused = |m: &Manifest, case: &Value| {
            let s = shrink(m, case, &|_| ok(1), &|_| ok(2));
            assert_eq!(s.stopped, Stop::Unsupported);
            assert_eq!((s.rounds, s.changed, s.complete), (0, false, false));
            assert_eq!(s.case, *case);
            s.note.unwrap()
        };
        m.domain.generator = Some("gen".into());
        assert!(refused(&m, &start).contains("generator"));
        let go = manifest("go", &[function("f", &params)], &[]);
        assert!(refused(&go, &start).contains("not made smaller for Go"));
        let other = json!({ "fn": "g", "args": [] });
        let ts = manifest("ts", &[function("f", &params)], &[]);
        assert!(refused(&ts, &other).contains("`g` is not a function"));
    }

    #[test]
    fn budgets_end_the_search_with_what_was_found() {
        let m = manifest("ts", &[function("f", &[("text", "string")])], &[]);
        let start = json!({ "fn": "f", "args": ["The quick brown fox jumps ".repeat(8)] });
        let sig = signatures(&m, &[]);
        let mut wrong = |batch: &[Value]| Ok(batch.iter().map(|c| text_len(c) >= 36).collect());
        let two = Limits {
            rounds: 2,
            batch: 64,
        };
        let s = search(&sig, &start, two, &|| false, &mut wrong).unwrap();
        assert_eq!((s.stopped, s.rounds, s.complete), (Stop::Rounds, 2, false));
        assert!(s.changed && s.to_chars < s.from_chars);
        assert!(text_len(&s.case) >= 36);
        let s = search(&sig, &start, Limits::default(), &|| true, &mut wrong).unwrap();
        assert_eq!((s.stopped, s.rounds, s.changed), (Stop::Time, 0, false));
        let no_room = Limits {
            rounds: 1,
            batch: 1,
        };
        assert!(search(&sig, &start, no_room, &|| false, &mut wrong).is_err());
    }

    #[test]
    fn a_checker_that_fails_or_miscounts_is_an_error() {
        let m = manifest("ts", &[function("f", &[("text", "string")])], &[]);
        let start = json!({ "fn": "f", "args": ["text"] });
        let sig = signatures(&m, &[]);
        let run = |same: &mut dyn FnMut(&[Value]) -> Result<Vec<bool>>| {
            search(&sig, &start, Limits::default(), &|| false, same)
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            run(&mut |_| anyhow::bail!("node is missing")),
            "node is missing"
        );
        assert!(run(&mut |_| Ok(vec![true])).contains("answered 1 of"));
    }

    #[test]
    fn a_huge_input_is_bounded_and_not_called_complete() {
        let m = manifest("ts", &[function("f", &[("text", "string")])], &[]);
        let start = json!({ "fn": "f", "args": ["b".repeat(100_000)] });
        let found = signatures(&m, &[]).candidates(&start).unwrap();
        assert!(found.truncated);
        assert!(
            found.cases.len() * 100_000 <= MAX_BYTES,
            "{}",
            found.cases.len()
        );
        let s = shrink(&m, &start, &|_| ok(0), &|c| {
            ok(i32::from(text_len(c) >= 300))
        });
        assert_eq!(text_len(&s.case), 300, "{:?}", s.stopped);
        assert!(!s.complete);
    }

    #[test]
    fn a_long_list_with_nothing_to_shrink_inside_is_bounded() {
        let m = manifest("ts", &[function("f", &[("list", "number[]")])], &[]);
        let modes = manifest("ts", &[function("f", &[("list", "('on' | 'off')[]")])], &[]);
        for (m, item) in [(&m, json!(0.0)), (&modes, json!("off"))] {
            let case = json!({ "fn": "f", "args": [vec![item; 20_000]] });
            let start = std::time::Instant::now();
            let found = signatures(m, &[]).candidates(&case).unwrap();
            assert!(!found.cases.is_empty());
            let took = start.elapsed();
            assert!(took.as_secs() < 30, "{took:?}");
        }
    }

    #[test]
    fn a_listed_argument_is_never_left_out() {
        let params = [("n", "number"), ("mode?", "string")];
        let mut m = manifest("ts", &[function("f", &params)], &[]);
        m.domain.params.insert(
            "f".into(),
            [("mode".to_string(), vec![json!("on"), json!("fast")])]
                .into_iter()
                .collect(),
        );
        let start = json!({ "fn": "f", "args": [5.0, "fast"] });
        let s = shrink(&m, &start, &|_| ok(1), &|_| ok(2));
        assert_eq!(s.case["args"], json!([0.0, "on"]));
        m.language = Lang::Python;
        let start = json!({ "fn": "f", "args": [5.0], "kwargs": { "mode": "fast" } });
        let s = shrink(&m, &start, &|_| ok(1), &|_| ok(2));
        assert_eq!(s.case["kwargs"], json!({ "mode": "on" }));
    }

    #[test]
    fn an_optional_argument_before_a_keyword_only_one_can_go() {
        let params = [("a", "int"), ("b?", "int"), ("c", "int")];
        let mut m = manifest("python", &[function("f", &params)], &[]);
        m.exports[0].params[2].keyword_only = true;
        let start = json!({ "fn": "f", "args": [5, 6], "kwargs": { "c": 7 } });
        let s = shrink(&m, &start, &|_| ok(1), &|_| ok(2));
        assert_eq!(s.case["args"], json!([0]));
        assert_eq!(s.case["kwargs"], json!({ "c": 0 }));
    }

    #[test]
    fn a_malformed_line_does_not_stop_the_program() {
        let m = manifest("python", &[function("f", &[("v", "unknown")])], &[]);
        let sig = signatures(&m, &[]);
        for v in [
            json!({ "$int": "\u{e9}" }),
            json!({ "$int": "-" }),
            json!({ "$int": 5 }),
            json!({ "$bytes": "AA==" }),
            json!({ "$map": [1, [2]] }),
            json!({ "$utf16": [70_000, "x"] }),
            json!({ "$num": [] }),
        ] {
            assert!(sig.candidates(&json!({ "fn": "f", "args": [v] })).is_ok());
        }
        for case in [
            json!({ "fn": "f" }),
            json!({ "fn": "f", "args": 1, "kwargs": [] }),
        ] {
            assert_eq!(sig.candidates(&case).unwrap(), Candidates::default());
        }
        assert!(sig.candidates(&json!([])).is_err());
    }
}

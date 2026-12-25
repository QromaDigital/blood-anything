//! The Blood side of a generated crate.
//!
//! `src/port.rs` declares the port's signatures and is what every binding is generated from. Its
//! bodies are generated too: each packs its arguments and calls one export of the Blood library
//! that `src/port/blood.rs` embeds. The port itself is written in `src/port.blood`, and
//! `src/glue.blood` exports it. `sync` writes everything but `src/port.blood`, which it only
//! creates.
//!
//! A function whose body in `src/port.rs` is neither a stub nor a generated call is left as it
//! is: that is a port written in Rust, which `gate` refuses.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use syn::spanned::Spanned;

use crate::bridge::Manifest;

pub const PORT: &str = "src/port.blood";
pub const GLUE: &str = "src/glue.blood";
pub const PACKAGE: &str = "package.blood";
pub const SIGNATURES: &str = "src/port.rs";
pub const RUNTIME: &str = "src/port/blood.rs";
/// What `src/port/blood.rs` embeds, by the target Cargo compiles for.
const LIBRARY: &str = ".blood-anything/port.cdylib";
pub const WASM: &str = ".blood-anything/port.wasm";
pub const WASM_TARGET: &str = "wasm32-unknown-unknown";

const RUNTIME_RS: &str = include_str!("blood/runtime.rs.in");
const GLUE_BLOOD: &str = include_str!("blood/glue.blood.in");

const JSON_RS: &str = r#"
impl Put for serde_json::Value {
    fn put(&self, out: &mut Vec<u8>) {
        self.to_string().put(out)
    }
}
impl Take for serde_json::Value {
    fn take(reply: &mut Reply) -> Self {
        serde_json::from_str(&reply.take::<String>()).expect("the Blood port answers valid JSON")
    }
}
"#;

const REGEXP_RS: &str = r#"
impl Put for crate::js::RegExp {
    fn put(&self, out: &mut Vec<u8>) {
        self.source.put(out);
        self.flags.put(out);
    }
}
impl Take for crate::js::RegExp {
    fn take(reply: &mut Reply) -> Self {
        Self { source: reply.take(), flags: reply.take() }
    }
}
"#;

const REGEXP_BLOOD: &str = r#"
impl BridgeWire for js.RegExp {
    fn put(x: Self, mut out: buf<u8>) {
        x.source.pack(mut out)
        x.flags.pack(mut out)
    }
    fn take(bytes: [u8], mut r: bind.Reader) -> js.RegExp fails { std.Malformed } {
        js.RegExp { source: BridgeWire.take(bytes, mut r)?, flags: BridgeWire.take(bytes, mut r)? }
    }
}
"#;

/// Helpers for what the source languages do and Blood's own library does not.
/// The clock and random numbers, in a crate whose port reads them (`needs { pinned.Source }`).
pub const PINNED: &str = "src/pinned.blood";
pub const PINNED_BLOOD: &str = HELPERS[3].1;

const HELPERS: [(&str, &str); 4] = [
    ("src/unicode.blood", include_str!("blood/unicode.blood")),
    ("src/utf16.blood", include_str!("blood/utf16.blood")),
    ("src/js.blood", include_str!("blood/js.blood")),
    (PINNED, include_str!("blood/pinned.blood")),
];

/// The helpers a port of `lang` gets: UTF-16 for the languages whose strings are.
fn helpers(lang: crate::lang::Lang) -> &'static [(&'static str, &'static str)] {
    use crate::lang::Lang;
    match lang {
        Lang::Ts => &HELPERS[..3],
        Lang::Java | Lang::Kotlin | Lang::Csharp | Lang::Powershell => &HELPERS[..2],
        _ => &HELPERS[..1],
    }
}

const KEYWORDS: &[&str] = &[
    "all",
    "as",
    "assert",
    "break",
    "buf",
    "bundle",
    "catch",
    "const",
    "continue",
    "copy",
    "default",
    "defer",
    "dyn",
    "else",
    "ensures",
    "enum",
    "errdefer",
    "extern",
    "fail",
    "fails",
    "false",
    "fn",
    "for",
    "fork",
    "from",
    "if",
    "impl",
    "in",
    "is",
    "layer",
    "let",
    "linear",
    "loop",
    "match",
    "move",
    "mut",
    "namespace",
    "needs",
    "priv",
    "prop",
    "provide",
    "pub",
    "quote",
    "race",
    "race_ok",
    "recur",
    "region",
    "requires",
    "return",
    "scope",
    "self",
    "service",
    "shareable",
    "simd",
    "struct",
    "test",
    "trait",
    "true",
    "try",
    "type",
    "view",
    "where",
    "while",
    "with_timeout",
];

/// Type names the glue uses bare: a class of the same name gets `Port` appended.
const TAKEN: &[&str] = &[
    "Atomic",
    "Box",
    "BridgeWire",
    "Clone",
    "Copy",
    "Default",
    "Discard",
    "Eq",
    "Fail",
    "Hash",
    "Map",
    "Mutex",
    "NotFound",
    "Option",
    "Ord",
    "Ordering",
    "Portable",
    "Result",
    "Self",
    "Set",
    "Shareable",
    "Shared",
    "Show",
    "Storable",
    "String",
    "Substring",
    "Vec",
];

fn ident(name: &str) -> String {
    let name = name.trim_start_matches("r#");
    if KEYWORDS.contains(&name) {
        format!("r#{name}")
    } else {
        name.to_string()
    }
}

fn type_name(name: &str) -> String {
    let name = name.trim_start_matches("r#");
    if TAKEN.contains(&name) {
        format!("{name}Port")
    } else {
        name.to_string()
    }
}

/// The namespace of the port: `text_kit_port` for the unit `src/text-kit.ts`, whatever the crate is
/// called, so one `port.blood` serves a unit bridged twice. The suffix keeps it apart from the
/// packages a port may depend on (`csv`, `regex`).
pub fn namespace(manifest: &Manifest) -> String {
    let unit = crate::bridge::default_unit_crate_name(&manifest.unit).replace('-', "_");
    format!("{}_port", unit.strip_suffix("_blood").unwrap_or(&unit))
}

/// The source text of a syntax node.
fn text_of(source: &str, node: &impl Spanned) -> String {
    source
        .get(node.span().byte_range())
        .unwrap_or("this type")
        .to_string()
}

struct Param {
    name: String,
    /// The Rust type, without the `&mut` of an argument the port changes.
    rust: syn::Type,
    changed: Changed,
}

impl Param {
    fn held(&self) -> Option<&String> {
        match &self.changed {
            Changed::Held(class) => Some(class),
            _ => None,
        }
    }

    fn is_changed(&self) -> bool {
        !matches!(self.changed, Changed::No | Changed::Held(_))
    }
}

#[derive(Clone, PartialEq)]
enum Changed {
    No,
    /// `&mut T`
    Whole,
    /// `&mut [T]`
    Items,
    /// `Option<&mut T>`
    Maybe,
    /// `&T`, where a `T` lives in Blood
    Held(String),
}

struct PortFn {
    /// The class, for a constructor or a method.
    class: Option<String>,
    name: String,
    method: bool,
    params: Vec<Param>,
    returns: syn::Type,
    fallible: bool,
    docs: Vec<String>,
    /// The body in `src/port.rs`, by byte range.
    body: std::ops::Range<usize>,
    generated: bool,
    /// The class of the object it makes: a constructor, or `compile_<name>`.
    makes: Option<String>,
    /// The port reads the clock or random numbers.
    clock: bool,
}

struct Class {
    name: String,
    docs: Vec<String>,
    fields: Option<std::ops::Range<usize>>,
}

struct Port {
    functions: Vec<PortFn>,
    classes: Vec<Class>,
}

fn last_segment(ty: &syn::Type) -> Option<&syn::PathSegment> {
    match ty {
        syn::Type::Path(p) => p.path.segments.last(),
        _ => None,
    }
}

fn inner<'a>(ty: &'a syn::Type, wrapper: &str) -> Option<Vec<&'a syn::Type>> {
    let segment = last_segment(ty).filter(|s| s.ident == wrapper)?;
    let syn::PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    Some(
        args.args
            .iter()
            .filter_map(|a| match a {
                syn::GenericArgument::Type(t) => Some(t),
                _ => None,
            })
            .collect(),
    )
}

/// The Blood type a Rust port type crosses as.
fn blood_type(ty: &syn::Type, source: &str, structs: &BTreeSet<String>) -> Result<String> {
    let nested = |t: &syn::Type| blood_type(t, source, structs);
    match ty {
        syn::Type::Reference(r) => return nested(&r.elem),
        syn::Type::Paren(p) => return nested(&p.elem),
        syn::Type::Slice(s) => return Ok(format!("Vec<{}>", nested(&s.elem)?)),
        syn::Type::Tuple(t) if t.elems.is_empty() => return Ok("()".into()),
        _ => {}
    }
    for wrapper in ["Vec", "Option"] {
        if let Some(args) = inner(ty, wrapper)
            && let [item] = args.as_slice()
        {
            return Ok(format!("{wrapper}<{}>", nested(item)?));
        }
    }
    let written = text_of(source, ty);
    let name = last_segment(ty)
        .map(|s| s.ident.to_string())
        .unwrap_or_default();
    Ok(match name.as_str() {
        "String" | "str" | "PathBuf" => "str",
        "bool" | "f32" | "f64" | "i8" | "i16" | "i32" | "i64" | "u8" | "u16" | "u32" | "u64" => {
            &name
        }
        "usize" | "c_ulong" | "c_ulonglong" => "u64",
        "isize" | "c_long" | "c_longlong" => "i64",
        "c_int" => "i32",
        "c_uint" => "u32",
        "c_short" => "i16",
        "c_ushort" => "u16",
        "c_char" | "c_schar" => "i8",
        "c_uchar" => "u8",
        "c_float" => "f32",
        "c_double" => "f64",
        "Value" => "std.json.Value",
        "RegExp" => "js.RegExp",
        _ if structs.contains(&name) => return Ok(type_name(&name)),
        _ => bail!(
            "{SIGNATURES}: `{written}` cannot cross to Blood. Signatures use `String`, `bool`, \
             numbers, `Vec<T>`, `Option<T>` and `serde_json::Value`; for a map, a tuple or a \
             struct write `serde_json::Value` and decode it in {PORT}"
        ),
    }
    .to_string())
}

fn docs(attrs: &[syn::Attribute]) -> Vec<String> {
    attrs
        .iter()
        .filter(|a| a.path().is_ident("doc"))
        .filter_map(|a| match &a.meta {
            syn::Meta::NameValue(syn::MetaNameValue {
                value:
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(text),
                        ..
                    }),
                ..
            }) => Some(text.value().trim_end().to_string()),
            _ => None,
        })
        .collect()
}

/// Whether a body is a stub (ours, or one written with a new signature) or one of ours.
fn is_generated(body: &str) -> bool {
    let body = body.trim_start_matches('{').trim_start();
    body.contains("unimplemented!(\"port ")
        || ["unimplemented!(", "todo!(", "static PORT: blood::Export"]
            .iter()
            .any(|start| body.starts_with(start))
}

fn parse_fn(
    class: Option<&str>,
    attrs: &[syn::Attribute],
    sig: &syn::Signature,
    body: &syn::Block,
    source: &str,
) -> Option<PortFn> {
    let mut method = false;
    let mut params = Vec::new();
    for (i, input) in sig.inputs.iter().enumerate() {
        let typed = match input {
            syn::FnArg::Receiver(_) => {
                method = true;
                continue;
            }
            syn::FnArg::Typed(typed) => typed,
        };
        let name = match &*typed.pat {
            syn::Pat::Ident(p) => p.ident.to_string(),
            _ => format!("arg{i}"),
        };
        let (rust, changed) = match &*typed.ty {
            syn::Type::Reference(r) if r.mutability.is_some() => match &*r.elem {
                syn::Type::Slice(_) => ((*r.elem).clone(), Changed::Items),
                _ => ((*r.elem).clone(), Changed::Whole),
            },
            ty => match inner(ty, "Option").as_deref() {
                Some([syn::Type::Reference(r)]) if r.mutability.is_some() => {
                    ((*r.elem).clone(), Changed::Maybe)
                }
                _ => (ty.clone(), Changed::No),
            },
        };
        params.push(Param {
            name,
            rust,
            changed,
        });
    }
    let whole = match &sig.output {
        syn::ReturnType::Default => syn::parse_str("()").ok()?,
        syn::ReturnType::Type(_, ty) => (**ty).clone(),
    };
    let fallible = inner(&whole, "Result").is_some_and(|args| args.len() == 2);
    let returns = if fallible {
        inner(&whole, "Result")?.first().map(|t| (*t).clone())?
    } else {
        whole
    };
    let range = body.span().byte_range();
    let generated = is_generated(&source[range.clone()]);
    Some(PortFn {
        class: class.map(str::to_string),
        name: sig.ident.to_string(),
        method,
        params,
        returns,
        fallible,
        docs: docs(attrs),
        body: range,
        generated,
        makes: None,
        clock: false,
    })
}

fn parse(source: &str) -> Result<Port> {
    let file = syn::parse_file(source).with_context(|| format!("reading {SIGNATURES}"))?;
    let mut port = Port {
        functions: Vec::new(),
        classes: Vec::new(),
    };
    let public = |v: &syn::Visibility| matches!(v, syn::Visibility::Public(_));
    for item in &file.items {
        match item {
            syn::Item::Fn(f) if public(&f.vis) => {
                port.functions
                    .extend(parse_fn(None, &f.attrs, &f.sig, &f.block, source));
            }
            syn::Item::Struct(s) if public(&s.vis) => port.classes.push(Class {
                name: s.ident.to_string(),
                docs: docs(&s.attrs),
                fields: match &s.fields {
                    syn::Fields::Named(n) => Some(n.span().byte_range()),
                    _ => None,
                },
            }),
            syn::Item::Impl(i) if i.trait_.is_none() => {
                let Some(class) = last_segment(&i.self_ty).map(|s| s.ident.to_string()) else {
                    continue;
                };
                for item in &i.items {
                    if let syn::ImplItem::Fn(f) = item
                        && public(&f.vis)
                    {
                        port.functions.extend(parse_fn(
                            Some(&class),
                            &f.attrs,
                            &f.sig,
                            &f.block,
                            source,
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    port.functions.retain(|f| f.generated);
    let structs: BTreeSet<String> = port.classes.iter().map(|c| c.name.clone()).collect();
    let local = |ty: &syn::Type| {
        last_segment(ty)
            .map(|s| s.ident.to_string())
            .filter(|name| structs.contains(name))
    };
    for f in &mut port.functions {
        if f.class.is_none() {
            f.makes = local(&f.returns);
        } else if !f.method && f.name == "new" {
            f.makes.clone_from(&f.class);
        }
        for p in &mut f.params {
            if let syn::Type::Reference(r) = &p.rust
                && let Some(class) = local(&r.elem)
            {
                p.changed = Changed::Held(class);
            }
        }
        if f.params.iter().filter(|p| p.held().is_some()).count() + usize::from(f.method) > 1 {
            bail!(
                "{SIGNATURES}: `{}` takes two objects that live in Blood: pass one",
                f.name
            );
        }
    }
    let ours: BTreeSet<&str> = port
        .functions
        .iter()
        .flat_map(|f| {
            f.class
                .iter()
                .chain(&f.makes)
                .chain(f.params.iter().filter_map(Param::held))
        })
        .map(String::as_str)
        .collect();
    let ours: BTreeSet<String> = ours.into_iter().map(str::to_string).collect();
    port.classes.retain(|c| ours.contains(&c.name));
    Ok(port)
}

impl PortFn {
    /// The parameter whose value lives in Blood (`&Spec`, made by `compile_spec`).
    fn held(&self) -> Option<(&Param, &str)> {
        self.params
            .iter()
            .find_map(|p| Some((p, p.held()?.as_str())))
    }

    /// Whether the port declares `needs { pinned.Source }`: it reads the clock or random numbers.
    fn reads_clock(&self, port: &str) -> bool {
        let head = format!("fn {}(", self.blood_name());
        port.match_indices(&head).any(|(at, _)| {
            let rest = &port[at..];
            let Some(open) = rest.find('{') else {
                return false;
            };
            let needs = &rest[..open];
            needs.trim_end().ends_with("needs")
                && rest[open..]
                    .find('}')
                    .is_some_and(|end| rest[open..open + end].contains("pinned.Source"))
        })
    }

    fn symbol(&self, namespace: &str) -> String {
        let name = self.name.trim_start_matches("r#");
        match &self.class {
            Some(class) => format!("ba_{namespace}__{}__{name}", class.trim_start_matches("r#")),
            None => format!("ba_{namespace}__{name}"),
        }
    }

    /// The body in `src/port.rs`.
    fn shim(&self, namespace: &str) -> String {
        let mut out = format!(
            "{{\n    static PORT: blood::Export = blood::Export::new(\"{}\");\n",
            self.symbol(namespace)
        );
        let mut args = "blood::Args::default()".to_string();
        for p in &self.params {
            let _ = match p.changed {
                Changed::Held(_) => Ok(()),
                Changed::No => write!(args, ".put(&{})", p.name),
                Changed::Whole | Changed::Items => write!(args, ".put(&*{})", p.name),
                Changed::Maybe => write!(args, ".put({}.as_deref())", p.name),
            };
        }
        if self.clock {
            args.push_str(".put(&blood::now_ms()).put(&blood::random_state())");
        }
        let call = if let Some((p, _)) = self.held() {
            format!("{}.handle.call(&PORT, {args})", p.name)
        } else if self.method {
            format!("self.handle.call(&PORT, {args})")
        } else {
            format!("PORT.call({args})")
        };
        let take = if self.fallible { "result" } else { "value" };
        let changed: Vec<&Param> = self.params.iter().filter(|p| p.is_changed()).collect();
        if let Some(class) = &self.makes {
            let _ = writeln!(
                out,
                "    static DROP: blood::Export = blood::Export::new(\"ba_{namespace}_drop__{class}\");"
            );
            let made = format!("{class} {{ handle: blood::Handle::new(id, &DROP) }}");
            let _ = if self.fallible {
                writeln!(out, "    {call}.result().map(|id| {made})")
            } else {
                writeln!(out, "    let id = {call}.value();\n    {made}")
            };
        } else if changed.is_empty() && !self.clock {
            let _ = writeln!(out, "    {call}.{take}()");
        } else {
            let _ = writeln!(
                out,
                "    let mut reply = {call};\n    let result = reply.{take}();"
            );
            for p in changed {
                let name = &p.name;
                let _ = match &p.changed {
                    Changed::Items => writeln!(out, "    reply.fill({name});"),
                    Changed::Maybe => writeln!(
                        out,
                        "    if let (Some(changed), Some(slot)) = (reply.take(), {name}) {{\n        *slot = changed;\n    }}"
                    ),
                    _ => writeln!(out, "    *{name} = reply.take();"),
                };
            }
            if self.clock {
                out.push_str("    blood::keep_random_state(reply.take());\n");
            }
            out.push_str("    result\n");
        }
        out.push('}');
        out
    }

    fn blood_params(
        &self,
        source: &str,
        structs: &BTreeSet<String>,
    ) -> Result<Vec<(String, String, bool)>> {
        self.params
            .iter()
            .map(|p| {
                if let Some(class) = p.held() {
                    return Ok((ident(&p.name), type_name(class), false));
                }
                let mut ty = blood_type(&p.rust, source, structs)?;
                if p.changed == Changed::Maybe {
                    ty = format!("Option<{ty}>");
                }
                Ok((ident(&p.name), ty, p.is_changed()))
            })
            .collect()
    }

    fn blood_name(&self) -> String {
        match &self.class {
            Some(class) => format!("{}.{}", type_name(class), ident(&self.name)),
            None => ident(&self.name),
        }
    }

    /// The function in `src/port.blood`, not written yet.
    fn stub(&self, source: &str, structs: &BTreeSet<String>) -> Result<String> {
        let mut out = String::new();
        for line in &self.docs {
            let _ = writeln!(out, "///{line}");
        }
        let mut params: Vec<String> = Vec::new();
        if self.method {
            params.push(format!(
                "mut this: {}",
                type_name(self.class.as_deref().unwrap_or_default())
            ));
        }
        for (name, ty, changed) in self.blood_params(source, structs)? {
            params.push(format!("{}{name}: {ty}", if changed { "mut " } else { "" }));
        }
        let returns = if let Some(class) = &self.makes {
            type_name(class)
        } else {
            blood_type(&self.returns, source, structs)?
        };
        let arrow = if returns == "()" {
            String::new()
        } else {
            format!(" -> {returns}")
        };
        let fails = if self.fallible { " fails { Fail }" } else { "" };
        let _ = writeln!(
            out,
            "pub fn {}({}){arrow}{fails} {{ unported(\"{}\") }}",
            self.blood_name(),
            params.join(", "),
            self.blood_name().replace("r#", ""),
        );
        Ok(out)
    }

    /// `many_<function>` in `src/port/blood.rs`: a batch's items in one call. A port that reads the
    /// clock or random numbers is still called per item, since each call moves that state.
    fn many_rs(&self, namespace: &str, spec: &crate::codegen_batch::Spec) -> String {
        let name = self.name.trim_start_matches("r#");
        let shared: Vec<usize> = (0..self.params.len()).filter(|i| *i != spec.item).collect();
        let params: String = crate::codegen_batch::fixed(spec)
            .iter()
            .enumerate()
            .map(|(i, (_, ty))| format!(", a{i}: &{}", json_path(ty)))
            .collect();
        let head = format!(
            "\npub fn many_{name}(items: &[{}]{params}) -> Vec<Result<{}, String>> {{\n",
            json_path(&spec.item_ty),
            json_path(spec.f.ret.trim())
        );
        if !self.clock {
            let puts: String = (0..shared.len()).map(|i| format!(".put(a{i})")).collect();
            return format!(
                "{head}    static PORT: Export = Export::new(\"{}__many\");\n    many(&PORT, Args::default(){puts}, items)\n}}\n",
                self.symbol(namespace)
            );
        }
        let args: Vec<String> = (0..self.params.len())
            .map(|i| {
                let by_ref = spec.f.params[i].1.trim() == "&str";
                let value = shared
                    .iter()
                    .position(|s| *s == i)
                    .map_or("item".to_string(), |at| format!("a{at}"));
                if by_ref {
                    value
                } else {
                    format!("{value}.clone()")
                }
            })
            .collect();
        let call = format!("super::{}({})", self.name, args.join(", "));
        let call = if self.fallible {
            call
        } else {
            format!("Ok({call})")
        };
        format!("{head}    items.iter().map(|item| {call}).collect()\n}}\n")
    }

    /// The Blood half of [`Self::many_rs`]: the shared arguments, then every item.
    fn many_blood(
        &self,
        namespace: &str,
        item: usize,
        source: &str,
        structs: &BTreeSet<String>,
    ) -> Result<String> {
        let symbol = format!("{}__many", self.symbol(namespace));
        let params = self.blood_params(source, structs)?;
        let mut out = format!(
            "\n@export(\"{symbol}\")\npub fn {symbol}(_handle: u64, args: [u8], mut out: [u8]) -> u64 {{\n    \
             let r = bind.reader_with_budget(0, std.u64.MAX, std.u64.MAX)\n"
        );
        for (i, (_, ty, _)) in params.iter().enumerate().filter(|(i, _)| *i != item) {
            let _ = writeln!(out, "    let a{i}: {ty} = bridge_arg(args, mut r)");
        }
        let passed: Vec<String> = (0..params.len()).map(|i| format!("a{i}")).collect();
        let call = format!("{}({})", self.blood_name(), passed.join(", "));
        let answer = if self.fallible {
            format!("try {call}")
        } else {
            format!(".Ok({call})")
        };
        let _ = write!(
            out,
            "    let n: u64 = bridge_arg(args, mut r)\n    let packed: Vec<u8> = []\n    for _i in 0..n {{\n        \
             let a{item}: {} = bridge_arg(args, mut r)\n        let v: Result<{}, Fail> = {answer}\n        \
             bridge_put(v, mut packed)\n    }}\n    bridge_send(move packed, mut out)\n}}\n",
            params[item].1,
            blood_type(&self.returns, source, structs)?
        );
        Ok(out)
    }

    /// The export in `src/glue.blood`.
    fn export(&self, namespace: &str, source: &str, structs: &BTreeSet<String>) -> Result<String> {
        let symbol = self.symbol(namespace);
        let held = self
            .held()
            .map(|(_, class)| class)
            .or(self.class.as_deref().filter(|_| self.method));
        let handle = if held.is_some() { "handle" } else { "_handle" };
        let params = self.blood_params(source, structs)?;
        let reads = self.clock || self.params.iter().any(|p| p.held().is_none());
        let args = if reads { "args" } else { "_args" };
        let mut out = format!(
            "\n@export(\"{symbol}\")\npub fn {symbol}({handle}: u64, {args}: [u8], mut out: [u8]) -> u64 {{\n"
        );
        if reads {
            out.push_str("    let r = bind.reader_with_budget(0, std.u64.MAX, std.u64.MAX)\n");
        }
        let mut passed = Vec::new();
        for (i, (_, ty, changed)) in params.iter().enumerate() {
            if self.params[i].held().is_some() {
                passed.push("this".to_string());
                continue;
            }
            let _ = writeln!(out, "    let a{i}: {ty} = bridge_arg(args, mut r)");
            passed.push(format!("{}a{i}", if *changed { "mut " } else { "" }));
        }
        if self.clock {
            out.push_str(
                "    let ms: f64 = bridge_arg(args, mut r)\n    \
                 let state = std.sync.Shared.new_mutex<u32>(bridge_arg(args, mut r))\n",
            );
        }
        let passed = passed.join(", ");
        let ty = if self.makes.is_some() {
            "u64".to_string()
        } else {
            blood_type(&self.returns, source, structs)?
        };
        let result = format!("Result<{ty}, Fail>");
        let class = type_name(self.makes.as_deref().or(held).unwrap_or_default());
        let target = if self.method {
            format!("this.{}({passed})", ident(&self.name))
        } else {
            format!("{}({passed})", self.blood_name())
        };
        let answer = |call: &str| {
            let answer = if self.fallible {
                format!("try {call}")
            } else {
                format!(".Ok({call})")
            };
            if self.clock {
                format!("provide {{ pinned.Source.At(ms, state) }} {{ {answer} }}")
            } else {
                answer
            }
        };
        if self.makes.is_some() {
            let _ = if self.fallible {
                writeln!(
                    out,
                    "    let v: {result} = match move (try {target}) {{\n        .Ok(value) => .Ok(std.hot.box_new_shared<{class}>(move value))\n        .Err(e) => .Err(e)\n    }}"
                )
            } else {
                writeln!(
                    out,
                    "    let v: {result} = .Ok(std.hot.box_new_shared<{class}>({target}))"
                )
            };
        } else if held.is_some() {
            let _ = writeln!(
                out,
                "    let v: {result} = std.hot.with_box_mut<{class}, {result}>(handle, {{ mut this => {} }})",
                answer(&target)
            );
        } else {
            let _ = writeln!(out, "    let v: {result} = {}", answer(&target));
        }
        let changed: Vec<usize> = (0..params.len()).filter(|&i| params[i].2).collect();
        if changed.is_empty() && !self.clock {
            out.push_str("    bridge_reply(v, mut out)\n}\n");
        } else {
            out.push_str("    let packed = bridge_pack(v)\n");
            for i in changed {
                let _ = writeln!(out, "    BridgeWire.put(a{i}, mut packed.items)");
            }
            if self.clock {
                out.push_str(
                    "    BridgeWire.put(state.with_mutex(|mut n: u32| -> u32 { n }), mut packed.items)\n    \
                     state.release_mutex()\n",
                );
            }
            out.push_str("    bridge_send(move packed, mut out)\n}\n");
        }
        Ok(out)
    }
}

/// `src/port/blood.rs` imports no JSON type.
fn json_path(ty: &str) -> String {
    if ty == "Value" {
        "serde_json::Value".into()
    } else {
        ty.replace("<Value>", "<serde_json::Value>")
    }
}

/// `(field, Rust type, Blood type)` of each C struct the unit passes by value.
type CStructs = Vec<(String, Vec<(String, String)>)>;

fn c_structs(manifest: &Manifest) -> CStructs {
    let mut out: CStructs = Vec::new();
    let types = manifest
        .exports
        .iter()
        .flat_map(|f| f.params.iter().map(|p| &p.ts_type).chain([&f.returns]));
    for s in types.filter_map(|t| crate::codegen_c::c_struct(t)) {
        if out.iter().all(|(name, _)| name != s.rust_name()) {
            let fields = s
                .fields
                .iter()
                .map(|(ty, name)| (crate::codegen_c::abi(ty), name.clone()))
                .collect();
            out.push((s.rust_name().to_string(), fields));
        }
    }
    out
}

fn struct_rs(name: &str, fields: &[(String, String)]) -> String {
    let name = crate::bridge::rust_ident(name);
    let (mut put, mut take) = (String::new(), String::new());
    for (_, field) in fields {
        let field = crate::bridge::rust_ident(field);
        let _ = write!(put, "self.{field}.put(out);");
        let _ = write!(take, "{field}: reply.take(),");
    }
    format!(
        "\nimpl Put for crate::{name} {{\n    fn put(&self, out: &mut Vec<u8>) {{ {put} }}\n}}\n\
         impl Take for crate::{name} {{\n    fn take(reply: &mut Reply) -> Self {{ Self {{ {take} }} }}\n}}\n"
    )
}

fn struct_blood(name: &str, fields: &[(String, String)]) -> String {
    let name = type_name(name);
    let mut out = format!("\n@derive(Copy, std.Eq, std.Show)\npub struct {name} {{\n");
    for (ty, field) in fields {
        let _ = writeln!(out, "    pub {}: {ty}", ident(field));
    }
    let _ = write!(
        out,
        "}}\n\nimpl BridgeWire for {name} {{\n    fn put(x: Self, mut out: buf<u8>) {{\n"
    );
    for (_, field) in fields {
        let _ = writeln!(out, "        BridgeWire.put(x.{}, mut out)", ident(field));
    }
    let _ = write!(
        out,
        "    }}\n    fn take(bytes: [u8], mut r: bind.Reader) -> {name} fails {{ std.Malformed }} {{\n        {name} {{\n"
    );
    for (_, field) in fields {
        let _ = writeln!(
            out,
            "            {}: BridgeWire.take(bytes, mut r)?",
            ident(field)
        );
    }
    out.push_str("        }\n    }\n}\n");
    out
}

/// What a crate's Blood side is generated as. `None` when its port is written in Rust.
pub struct Generated {
    /// `src/port.rs`: the same signatures, with bodies that call Blood.
    pub signatures: String,
    pub runtime: String,
    pub glue: String,
    pub package: String,
    /// `src/port.blood` as a fresh crate gets it.
    pub stubs: String,
}

/// `source` is `src/port.rs`; `blood` is `src/port.blood`, empty when it is not there yet.
pub fn generate(manifest: &Manifest, source: &str, blood: &str) -> Result<Option<Generated>> {
    let source = source.replace("\r\n", "\n");
    let source = source.as_str();
    let mut port = parse(source)?;
    for f in &mut port.functions {
        f.clock = f.makes.is_none() && f.reads_clock(blood);
    }
    if port.functions.is_empty() {
        return Ok(None);
    }
    let namespace = namespace(manifest);
    let structs = c_structs(manifest);
    let names: BTreeSet<String> = structs.iter().map(|(name, _)| name.clone()).collect();

    let mut edits: Vec<(std::ops::Range<usize>, String)> = port
        .functions
        .iter()
        .map(|f| (f.body.clone(), f.shim(&namespace)))
        .collect();
    for class in &port.classes {
        if let Some(fields) = &class.fields {
            edits.push((fields.clone(), "{\n    handle: blood::Handle,\n}".into()));
        }
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
    let mut signatures = source.to_string();
    for (range, text) in edits {
        signatures.replace_range(range, &text);
    }
    // The stub's header asks for the port here. In a Blood crate it goes in `src/port.blood`.
    if let Some(start) = signatures.find("//! Replace each `unimplemented!`")
        && let Some(len) = signatures[start..].find("\n\n")
    {
        signatures.replace_range(
            start..start + len,
            "//! The port itself is `src/port.blood`; the bodies here only call it. To change a type,\n\
             //! change it here, run `blood-anything refresh`, and match it there.",
        );
    }
    if !signatures.contains("\npub mod blood;\n") {
        // The bodies call into the embedded library, which takes `unsafe`.
        const FORBID: &str = "#![forbid(unsafe_code)]\n";
        if signatures.contains("\nmod blood;\n") {
            signatures = signatures.replacen("\nmod blood;\n", "\npub mod blood;\n", 1);
        } else if signatures.contains(FORBID) {
            signatures = signatures.replacen(FORBID, "\npub mod blood;\n", 1);
        } else {
            bail!("{SIGNATURES}: add the line `pub mod blood;` before the first function");
        }
    }

    let regexp = source.contains("RegExp");
    let mut extra = String::new();
    if port.functions.iter().any(|f| f.clock) {
        extra.push_str(CLOCK_RS);
    }
    if crate::codegen::mentions_json_value(source) {
        extra.push_str(JSON_RS);
    }
    if regexp {
        extra.push_str(REGEXP_RS);
    }
    extra.push_str(&crate::codegen_quick::runtime_rs(
        manifest,
        &crate::codegen::parse_port(&signatures),
    ));
    let mut glue = GLUE_BLOOD.replace("{NAMESPACE}", &namespace);
    for (ty, wide) in [
        ("u16", ".to_u64()"),
        ("u32", ".to_u64()"),
        ("u64", ""),
        ("i16", ".to_i64()"),
        ("i32", ".to_i64()"),
        ("i64", ""),
    ] {
        let narrow = if wide.is_empty() {
            String::new()
        } else {
            format!(".to_{ty}()")
        };
        let (number, bits) = if ty.starts_with('i') {
            (
                "bind.unzigzag(bridge_number(bytes, mut r)?)",
                format!("bind.zigzag(x{wide})"),
            )
        } else {
            ("(bridge_number(bytes, mut r)?)", format!("x{wide}"))
        };
        let _ = write!(
            glue,
            "\nimpl BridgeWire for {ty} {{\n    fn put(x: Self, mut out: buf<u8>) {{ x.pack(mut out) }}\n    \
             fn take(bytes: [u8], mut r: bind.Reader) -> {ty} fails {{ std.Malformed }} {{ {number}{narrow} }}\n    \
             fn short(x: Self, mut out: [u8]) -> u64 {{ bridge_short(mut out, {bits}) }}\n}}\n"
        );
    }
    for ty in ["bool", "u8", "i8", "f32"] {
        let _ = write!(
            glue,
            "\nimpl BridgeWire for {ty} {{\n    fn put(x: Self, mut out: buf<u8>) {{ x.pack(mut out) }}\n    \
             fn take(bytes: [u8], mut r: bind.Reader) -> {ty} fails {{ std.Malformed }} {{ bind.Pack.unpack(bytes, mut r)? }}\n}}\n"
        );
    }
    if regexp {
        glue.push_str(REGEXP_BLOOD);
    }
    for (name, fields) in &structs {
        extra.push_str(&struct_rs(name, fields));
        let fields: Vec<(String, String)> = fields
            .iter()
            .map(|(ty, field)| {
                let ty: syn::Type =
                    syn::parse_str(ty).with_context(|| format!("the type of `{field}`"))?;
                Ok((blood_type(&ty, "", &names)?, field.clone()))
            })
            .collect::<Result<_>>()?;
        glue.push_str(&struct_blood(name, &fields));
    }
    glue.push_str(HELPERS_BLOOD);
    let reply = format!("ba_{namespace}_reply");
    let _ = write!(
        glue,
        "\n/// Collects a reply that did not fit its first buffer.\n@export(\"{reply}\")\n\
         pub fn {reply}(handle: u64, _args: [u8], mut out: [u8]) -> u64 {{\n    \
         let packed = std.hot.box_into_inner<Vec<u8>>(handle)\n    std.slice.copy_bytes(mut out, packed.view_of())\n}}\n"
    );
    for class in &port.classes {
        let symbol = format!(
            "ba_{namespace}_drop__{}",
            class.name.trim_start_matches("r#")
        );
        let _ = write!(
            glue,
            "\n@export(\"{symbol}\")\npub fn {symbol}(handle: u64, _args: [u8], mut _out: [u8]) -> u64 {{\n    \
             std.hot.box_drop<{}>(handle)\n    0\n}}\n",
            type_name(&class.name)
        );
    }
    let mut stubs = format!(
        "// The Blood port of `{}`.\n//\n\
         // Replace each `unported(..)` with the port of the source function. Where the source throws\n\
         // or raises, `fail Fail.new(\"TypeName: message\")`: the caller gets an error there too. The\n\
         // signatures come from `{SIGNATURES}`: to change a type, change it there, run\n\
         // `blood-anything refresh`, and match it here. `blood-anything diff` checks behavior\n\
         // against what the source recorded.\nnamespace {namespace}\n",
        manifest.unit
    );
    for class in &port.classes {
        stubs.push('\n');
        for line in &class.docs {
            let _ = writeln!(stubs, "///{line}");
        }
        let _ = writeln!(stubs, "pub struct {} {{}}", type_name(&class.name));
    }
    for f in &port.functions {
        stubs.push('\n');
        stubs.push_str(&f.stub(source, &names)?);
        glue.push_str(&f.export(&namespace, source, &names)?);
    }
    let api = crate::codegen::parse_port(source);
    for batch in &manifest.batches {
        // A batch that cannot be generated is reported where its class is written.
        let Ok(spec) = crate::codegen_batch::spec_with(batch, &api, true) else {
            continue;
        };
        let Some(f) = port
            .functions
            .iter()
            .find(|f| f.class.is_none() && f.name == spec.f.rust_name)
        else {
            continue;
        };
        if spec.custom {
            continue;
        }
        extra.push_str(&f.many_rs(&namespace, &spec));
        if !f.clock {
            glue.push_str(&f.many_blood(&namespace, spec.item, source, &names)?);
        }
    }
    Ok(Some(Generated {
        signatures,
        runtime: RUNTIME_RS
            .replace("{NAMESPACE}", &namespace)
            .replace("{EXTRA}", &extra),
        glue,
        package: format!(
            "Package {{\n    name: \"{}\"\n    version: \"0.1.0\"\n    src: \"src\"\n    ffi: Ffi {{ symbols: [\"ba_*\"] }}\n}}\n",
            namespace.replace('_', "-")
        ),
        stubs,
    }))
}

const HELPERS_BLOOD: &str = r#"
priv fn bridge_arg<T: BridgeWire>(args: [u8], mut r: bind.Reader) -> T {
    BridgeWire.take(args, mut r) catch { std.Malformed { .. } => unported("bridge: malformed argument") }
}

priv fn bridge_pack<T: BridgeWire>(value: Result<T, Fail>) -> Vec<u8> {
    let packed: Vec<u8> = []
    bridge_put(value, mut packed)
    packed
}

priv fn bridge_put<T: BridgeWire>(value: Result<T, Fail>, mut packed: Vec<u8>) {
    match value {
        .Ok(v) => {
            packed.push(0)
            BridgeWire.put(v, mut packed.items)
        }
        .Err(e) => {
            packed.push(1)
            e.message.pack(mut packed.items)
        }
    }
}

/// The reply of a call that changes none of its arguments.
priv fn bridge_reply<T: BridgeWire>(value: Result<T, Fail>, mut out: [u8]) -> u64 {
    if value is .Ok(v) {
        let n = BridgeWire.short(v, mut out)
        if n > 0 {
            out[0] = 0
            return n + 1
        }
    }
    bridge_send(bridge_pack(value), mut out)
}

/// Copies the reply into `out`. One that does not fit waits under a handle that `out` names, and
/// the caller collects it with a second call: the port itself runs once.
priv fn bridge_send(move packed: Vec<u8>, mut out: [u8]) -> u64 {
    let n = packed.len()
    if n <= out.len() {
        let _ = std.slice.copy_bytes(mut out, packed.view_of())
    } else {
        std.bytes.store_u64_le_slice(mut out, 0, std.hot.box_new_shared<Vec<u8>>(move packed))
    }
    n
}
"#;

/// The clock and the random numbers behind `pinned.Source`.
const CLOCK_RS: &str = r#"
std::thread_local! {
    static RANDOM: std::cell::Cell<(Option<u64>, u32, bool)> = const { std::cell::Cell::new((None, 0, false)) };
}

fn pinned<T: std::str::FromStr>(name: &str) -> Option<T> {
    std::env::var(name).ok()?.parse().ok()
}

fn real_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0)
}

/// The time the source saw while it was recorded, or the real one.
pub fn now_ms() -> f64 {
    // Set before the process starts; only the case changes while it runs.
    static NOW: std::sync::LazyLock<Option<i64>> = std::sync::LazyLock::new(|| pinned("BLOOD_ANYTHING_NOW_MS"));
    NOW.map_or_else(real_ms, |ms| ms as f64)
}

/// Where the random numbers go on: each recorded case starts them again.
pub fn random_state() -> u32 {
    static SEED: std::sync::LazyLock<Option<u32>> = std::sync::LazyLock::new(|| pinned("BLOOD_ANYTHING_SEED"));
    let seed = *SEED;
    let case = seed.and_then(|_| pinned::<u64>("BLOOD_ANYTHING_CASE"));
    RANDOM.with(|cell| {
        let (last, mut state, started) = cell.get();
        if !started || (seed.is_some() && case != last) {
            state = seed.unwrap_or_else(|| real_ms().to_bits() as u32);
        }
        cell.set((case, state, true));
        state
    })
}

pub fn keep_random_state(state: u32) {
    RANDOM.with(|cell| cell.set((cell.get().0, state, true)));
}
"#;

/// Whether the crate's port is written in Blood: `src/port.rs` calls the embedded library.
pub fn is_blood(crate_dir: &Path) -> bool {
    std::fs::read_to_string(crate_dir.join(SIGNATURES)).is_ok_and(|text| calls_blood(&text))
}

/// The engine's own tests port to Rust, which needs no Blood compiler.
pub fn rust_ports() -> bool {
    cfg!(debug_assertions) && std::env::var_os("BLOOD_ANYTHING_TEST_RUST").is_some()
}

pub fn calls_blood(signatures: &str) -> bool {
    signatures
        .lines()
        .any(|line| matches!(line, "mod blood;" | "pub mod blood;"))
}

/// Writes the generated half of the Blood port, and `src/port.blood` and `package.blood` when
/// they do not exist. Returns the files it is responsible for.
pub fn sync(crate_dir: &Path) -> Result<Vec<String>> {
    let manifest = Manifest::load(crate_dir)?;
    let source = std::fs::read_to_string(crate_dir.join(SIGNATURES))
        .with_context(|| format!("reading {SIGNATURES}"))?;
    let blood = std::fs::read_to_string(crate_dir.join(PORT)).unwrap_or_default();
    let Some(made) = generate(&manifest, &source, &blood)? else {
        return Ok(Vec::new());
    };
    let cargo =
        std::fs::read_to_string(crate_dir.join("Cargo.toml")).context("reading Cargo.toml")?;
    let mut files = vec![
        (SIGNATURES.to_string(), made.signatures),
        (RUNTIME.to_string(), made.runtime),
        (GLUE.to_string(), made.glue),
        (
            "Cargo.toml".to_string(),
            with_loader(
                &cargo,
                manifest.kind == crate::bridge::Kind::Wasm,
                matches!(
                    manifest.language,
                    crate::lang::Lang::Java | crate::lang::Lang::Kotlin
                ),
            )?,
        ),
    ];
    files.extend(
        helpers(manifest.language)
            .iter()
            .map(|(path, text)| (path.to_string(), text.to_string())),
    );
    if blood.contains("pinned.") || crate_dir.join(PINNED).exists() {
        files.push((PINNED.to_string(), PINNED_BLOOD.to_string()));
    }
    for (path, text) in [(PORT, made.stubs), (PACKAGE, made.package)] {
        if !crate_dir.join(path).try_exists()? {
            files.push((path.to_string(), text));
        }
    }
    crate::bridge::write_files(crate_dir, &files)?;
    Ok(files.into_iter().map(|(path, _)| path).collect())
}

/// `Cargo.toml` with what `src/port/blood.rs` loads the library through.
fn with_loader(cargo: &str, wasm: bool, jvm: bool) -> Result<String> {
    let mut doc: toml_edit::DocumentMut = crate::lang::without_bom(cargo)
        .parse()
        .context("reading Cargo.toml")?;
    let mut need = vec![("cfg(not(target_arch = \"wasm32\"))", "libloading", "0.9")];
    if wasm {
        need.push(("cfg(target_arch = \"wasm32\")", "js-sys", "0.3"));
    }
    if jvm {
        need.push((
            "cfg(all(target_os = \"android\", not(target_arch = \"aarch64\")))",
            "wasmi",
            "2.0",
        ));
    }
    for (cfg, name, version) in need {
        let implicit = || {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            toml_edit::Item::Table(table)
        };
        let target = doc.entry("target").or_insert_with(implicit);
        let table = target
            .as_table_mut()
            .context("`target` in Cargo.toml is not a table")?
            .entry(cfg)
            .or_insert_with(implicit)
            .as_table_mut()
            .context("a target in Cargo.toml is not a table")?
            .entry("dependencies")
            .or_insert_with(toml_edit::table);
        if let Some(table) = table.as_table_like_mut()
            && !table.contains_key(name)
        {
            let mut need = toml_edit::Table::new().into_inline_table();
            need.insert("version", version.into());
            // Blood compiles loops to SIMD, which wasmi leaves out by default.
            need.insert("features", toml_edit::Array::from_iter(["simd"]).into());
            table.insert(
                name,
                if name == "wasmi" {
                    toml_edit::value(need)
                } else {
                    toml_edit::value(version)
                },
            );
        }
    }
    Ok(doc.to_string())
}

/// The file a person or agent writes the port in, relative to the crate.
pub fn port_file(crate_dir: &Path) -> &'static str {
    if is_blood(crate_dir) {
        PORT
    } else {
        SIGNATURES
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Word,
    Number,
    /// One piece of text between a string's quotes and its `$` parts.
    Text,
    Sign,
}

/// A Blood source as tokens with their byte ranges, without comments and `test`/`prop` blocks.
/// The code inside a string's `${..}` is included.
pub fn tokens(text: &str) -> Vec<(Kind, std::ops::Range<usize>)> {
    static TOKEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"^(?:(?P<skip>\s+|//[^\n]*)|(?P<word>[A-Za-z_]\w*)",
            r"|(?P<number>0[xXbBoO]\w+|\d[\d_]*(?:\.\d[\d_]*)?(?:[eE][+-]?\d+)?(?:[iuf]\d+)?)",
            r"|(?P<sign>=>|->|==|!=|<=|>=|&&|\|\||\+=|-=|\*=|/=|\?\?|\?\.|\.\.=?|<<|>>|::|(?s:.)))",
        ))
        .expect("the token pattern compiles")
    });
    fn string(text: &str, at: &mut usize, out: &mut Vec<(Kind, std::ops::Range<usize>)>) {
        let mut from = *at;
        while let Some(c) = text[*at..].chars().next() {
            let ends = c == '"' || (c == '$' && text[*at..].starts_with("${"));
            if ends && from < *at {
                out.push((Kind::Text, from..*at));
            }
            match c {
                '"' => {
                    *at += 1;
                    return;
                }
                '$' if ends => {
                    *at += 2;
                    code(text, at, true, out);
                    from = *at;
                }
                '\\' | '$' => {
                    *at += 1;
                    *at += text[*at..].chars().next().map_or(0, char::len_utf8);
                }
                _ => *at += c.len_utf8(),
            }
        }
    }
    fn code(
        text: &str,
        at: &mut usize,
        nested: bool,
        out: &mut Vec<(Kind, std::ops::Range<usize>)>,
    ) {
        let mut depth = 0usize;
        // The first token of a test block, and the depth its braces opened at.
        let mut test: Option<usize> = None;
        while let Some(found) = TOKEN.captures(&text[*at..]) {
            let start = *at;
            *at += found[0].len();
            if found.name("skip").is_some() {
                continue;
            }
            let kind = if found.name("word").is_some() {
                Kind::Word
            } else if found.name("number").is_some() {
                Kind::Number
            } else {
                Kind::Sign
            };
            match &found[0] {
                "\"" => {
                    string(text, at, out);
                    continue;
                }
                "test" | "prop"
                    if depth == 0 && !nested && text[*at..].trim_start().starts_with('"') =>
                {
                    test = Some(out.len());
                }
                "{" => depth += 1,
                "}" if depth == 0 => {
                    if nested {
                        return;
                    }
                }
                "}" => {
                    depth -= 1;
                    if depth == 0
                        && let Some(first) = test.take()
                    {
                        out.truncate(first);
                        continue;
                    }
                }
                _ => {}
            }
            out.push((kind, start..*at));
        }
    }
    let (mut at, mut out) = (0, Vec::new());
    code(text, &mut at, false, &mut out);
    out
}

/// The files the Blood compiler reads for this crate.
pub fn sources(crate_dir: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "blood") {
                out.push(path);
            }
        }
    }
    let mut out = Vec::new();
    walk(&crate_dir.join("src"), &mut out);
    let package = crate_dir.join(PACKAGE);
    if package.is_file() {
        out.push(package);
    }
    out.sort();
    out
}

/// The Blood code people and agents write: everything but the generated glue.
pub fn written(crate_dir: &Path) -> Vec<PathBuf> {
    let ours: Vec<PathBuf> = [GLUE, PACKAGE]
        .into_iter()
        .chain(HELPERS.map(|(path, _)| path))
        .map(|path| crate_dir.join(path))
        .collect();
    let mut files = sources(crate_dir);
    files.retain(|f| !ours.contains(f));
    files
}

/// Everything in the port that is neither Blood nor generated: Rust that would answer in its
/// place. Empty for a port that is written in Blood.
pub fn rust_in_port(crate_dir: &Path, manifest: &Manifest) -> Result<Vec<String>> {
    let read = |path: &str| {
        std::fs::read_to_string(crate_dir.join(path))
            .map(|text| text.replace("\r\n", "\n"))
            .with_context(|| format!("reading {path}"))
    };
    let source = read(SIGNATURES)?;
    let mut found = Vec::new();
    let line = |node: &dyn Fn() -> proc_macro2::Span| node().start().line;
    let file = syn::parse_file(&source).with_context(|| format!("reading {SIGNATURES}"))?;
    let body = |block: &syn::Block| is_generated(&source[block.span().byte_range()]);
    for item in &file.items {
        let (ours, at) = match item {
            syn::Item::Fn(f) => (body(&f.block), line(&|| f.sig.ident.span())),
            syn::Item::Mod(m) => (
                m.ident == "blood" && m.content.is_none(),
                line(&|| m.span()),
            ),
            syn::Item::Struct(s) => (true, line(&|| s.span())),
            syn::Item::Use(u) => (true, line(&|| u.span())),
            syn::Item::Impl(i) => {
                for item in &i.items {
                    if let syn::ImplItem::Fn(f) = item
                        && !body(&f.block)
                    {
                        found.push(format!(
                            "{SIGNATURES}:{} `{}`",
                            f.sig.ident.span().start().line,
                            f.sig.ident
                        ));
                    }
                }
                (i.trait_.is_none(), line(&|| i.span()))
            }
            other => (false, line(&|| other.span())),
        };
        if !ours {
            found.push(format!("{SIGNATURES}:{at}"));
        }
    }
    if !found.is_empty() {
        return Ok(found);
    }
    // The rest is what `refresh` would write, or it was edited by hand.
    if let Some(made) = generate(manifest, &source, &read(PORT)?)? {
        let squeezed = |text: &str| -> String {
            text.chars()
                .filter(|c| !c.is_whitespace() && *c != ',')
                .collect()
        };
        let formatted = |path: &str, text: &str| {
            crate_dir
                .join(path)
                .parent()
                .and_then(|dir| crate::bridge::rustfmt_text(dir, text))
                .unwrap_or_else(|| text.to_string())
        };
        for (path, text) in [
            (SIGNATURES, formatted(SIGNATURES, &made.signatures)),
            (RUNTIME, formatted(RUNTIME, &made.runtime)),
            (GLUE, made.glue),
        ]
        .into_iter()
        .chain(
            HELPERS
                .into_iter()
                .filter(|(path, _)| crate_dir.join(path).exists())
                .map(|(path, text)| (path, text.to_string())),
        ) {
            if squeezed(&read(path)?) != squeezed(&text) {
                found.push(format!(
                    "{path} is not what `blood-anything refresh` generates"
                ));
            }
        }
    }
    Ok(found)
}

/// A Blood source with the code inside its strings (`"${f(x)}"`) moved out of them, so a scan
/// that skips strings still sees it. Lines stay where they are.
pub fn without_interpolation(text: &str) -> String {
    fn code(chars: &[char], at: &mut usize, nested: bool, out: &mut String) {
        let mut depth = 0;
        while let Some(&c) = chars.get(*at) {
            if c == '/' && chars.get(*at + 1) == Some(&'/') {
                while chars.get(*at).is_some_and(|c| *c != '\n') {
                    out.push(chars[*at]);
                    *at += 1;
                }
                continue;
            }
            *at += 1;
            match c {
                '"' => {
                    out.push('"');
                    string(chars, at, out);
                    continue;
                }
                '{' => depth += 1,
                '}' if nested && depth == 0 => return,
                '}' => depth -= 1,
                _ => {}
            }
            out.push(c);
        }
    }
    fn string(chars: &[char], at: &mut usize, out: &mut String) {
        while let Some(&c) = chars.get(*at) {
            *at += 1;
            match (c, chars.get(*at)) {
                ('\\', Some(&next)) => {
                    out.extend([c, next]);
                    *at += 1;
                }
                ('$', Some('$')) => {
                    out.push('$');
                    *at += 1;
                }
                ('$', Some('{')) => {
                    *at += 1;
                    out.push_str("\" + (");
                    code(chars, at, true, out);
                    out.push_str(") + \"");
                }
                ('"', _) => {
                    out.push('"');
                    return;
                }
                _ => out.push(c),
            }
        }
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut at, mut out) = (0, String::with_capacity(text.len()));
    code(&chars, &mut at, false, &mut out);
    out
}

/// Where the `blood` command is: PATH, then the folders Blood's installers use.
pub fn compiler() -> Option<PathBuf> {
    let exe = format!("blood{}", std::env::consts::EXE_SUFFIX);
    let var = |name| std::env::var_os(name).map(PathBuf::from);
    let home = var("HOME").or_else(|| var("USERPROFILE"));
    let mut folders: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    folders.extend(
        home.iter()
            .flat_map(|h| [h.join(".blood/bin"), h.join(".local/blood")]),
    );
    folders.extend(var("LOCALAPPDATA").map(|d| d.join("Programs/Blood/bin")));
    folders
        .into_iter()
        .map(|d| d.join(&exe))
        .find(|f| f.is_file())
}

/// The oldest compiler the generated code was tested with.
pub const OLDEST: crate::doctor::Version = crate::doctor::Version(0, 0, 19);

pub const INSTALL: &str = if cfg!(windows) {
    // The releases hold no Windows build; this page says where Blood keeps one.
    "https://github.com/QromaDigital/blood-anything/blob/main/docs/install.md#windows"
} else {
    "https://github.com/anomalyco/blood/releases"
};

/// A `blood` command that runs in `dir`, with the libraries the linker needs.
pub fn command(dir: &Path) -> Result<Command> {
    let Some(compiler) = compiler() else {
        return Err(anyhow::Error::new(crate::harness::SetupError::new(
            "the Blood compiler",
            None,
            format!(
                "the `blood` command is not on PATH. Install Blood 0.0.19 or newer from {INSTALL}, \
                 and Clang 16 or newer, which it links with"
            ),
        )));
    };
    let mut cmd = Command::new(compiler);
    cmd.current_dir(dir);
    #[cfg(windows)]
    if std::env::var_os("LIB").is_none()
        && let Some(linker) = find_msvc_tools::find_tool(std::env::consts::ARCH, "link.exe")
    {
        cmd.envs(
            linker
                .env()
                .into_iter()
                .filter(|(key, _)| key.eq_ignore_ascii_case("LIB"))
                .cloned(),
        );
    }
    Ok(cmd)
}

/// Compiles the port to the library `src/port/blood.rs` embeds. `target` is a Blood target
/// triple, `None` for this machine. Does nothing for a port written in Rust.
pub fn build(crate_dir: &Path, target: Option<&str>) -> Result<()> {
    if !is_blood(crate_dir) {
        return Ok(());
    }
    let manifest = Manifest::load(crate_dir)?;
    let file = crate_dir.join(if target == Some(WASM_TARGET) {
        WASM
    } else {
        LIBRARY
    });
    let made = crate_dir.join(".blood-anything/blood-build");
    std::fs::create_dir_all(&made)?;
    let made = made.join(file.file_name().unwrap_or_default());
    compile(
        &mut command(crate_dir)?,
        &namespace(&manifest),
        &made,
        target,
    )?;
    install(&made, &file)?;
    if target.is_none() {
        build_quick(crate_dir, &manifest)?;
    }
    Ok(())
}

/// The WebAssembly that small calls from Node run in. A port that cannot have it gets an empty file,
/// and the native library answers all its calls.
fn build_quick(crate_dir: &Path, manifest: &Manifest) -> Result<()> {
    let signatures = std::fs::read_to_string(crate_dir.join(SIGNATURES))?;
    if !crate::codegen_quick::uses(manifest, &crate::codegen::parse_port(&signatures)) {
        return Ok(());
    }
    let file = crate_dir.join(WASM);
    let made = crate_dir.join(".blood-anything/blood-build/port.wasm");
    if only_computes(crate_dir)? {
        let built = compile(
            &mut command(crate_dir)?,
            &namespace(manifest),
            &made,
            Some(WASM_TARGET),
        )
        .and_then(|()| install(&made, &file));
        let Err(e) = built else {
            return Ok(());
        };
        eprintln!(
            "Note: the port does not build as WebAssembly, so its small calls take the slower native route: {e:#}"
        );
    }
    if std::fs::metadata(&file).map_or(true, |known| known.len() > 0) {
        std::fs::write(&file, []).with_context(|| format!("writing {}", file.display()))?;
    }
    Ok(())
}

/// Every Blood file under `src/` that is not generated, in its subfolders too.
fn only_computes(crate_dir: &Path) -> Result<bool> {
    let generated: Vec<PathBuf> = [GLUE, PINNED]
        .into_iter()
        .chain(helpers(crate::lang::Lang::Ts).iter().map(|(path, _)| *path))
        .map(|path| crate_dir.join(path))
        .collect();
    let mut folders = vec![crate_dir.join("src")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "blood")
                && !generated.contains(&path)
                && !crate::codegen_quick::only_computes(&std::fs::read_to_string(&path)?)
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// The module with its stack pointer, the linker's first global, exported: `src/port/blood.rs`
/// puts it back after a trap.
fn with_stack_pointer(wasm: &[u8]) -> Option<Vec<u8>> {
    const EXPORT: &[u8] = b"\x0f__stack_pointer\x03\x00";
    fn number(bytes: &[u8], at: &mut usize) -> Option<usize> {
        let (mut value, mut shift) = (0, 0);
        loop {
            let byte = *bytes.get(*at)?;
            *at += 1;
            value |= usize::from(byte & 127).checked_shl(shift)?;
            if byte < 128 {
                return Some(value);
            }
            shift += 7;
        }
    }
    fn put(mut value: usize, out: &mut Vec<u8>) {
        while value >= 128 {
            out.push(value as u8 | 128);
            value >>= 7;
        }
        out.push(value as u8);
    }
    let mut out = wasm.get(..8)?.to_vec();
    let (mut at, mut global, mut exported) = (8, false, false);
    while at < wasm.len() {
        let (start, id) = (at, wasm[at]);
        at += 1;
        let len = number(wasm, &mut at)?;
        let body = wasm.get(at..at.checked_add(len)?)?;
        at += len;
        let mut from = 0;
        match id {
            // A mutable i32.
            6 => {
                number(body, &mut from)?;
                global = body.get(from..from + 2)? == [0x7f, 1];
            }
            7 => {
                exported = true;
                let mut made = Vec::new();
                put(number(body, &mut from)? + 1, &mut made);
                made.extend_from_slice(&body[from..]);
                made.extend_from_slice(EXPORT);
                out.push(id);
                put(made.len(), &mut out);
                out.extend_from_slice(&made);
                continue;
            }
            _ => {}
        }
        out.extend_from_slice(&wasm[start..at]);
    }
    (global && exported).then_some(out)
}

/// Cargo compiles the crate again when the file's date changes, so an equal one stays.
fn install(made: &Path, file: &Path) -> Result<()> {
    let mut bytes = std::fs::read(made).with_context(|| format!("reading {}", made.display()))?;
    if made.extension().is_some_and(|e| e == "wasm") {
        bytes = with_stack_pointer(&bytes)
            .with_context(|| format!("{} has an unexpected layout", made.display()))?;
    }
    if std::fs::read(file).ok().as_deref() != Some(&bytes[..]) {
        std::fs::write(file, bytes).with_context(|| format!("writing {}", file.display()))?;
    }
    Ok(())
}

/// The file `src/port/blood.rs` loads the port from on Android.
pub fn android_library(manifest: &Manifest) -> String {
    format!("lib{}.so", namespace(manifest))
}

/// Compiles the port for an ARM64 phone and returns the library, ready to install beside the JNI one.
pub fn build_android(crate_dir: &Path, manifest: &Manifest, ndk: &Path) -> Result<PathBuf> {
    let made = crate_dir.join(".blood-anything/blood-build");
    std::fs::create_dir_all(&made)?;
    // The linker writes this name into the library as its soname.
    let made = made.join(android_library(manifest));
    compile(
        command(crate_dir)?.env("ANDROID_NDK_HOME", ndk),
        &namespace(manifest),
        &made,
        Some(crate::android::Abi::Arm64.triple()),
    )?;
    Ok(made)
}

fn compile(cmd: &mut Command, namespace: &str, made: &Path, target: Option<&str>) -> Result<()> {
    cmd.args(["build", namespace, "--emit", "cdylib", "-o"])
        .arg(made);
    if let Some(target) = target {
        cmd.args(["--target", target]);
    }
    let out = cmd.output().context("running `blood build`")?;
    if !out.status.success() {
        bail!(
            "blood build failed:\n{}",
            [&out.stdout[..], &out.stderr[..]]
                .map(|b| String::from_utf8_lossy(b).trim().to_string())
                .join("\n")
                .trim()
        );
    }
    Ok(())
}

/// Compiles the Blood port of every crate `app_dir` depends on by path, before Cargo reads them.
pub fn build_dependencies(app_dir: &Path) -> Result<()> {
    for dir in crate::lift::path_dependencies(&[app_dir.to_path_buf()], Path::new("")) {
        if dir.join(crate::bridge::MANIFEST).is_file() {
            build(&dir, None)?;
        }
    }
    Ok(())
}

/// Gives a unit that `app lift` made standalone a `build.rs`, so `cargo build` compiles its port.
pub fn standalone(crate_dir: &Path) -> Result<()> {
    let namespace = namespace(&Manifest::load(crate_dir)?);
    std::fs::write(
        crate_dir.join("build.rs"),
        BUILD_RS.replace("{NAMESPACE}", &namespace),
    )?;
    let path = crate_dir.join("Cargo.toml");
    let mut doc: toml_edit::DocumentMut = std::fs::read_to_string(&path)?.parse()?;
    doc["build-dependencies"]["find-msvc-tools"] = toml_edit::value("0.1");
    std::fs::write(&path, doc.to_string()).with_context(|| format!("writing {}", path.display()))
}

// shortcut: compiles for the machine it runs on; pass `--target` when a lifted app cross-compiles.
const BUILD_RS: &str = r#"//! Compiles the Blood port in `src/`, which `src/port/blood.rs` embeds. Needs `blood` on PATH.

use std::path::Path;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=package.blood");
    let made = Path::new(".blood-anything/blood-build/port.cdylib");
    let file = Path::new(".blood-anything/port.cdylib");
    std::fs::create_dir_all(made.parent().unwrap()).unwrap();
    let mut blood = Command::new("blood");
    if cfg!(windows)
        && std::env::var_os("LIB").is_none()
        && let Some(linker) = find_msvc_tools::find_tool(std::env::consts::ARCH, "link.exe")
    {
        blood.envs(linker.env().into_iter().filter(|(key, _)| key.eq_ignore_ascii_case("LIB")).cloned());
    }
    let out = blood
        .args(["build", "{NAMESPACE}", "--emit", "cdylib", "-o"])
        .arg(made)
        .output()
        .expect("the Blood compiler (`blood`) must be on PATH");
    assert!(
        out.status.success(),
        "blood build failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let bytes = std::fs::read(made).unwrap();
    if std::fs::read(file).ok().as_deref() != Some(&bytes[..]) {
        std::fs::write(file, bytes).unwrap();
    }
}
"#;

/// Runs a `blood` verb on the crate: whether it passed, and what it printed.
pub fn run(crate_dir: &Path, args: &[&str]) -> Result<(bool, String)> {
    let mut cmd = command(crate_dir)?;
    let out = crate::process::output(cmd.args(args), crate::process::BUILD)?;
    let text = [&out.stdout[..], &out.stderr[..]]
        .map(|b| String::from_utf8_lossy(b).trim().to_string())
        .join("\n");
    Ok((out.status.success(), text.trim().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stack_pointer_joins_the_exports_of_a_module() {
        let head = b"\0asm\x01\0\0\0";
        let global = b"\x06\x06\x01\x7f\x01\x41\x00\x0b";
        let wasm = [
            &head[..],
            global,
            b"\x07\x05\x01\x01a\x03\x00",
            b"\x00\x01x",
        ]
        .concat();
        let made = [
            &head[..],
            global,
            b"\x07\x17\x02\x01a\x03\x00\x0f__stack_pointer\x03\x00",
            b"\x00\x01x",
        ]
        .concat();
        assert_eq!(with_stack_pointer(&wasm).unwrap(), made);
        // An immutable global is no stack pointer, and a cut module is refused.
        let fixed = [&head[..], b"\x06\x06\x01\x7f\x00\x41\x00\x0b", &wasm[16..]].concat();
        assert_eq!(with_stack_pointer(&fixed), None);
        assert_eq!(with_stack_pointer(&wasm[..wasm.len() - 1]), None);
    }

    #[test]
    fn a_jvm_crate_brings_the_engine_for_the_android_chips_blood_has_no_target_for() {
        let cargo = "[package]\nname = \"a\"\n";
        let made = with_loader(cargo, false, true).unwrap();
        assert!(
            made.contains(r#"wasmi = { version = "2.0", features = ["simd"] }"#),
            "{made}"
        );
        assert_eq!(with_loader(&made, false, true).unwrap(), made);
        assert!(!with_loader(cargo, false, false).unwrap().contains("wasmi"));
    }

    #[test]
    fn tokens_leave_out_comments_and_tests_and_read_the_code_inside_strings() {
        let source = "namespace a // x < y\npub fn f(a: u64) -> str { \"n$$ ${a + 1.5e3}!\" }\n\
                      test \"t\" { assert f(2) == \"9\" }\nfn g() { 1..3 }\n";
        let found: Vec<&str> = tokens(source)
            .into_iter()
            .map(|(_, at)| &source[at])
            .collect();
        assert_eq!(
            found,
            [
                "namespace",
                "a",
                "pub",
                "fn",
                "f",
                "(",
                "a",
                ":",
                "u64",
                ")",
                "->",
                "str",
                "{",
                "n$$ ",
                "a",
                "+",
                "1.5e3",
                "!",
                "}",
                "fn",
                "g",
                "(",
                ")",
                "{",
                "1",
                "..",
                "3",
                "}"
            ]
        );
    }

    #[test]
    fn a_function_declared_by_hand_is_part_of_the_port() {
        let port = parse(
            "pub fn a() -> f64 { unimplemented!() }\npub fn b() { todo!() }\n\
             pub fn helper() -> f64 { 1.0 }\n",
        )
        .unwrap();
        let names: Vec<_> = port.functions.iter().map(|f| &f.name[..]).collect();
        assert_eq!(names, ["a", "b"]);
    }

    #[test]
    fn code_inside_a_string_is_read_as_code() {
        assert_eq!(
            without_interpolation(r#"let s = "a${f("b", { x => x })} $$1" // "${g()}""#),
            r#"let s = "a" + (f("b", { x => x })) + " $1" // "${g()}""#
        );
        assert_eq!(
            without_interpolation("\"\\\"${a}\"\nb"),
            "\"\\\"\" + (a) + \"\"\nb"
        );
    }

    #[test]
    fn keywords_and_taken_names_are_escaped() {
        assert_eq!(ident("match"), "r#match");
        assert_eq!(ident("r#type"), "r#type");
        assert_eq!(ident("text"), "text");
        assert_eq!(type_name("Map"), "MapPort");
    }
}

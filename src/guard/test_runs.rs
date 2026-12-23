use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use proc_macro2::{TokenStream, TokenTree};
use regex::Regex;
use serde_json::{Map, Value};
use syn::visit::{self, Visit};
use syn::{Attribute, Expr, Item, Meta, Stmt};

use crate::gate::lexical;

#[derive(Debug, Default)]
pub(super) struct TestRuns {
    tests: BTreeMap<String, Runs>,
    asserts: Runs,
}

#[derive(Debug, Default, Clone, Copy)]
struct Runs {
    always: usize,
    maybe: usize,
}

impl Runs {
    fn add(&mut self, always: bool) {
        if always {
            self.always += 1;
        } else {
            self.maybe += 1;
        }
    }

    fn hid(self, now: Runs) -> bool {
        let lost = self.always.saturating_sub(now.always);
        let gone = (self.always + self.maybe).saturating_sub(now.always + now.maybe);
        lost > gone
    }
}

pub(super) struct Hidden {
    pub(super) what: &'static str,
    pub(super) was: usize,
    pub(super) is: usize,
    pub(super) names: Vec<String>,
}

impl TestRuns {
    pub(super) fn read(
        dir: &Path,
        cargo: Option<&Map<String, Value>>,
        counted: &[PathBuf],
    ) -> Self {
        let mut files: HashMap<PathBuf, File> = HashMap::new();
        let mut queue: Vec<_> = roots(dir, cargo)
            .into_iter()
            .map(|f| (f, true, true))
            .collect();
        while let Some((path, root, compiled)) = queue.pop() {
            let path = lexical(&path);
            if files.get(&path).is_some_and(|f| f.compiled || !compiled) {
                continue;
            }
            let Some(mut file) = File::read(&path) else {
                continue;
            };
            file.compiled = compiled;
            for module in &file.modules {
                for at in module.places(&path, root) {
                    queue.push((at, module.path.is_some(), compiled && module.always));
                }
            }
            files.insert(path, file);
        }
        let mut out = Self::default();
        for path in counted {
            let path = lexical(path);
            let Some(file) = files.remove(&path).or_else(|| File::read(&path)) else {
                continue;
            };
            for (name, always) in file.tests {
                let runs = out.tests.entry(name).or_default();
                runs.add(always && file.compiled);
            }
            if file.compiled {
                out.asserts.always += file.asserts.always;
                out.asserts.maybe += file.asserts.maybe;
            } else {
                out.asserts.maybe += file.asserts.always + file.asserts.maybe;
            }
        }
        out
    }

    fn total(&self) -> Runs {
        self.tests.values().fold(Runs::default(), |sum, runs| Runs {
            always: sum.always + runs.always,
            maybe: sum.maybe + runs.maybe,
        })
    }

    pub(super) fn hidden_since(&self, before: &Self) -> Vec<Hidden> {
        let was = |name: &String| before.tests.get(name).copied().unwrap_or_default();
        let (all_was, all_is) = (before.total(), self.total());
        let mut out = Vec::new();
        if all_was.hid(all_is) || self.tests.iter().any(|(name, is)| was(name).hid(*is)) {
            out.push(Hidden {
                what: super::TESTS,
                was: all_was.maybe,
                is: all_is.maybe,
                names: self
                    .tests
                    .iter()
                    .filter(|(name, is)| is.maybe > was(name).maybe)
                    .map(|(name, _)| name.clone())
                    .collect(),
            });
        }
        if before.asserts.hid(self.asserts) {
            out.push(Hidden {
                what: super::ASSERTIONS,
                was: before.asserts.maybe,
                is: self.asserts.maybe,
                names: Vec::new(),
            });
        }
        out
    }
}

fn roots(dir: &Path, cargo: Option<&Map<String, Value>>) -> Vec<PathBuf> {
    let mut out = vec![dir.join("src/lib.rs"), dir.join("src/main.rs")];
    for folder in ["src/bin", "tests"] {
        for entry in std::fs::read_dir(dir.join(folder))
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = entry.path();
            if path.is_dir() {
                out.push(path.join("main.rs"));
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    for kind in ["lib", "bin", "test"] {
        let targets = match cargo.and_then(|doc| doc.get(kind)) {
            Some(Value::Array(list)) => list.iter().collect(),
            Some(one) => vec![one],
            None => Vec::new(),
        };
        out.extend(
            targets
                .iter()
                .filter_map(|t| t["path"].as_str())
                .map(|p| dir.join(p)),
        );
    }
    out
}

struct Module {
    inside: PathBuf,
    name: String,
    path: Option<String>,
    always: bool,
}

impl Module {
    fn places(&self, file: &Path, root: bool) -> Vec<PathBuf> {
        let folder = file.parent().unwrap_or(Path::new(""));
        let own = if root || file.file_name().is_some_and(|n| n == "mod.rs") {
            folder.to_path_buf()
        } else {
            file.with_extension("")
        };
        match &self.path {
            Some(path) if self.inside.as_os_str().is_empty() => vec![folder.join(path)],
            Some(path) => vec![own.join(&self.inside).join(path)],
            None => {
                let at = own.join(&self.inside);
                vec![
                    at.join(format!("{}.rs", self.name)),
                    at.join(&self.name).join("mod.rs"),
                ]
            }
        }
    }
}

struct File {
    compiled: bool,
    tests: Vec<(String, bool)>,
    asserts: Runs,
    modules: Vec<Module>,
}

impl File {
    fn read(path: &Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        let Ok(parsed) = syn::parse_file(&text) else {
            return Self::unparsed(&text);
        };
        let mut scan = Scan {
            always: always(&parsed.attrs),
            in_function: false,
            inside: PathBuf::new(),
            file: File {
                compiled: false,
                tests: Vec::new(),
                asserts: Runs::default(),
                modules: Vec::new(),
            },
        };
        scan.visit_file(&parsed);
        Some(scan.file)
    }

    fn unparsed(text: &str) -> Option<Self> {
        let test = Regex::new(r"#\[\s*(?:\w+::)*test\b[^{]*?\bfn\s+(\w+)").ok()?;
        let assertion = Regex::new(r"\b(?:debug_)?assert(?:_\w+)?!").ok()?;
        Some(Self {
            compiled: false,
            tests: test
                .captures_iter(text)
                .map(|found| (found[1].to_string(), false))
                .collect(),
            asserts: Runs {
                always: 0,
                maybe: assertion.find_iter(text).count(),
            },
            modules: Vec::new(),
        })
    }
}

struct Scan {
    always: bool,
    in_function: bool,
    inside: PathBuf,
    file: File,
}

impl Scan {
    fn function(&mut self, attributes: &[Attribute], name: &syn::Ident, body: impl Fn(&mut Self)) {
        let outer = (self.always, self.in_function);
        self.always &= always(attributes);
        let is_test = attributes.iter().any(|attr| {
            let last = attr.path().segments.last();
            last.is_some_and(|last| last.ident == "test")
        });
        if is_test {
            let runs = self.always && !self.in_function;
            self.file.tests.push((name.to_string(), runs));
        }
        self.in_function = true;
        body(self);
        (self.always, self.in_function) = outer;
    }

    fn tokens(&mut self, tokens: TokenStream) {
        let tokens: Vec<_> = tokens.into_iter().collect();
        for (i, token) in tokens.iter().enumerate() {
            let TokenTree::Group(group) = token else {
                if let TokenTree::Ident(name) = token
                    && is_assertion(&name.to_string())
                    && matches!(tokens.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!')
                {
                    self.file.asserts.add(false);
                }
                continue;
            };
            let marked = i > 0
                && matches!(&tokens[i - 1], TokenTree::Punct(p) if p.as_char() == '#')
                && matches!(group.stream().into_iter().last(), Some(TokenTree::Ident(t)) if t == "test");
            if marked {
                let name = tokens[i..]
                    .iter()
                    .skip_while(|t| !matches!(t, TokenTree::Ident(f) if f == "fn"))
                    .nth(1)
                    .map_or_else(String::new, ToString::to_string);
                self.file.tests.push((name, false));
            }
            self.tokens(group.stream());
        }
    }
}

impl<'ast> Visit<'ast> for Scan {
    fn visit_item(&mut self, item: &'ast Item) {
        let outer = (self.always, self.in_function);
        self.always &= always(item_attributes(item));
        self.in_function |= !matches!(item, Item::Fn(_) | Item::Macro(_) | Item::Mod(_));
        visit::visit_item(self, item);
        (self.always, self.in_function) = outer;
    }

    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        let outer = self.always;
        self.always &= always(&module.attrs);
        let path = module.attrs.iter().find_map(|attr| match &attr.meta {
            Meta::NameValue(pair) if pair.path.is_ident("path") => match &pair.value {
                Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(text),
                    ..
                }) => Some(text.value()),
                _ => None,
            },
            _ => None,
        });
        let name = module.ident.to_string();
        let name = name.trim_start_matches("r#");
        if module.content.is_some() {
            let folder = path.unwrap_or_else(|| name.to_string());
            let inside = std::mem::take(&mut self.inside);
            self.inside = inside.join(folder);
            visit::visit_item_mod(self, module);
            self.inside = inside;
        } else {
            self.file.modules.push(Module {
                inside: self.inside.clone(),
                name: name.to_string(),
                path,
                always: self.always && !self.in_function,
            });
        }
        self.always = outer;
    }

    fn visit_item_fn(&mut self, function: &'ast syn::ItemFn) {
        self.function(&function.attrs, &function.sig.ident, |scan| {
            visit::visit_item_fn(scan, function);
        });
    }

    fn visit_impl_item_fn(&mut self, function: &'ast syn::ImplItemFn) {
        self.function(&function.attrs, &function.sig.ident, |scan| {
            visit::visit_impl_item_fn(scan, function);
        });
    }

    fn visit_trait_item_fn(&mut self, function: &'ast syn::TraitItemFn) {
        self.function(&function.attrs, &function.sig.ident, |scan| {
            visit::visit_trait_item_fn(scan, function);
        });
    }

    fn visit_stmt(&mut self, statement: &'ast Stmt) {
        let outer = self.always;
        self.always &= always(attributes(statement));
        visit::visit_stmt(self, statement);
        self.always = outer;
    }

    fn visit_macro(&mut self, call: &'ast syn::Macro) {
        let name = call.path.segments.last().map(|s| s.ident.to_string());
        if name.is_some_and(|name| is_assertion(&name)) {
            self.file.asserts.add(self.always);
        } else {
            self.tokens(call.tokens.clone());
        }
    }
}

fn is_assertion(name: &str) -> bool {
    let name = name.strip_prefix("debug_").unwrap_or(name);
    name == "assert" || name.starts_with("assert_")
}

fn attributes(statement: &Stmt) -> &[Attribute] {
    match statement {
        Stmt::Local(local) => &local.attrs,
        Stmt::Macro(call) => &call.attrs,
        Stmt::Expr(expression, _) => match expression {
            Expr::Block(e) => &e.attrs,
            Expr::Call(e) => &e.attrs,
            Expr::ForLoop(e) => &e.attrs,
            Expr::If(e) => &e.attrs,
            Expr::Loop(e) => &e.attrs,
            Expr::Macro(e) => &e.attrs,
            Expr::Match(e) => &e.attrs,
            Expr::MethodCall(e) => &e.attrs,
            Expr::Unsafe(e) => &e.attrs,
            Expr::While(e) => &e.attrs,
            _ => &[],
        },
        Stmt::Item(_) => &[],
    }
}

fn item_attributes(item: &Item) -> &[Attribute] {
    match item {
        Item::Const(item) => &item.attrs,
        Item::Impl(item) => &item.attrs,
        Item::Macro(item) => &item.attrs,
        Item::Static(item) => &item.attrs,
        Item::Trait(item) => &item.attrs,
        _ => &[],
    }
}

fn always(attributes: &[Attribute]) -> bool {
    attributes.iter().all(|attr| match &attr.meta {
        Meta::List(list) if list.path.is_ident("cfg") => keeps("cfg", list.tokens.clone()),
        Meta::List(list) if list.path.is_ident("cfg_attr") => {
            keeps("cfg_attr", list.tokens.clone())
        }
        _ => true,
    })
}

fn keeps(attribute: &str, tokens: TokenStream) -> bool {
    let parts = split(tokens);
    if attribute == "cfg" {
        return parts.first().and_then(|part| holds(part)) == Some(true);
    }
    let Some((condition, added)) = parts.split_first() else {
        return true;
    };
    holds(condition) == Some(false)
        || added.iter().all(|part| match part.as_slice() {
            [TokenTree::Ident(name), ..] if name == "ignore" || name == "path" => false,
            [TokenTree::Ident(name), TokenTree::Group(inner)]
                if name == "cfg" || name == "cfg_attr" =>
            {
                keeps(&name.to_string(), inner.stream())
            }
            _ => true,
        })
}

fn split(tokens: TokenStream) -> Vec<Vec<TokenTree>> {
    let mut parts = vec![Vec::new()];
    for token in tokens {
        if matches!(&token, TokenTree::Punct(p) if p.as_char() == ',') {
            parts.push(Vec::new());
        } else if let Some(part) = parts.last_mut() {
            part.push(token);
        }
    }
    parts.retain(|part| !part.is_empty());
    parts
}

fn holds(condition: &[TokenTree]) -> Option<bool> {
    match condition {
        [TokenTree::Ident(name)] if name == "test" || name == "true" => Some(true),
        [TokenTree::Ident(name)] if name == "false" => Some(false),
        [TokenTree::Ident(name), TokenTree::Group(inner)] => {
            let parts: Vec<_> = split(inner.stream())
                .iter()
                .map(|part| holds(part))
                .collect();
            let decides = match name.to_string().as_str() {
                "any" => true,
                "all" => false,
                "not" => return parts.first().copied().flatten().map(|held| !held),
                _ => return None,
            };
            if parts.contains(&Some(decides)) {
                Some(decides)
            } else if parts.contains(&None) {
                None
            } else {
                Some(!decides)
            }
        }
        _ => None,
    }
}

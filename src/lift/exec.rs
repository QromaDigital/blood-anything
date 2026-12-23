//! Ask Clippy which calls resolve to process APIs, after rustc has selected
//! targets, expanded macros and resolved methods. Source syntax is used only to
//! recover literal arguments at the reported spans, never to infer a binding.
use crate::walk::Canonical as _;
use anyhow::{Context, Result, bail, ensure};
use proc_macro2::{TokenStream, TokenTree};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;
use syn::Expr;
use syn::parse::Parser;
use syn::spanned::Spanned;
use syn::visit::Visit;

const CONFIG: &str = r#"disallowed-methods = [
    { path = "std::process::Command::new", reason = "lift-command" },
    { path = "std::os::unix::process::CommandExt::exec", reason = "lift-exec" },
    { path = "std::os::unix::process::CommandExt::process_group", reason = "lift-builder" },
    { path = "std::os::unix::process::CommandExt::uid", reason = "lift-builder" },
    { path = "std::os::unix::process::CommandExt::gid", reason = "lift-builder" },
    { path = "std::os::unix::process::CommandExt::arg0", reason = "lift-builder" },
    { path = "std::os::unix::process::CommandExt::pre_exec", reason = "lift-builder" },
    { path = "std::process::Command::arg", reason = "lift-builder" },
    { path = "std::process::Command::args", reason = "lift-builder" },
    { path = "std::process::Command::env", reason = "lift-builder" },
    { path = "std::process::Command::envs", reason = "lift-builder" },
    { path = "std::process::Command::env_remove", reason = "lift-builder" },
    { path = "std::process::Command::env_clear", reason = "lift-builder" },
    { path = "std::process::Command::current_dir", reason = "lift-builder" },
    { path = "std::process::Command::stdin", reason = "lift-builder" },
    { path = "std::process::Command::stdout", reason = "lift-builder" },
    { path = "std::process::Command::stderr", reason = "lift-builder" },
]
"#;

pub(super) type Spawns = BTreeSet<(PathBuf, usize, Option<String>)>;

type Features = BTreeSet<String>;

/// Cargo can build a path dependency more than once (e.g. build vs normal
/// dependency). Keep the actual sets separate: a union can hide negative cfgs.
#[derive(Default)]
pub(super) struct HostGraph {
    dependencies: BTreeMap<PathBuf, BTreeSet<Features>>,
    tools: Option<ProbeTools>,
}

impl HostGraph {
    pub(super) fn unscanned(&self) -> impl Iterator<Item = &PathBuf> {
        self.dependencies.keys()
    }

    pub(super) fn scan(&mut self, dir: &Path, target: &Path, app: bool) -> Result<Spawns> {
        let manifest = dir.join("Cargo.toml").canonical()?;
        let tools = match &self.tools {
            Some(tools) => tools,
            None => self.tools.insert(ProbeTools::new()?),
        };
        let probe = Probe {
            manifest: &manifest,
            target,
            tools,
        };
        let mut spawns = Spawns::new();
        let defaults = probe.run(None, app.then_some(&mut self.dependencies), &mut spawns)?;
        if let Some(variants) = self.dependencies.remove(&manifest) {
            for features in variants.difference(&defaults) {
                let observed = probe.run(Some(features), None, &mut spawns)?;
                ensure!(
                    observed.contains(features),
                    "could not reproduce app dependency features {features:?}"
                );
            }
        }
        Ok(spawns)
    }
}

// One temporary tool per lift, built with the host rustc already required
// by Cargo. No shell quoting, persistent installation or nightly APIs.
struct ProbeTools {
    dir: PathBuf,
    wrapper: PathBuf,
}

impl ProbeTools {
    fn new() -> Result<Self> {
        let dir = crate::app::temp_dir("lift-clippy")?;
        let wrapper = dir.join(format!("probe-wrapper{}", std::env::consts::EXE_SUFFIX));
        let tools = Self { dir, wrapper };
        let source = tools.dir.join("probe_wrapper.rs");
        std::fs::write(&source, include_str!("probe_wrapper.rs.in"))?;
        std::fs::write(tools.dir.join("clippy.toml"), CONFIG)?;
        let output = crate::process::output(
            Command::new("rustc")
                .arg("--edition=2024")
                .arg(source)
                .arg("-o")
                .arg(&tools.wrapper),
            crate::process::BUILD,
        )?;
        ensure!(
            output.status.success(),
            "cannot build process probe: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(tools)
    }
}

impl Drop for ProbeTools {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Probe<'a> {
    manifest: &'a Path,
    target: &'a Path,
    tools: &'a ProbeTools,
}

impl Probe<'_> {
    fn run(
        &self,
        features: Option<&Features>,
        mut dependencies: Option<&mut BTreeMap<PathBuf, BTreeSet<Features>>>,
        spawns: &mut Spawns,
    ) -> Result<BTreeSet<Features>> {
        let scratch = &self.tools.dir;
        let dir = self
            .manifest
            .parent()
            .context("missing package directory")?;
        let report = scratch.join("messages.jsonl");
        let errors = scratch.join("stderr");
        // Cargo's default targets include both lib and bins, but not test harnesses.
        // Keep this probe separate from the normal, project-configured -D warnings
        // gate. Force diagnostics even under a source-level allow attribute.
        let mut cmd = Command::new("cargo");
        cmd.args([
            "clippy",
            "--quiet",
            "--no-deps",
            "--message-format=json",
            "--manifest-path",
        ])
        .arg(self.manifest);
        if let Some(features) = features {
            cmd.args(["--lib", "--no-default-features"]);
            for feature in features {
                cmd.arg("--features").arg(feature);
            }
        }
        // The driver sets bare `--cfg clippy`. Declare only a named value
        // as expected so rustc reports actual uses of the bare predicate,
        // including those expanded from macros, not strings or data inputs.
        cmd.args([
            "--",
            "--force-warn",
            "clippy::disallowed_methods",
            "--force-warn",
            "unexpected_cfgs",
            "--check-cfg",
            "cfg(any())",
            "--check-cfg",
            "cfg(feature,values(any()))",
            "--check-cfg",
            r#"cfg(clippy,values("lift-host-probe"))"#,
        ])
        .env("RUSTC_WRAPPER", &self.tools.wrapper)
        .env("CLIPPY_CONF_DIR", scratch)
        .env("CARGO_TARGET_DIR", self.target)
        // The usual tail capture could drop the first finding in a large crate.
        .stdout(File::create(&report)?)
        .stderr(File::create(&errors)?);
        let status = crate::process::status(&mut cmd, crate::process::BUILD)?;
        let mut files = BTreeMap::<PathBuf, BTreeMap<_, Sites>>::new();
        let mut observed = BTreeSet::new();
        let mut workspace = None;
        let mut complete = false;
        for line in BufReader::new(File::open(report)?).lines() {
            let mut event: Value =
                serde_json::from_str(&line?).context("invalid Cargo diagnostic")?;
            if event["reason"] == "build-finished" {
                complete = event["success"] == true;
                continue;
            }
            if event["reason"] == "compiler-artifact"
                && event["package_id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("path+"))
            {
                let path = Path::new(
                    event["manifest_path"]
                        .as_str()
                        .context("missing artifact manifest")?,
                )
                .canonical()?;
                if matches!(
                    event["target"]["kind"][0].as_str(),
                    Some("custom-build" | "bin")
                ) {
                    continue;
                }
                let enabled: Features = serde_json::from_value(event["features"].take())?;
                if path == self.manifest {
                    observed.insert(enabled);
                } else if let Some(deps) = dependencies.as_deref_mut() {
                    deps.entry(path).or_default().insert(enabled);
                }
                continue;
            }
            if event["reason"] != "compiler-message" {
                continue;
            }
            let msg = &event["message"];
            if msg["level"] == "error" {
                bail!("{}", msg["message"].as_str().unwrap_or("compiler error"));
            }
            if msg["code"]["code"] == "unexpected_cfgs"
                && msg["children"].as_array().is_some_and(|notes| {
                    notes.iter().any(|note| {
                        note["message"]
                            .as_str()
                            .is_some_and(|s| s.contains("lift-host-probe"))
                    })
                })
            {
                let span = primary_span(msg)?;
                bail!(
                    "{}:{}: cfg(clippy) can change the host build",
                    span["file_name"].as_str().context("missing cfg source")?,
                    span["line_start"]
                );
            }
            if msg["code"]["code"] != "clippy::disallowed_methods" {
                continue;
            }
            let kind = msg["children"]
                .as_array()
                .and_then(|notes| {
                    notes
                        .iter()
                        .find_map(|note| match note["message"].as_str()? {
                            "lift-command" => Some(Kind::New),
                            "lift-exec" => Some(Kind::Exec),
                            "lift-builder" => Some(Kind::Builder),
                            _ => None,
                        })
                })
                .context("unrecognized process diagnostic")?;
            let span = primary_span(msg)?;
            let path = Path::new(span["file_name"].as_str().context("missing source path")?);
            let path = workspace_root(self.manifest, &mut workspace)?
                .join(path)
                .canonical()?;
            let target = &event["target"];
            let identity = (
                target["kind"][0]
                    .as_str()
                    .context("missing target kind")?
                    .to_owned(),
                target["name"]
                    .as_str()
                    .context("missing target name")?
                    .to_owned(),
                span["expansion"].to_string(),
            );
            let end = span["byte_end"].as_u64().context("missing byte offset")? as usize;
            let line = span["line_start"].as_u64().context("missing source line")? as usize;
            files
                .entry(path)
                .or_default()
                .entry(identity)
                .or_default()
                .insert(end, (line, kind));
        }
        ensure!(
            status.success() && complete,
            "cargo clippy did not complete: {}",
            std::fs::read_to_string(errors)?.trim()
        );
        for (path, groups) in files {
            let bytes =
                std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
            let source = std::str::from_utf8(&bytes)?;
            // Rustc reports offsets in the original bytes, including the BOM
            // and shebang. Blank them rather than shifting every later span.
            let body = source.strip_prefix('\u{feff}').unwrap_or(source);
            let skip = if let Some(rest) = body.strip_prefix("#!")
                && !rest.trim_start().starts_with('[')
            {
                source.find('\n').unwrap_or(source.len())
            } else {
                source.len() - body.len()
            };
            let mut bytes = bytes;
            bytes[..skip].fill(b' ');
            let source = std::str::from_utf8(&bytes)?;
            let path = path.strip_prefix(dir).unwrap_or(&path);
            let tokens = source
                .parse::<TokenStream>()
                .map_err(|_| anyhow::anyhow!("cannot inspect {}", path.display()))?;
            let syntax = Syntax::parse(tokens);
            for sites in groups.values() {
                syntax.classify(path, sites, spawns);
            }
        }
        Ok(observed)
    }
}

fn workspace_root<'a>(manifest: &Path, workspace: &'a mut Option<PathBuf>) -> Result<&'a Path> {
    if workspace.is_none() {
        let output = crate::process::output(
            Command::new("cargo")
                .args([
                    "locate-project",
                    "--workspace",
                    "--message-format",
                    "plain",
                    "--manifest-path",
                ])
                .arg(manifest),
            crate::process::BUILD,
        )?;
        ensure!(output.status.success(), "cannot locate Cargo workspace");
        let root = PathBuf::from(std::str::from_utf8(&output.stdout)?.trim_end());
        *workspace = root.parent().map(Path::to_owned);
    }
    workspace.as_deref().context("missing workspace root")
}

fn primary_span(msg: &Value) -> Result<&Value> {
    msg["spans"]
        .as_array()
        .and_then(|spans| spans.iter().find(|s| s["is_primary"] == true))
        .context("compiler diagnostic missing its primary span")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    New,
    Builder,
    Exec,
}

type Sites = BTreeMap<usize, (usize, Kind)>;

// Syntax belongs to the file. Resolution belongs to one target and expansion.
// Record only syntactic relationships; never infer a method's identity by name.
#[derive(Default)]
struct Syntax {
    literals: BTreeMap<usize, String>,
    receivers: BTreeMap<usize, usize>,
}

impl Syntax {
    fn parse(tokens: TokenStream) -> Self {
        let mut syntax = Self::default();
        if let Ok(file) = syn::parse2::<syn::File>(tokens.clone()) {
            syntax.visit_file(&file);
        } else if let Ok(stmts) = syn::Block::parse_within.parse2(tokens) {
            for stmt in &stmts {
                syntax.visit_stmt(stmt);
            }
        }
        syntax
    }

    fn classify(&self, path: &Path, sites: &Sites, spawns: &mut Spawns) {
        for (&end, &(line, kind)) in sites {
            match kind {
                Kind::Builder => continue,
                Kind::Exec if self.fresh(end, sites) => continue,
                Kind::Exec => {
                    spawns.insert((path.to_owned(), line, None));
                }
                Kind::New => {
                    spawns.insert((path.to_owned(), line, self.literals.get(&end).cloned()));
                }
            }
        }
    }

    fn fresh(&self, mut end: usize, sites: &Sites) -> bool {
        while let Some(&receiver) = self.receivers.get(&end) {
            match sites.get(&receiver) {
                Some((_, Kind::New)) => return true,
                Some((_, Kind::Builder)) => end = receiver,
                _ => break,
            }
        }
        false
    }

    fn receiver(&mut self, end: usize, expr: &Expr) {
        let receiver = match expr {
            Expr::Reference(r) => return self.receiver(end, &r.expr),
            Expr::Paren(p) => return self.receiver(end, &p.expr),
            Expr::MethodCall(call) => call.method.span().byte_range().end,
            Expr::Call(call) => call.func.span().byte_range().end,
            _ => return,
        };
        self.receivers.insert(end, receiver);
    }
}

impl<'ast> Visit<'ast> for Syntax {
    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.receiver(call.method.span().byte_range().end, &call.receiver);
        syn::visit::visit_expr_method_call(self, call);
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        let end = call.func.span().byte_range().end;
        if let Some(arg) = call.args.first() {
            self.receiver(end, arg);
            self.literal(end, arg);
        }
        syn::visit::visit_expr_call(self, call);
    }

    fn visit_item_macro(&mut self, item: &'ast syn::ItemMacro) {
        if !item.mac.path.is_ident("macro_rules") {
            return;
        }
        // Only parse transcribers. Invocation tokens can be reordered or
        // discarded and do not establish a receiver relationship.
        let mut tokens = item.mac.tokens.clone().into_iter();
        while let Some(token) = tokens.next() {
            if matches!(token, TokenTree::Punct(p) if p.as_char() == '>')
                && let Some(TokenTree::Group(body)) = tokens.next()
            {
                if let Ok(stmts) = syn::Block::parse_within.parse2(transcriber(body.stream())) {
                    for stmt in &stmts {
                        self.visit_stmt(stmt);
                    }
                } else {
                    self.literal_arguments(body.stream());
                }
            }
        }
    }
}

impl Syntax {
    fn literal(&mut self, end: usize, mut arg: &Expr) {
        while let Expr::Reference(r) = arg {
            arg = &r.expr;
        }
        if let Expr::Lit(lit) = arg
            && let syn::Lit::Str(s) = &lit.lit
        {
            self.literals.insert(end, s.value());
        }
    }

    // A repetition can make the enclosing arm invalid as unexpanded Rust.
    // Recover only self-contained literal arguments keyed by callee span;
    // only a compiler-confirmed constructor can consume them. Neither macro
    // invocation arguments nor this fallback establish receiver identity.
    fn literal_arguments(&mut self, tokens: TokenStream) {
        let mut previous = None;
        let mut statement_start = true;
        for token in tokens {
            if let TokenTree::Group(group) = &token {
                if let Some(end) = previous
                    && group.delimiter() == proc_macro2::Delimiter::Parenthesis
                    && let Ok(arg) = syn::parse2::<Expr>(group.stream())
                {
                    self.literal(end, &arg);
                } else if statement_start && group.delimiter() == proc_macro2::Delimiter::Brace {
                    // Descend only into standalone blocks. A metavariable or
                    // repetition can supply the `!` before an invocation group.
                    self.literal_arguments(group.stream());
                }
            }
            statement_start = matches!(&token, TokenTree::Punct(p) if p.as_char() == ';');
            previous = match token {
                TokenTree::Ident(i) => Some(i.span().byte_range().end),
                _ => None,
            };
        }
    }
}

// A sole argument like `.arg($a)` is opaque but does not obscure the
// receiver. Never remove `$` between tokens: it can supply the `!` in a
// nested invocation, where apparent calls are really arbitrary macro input.
fn transcriber(tokens: TokenStream) -> TokenStream {
    tokens
        .into_iter()
        .map(|token| {
            let TokenTree::Group(g) = token else {
                return token;
            };
            let mut inner = g.stream().into_iter();
            let body = if g.delimiter() == proc_macro2::Delimiter::Parenthesis
                && matches!(inner.next(), Some(TokenTree::Punct(p)) if p.as_char() == '$')
                && let Some(TokenTree::Ident(arg)) = inner.next()
                && inner.next().is_none()
            {
                TokenStream::from(TokenTree::Ident(arg))
            } else {
                transcriber(g.stream())
            };
            let mut group = proc_macro2::Group::new(g.delimiter(), body);
            group.set_span(g.span());
            TokenTree::Group(group)
        })
        .collect()
}

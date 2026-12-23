//! The conditions of a source file, and a copy of the file that reports what each one did.
//!
//! The copy keeps every token of the original and only puts calls around expressions, so
//! `a > b` becomes `t(4, (v(4, 0, (a)) > v(4, 1, (b))))`. It is run to choose inputs and to count
//! outcomes, never to record: `cases.jsonl` always comes from the original file.

use std::collections::HashSet;

use oxc_ast::ast::{
    Argument, BinaryExpression, BinaryOperator, CallExpression, CatchClause, ChainElement,
    ChainExpression, ConditionalExpression, DoWhileStatement, Expression, ForStatement,
    IfStatement, JSXText, LogicalExpression, LogicalOperator, Program, RegExpLiteral,
    StringLiteral, SwitchStatement, TSEnumDeclaration, TSType, TemplateLiteral, UnaryOperator,
    WhileStatement,
};
use oxc_ast_visit::{Visit, walk};
use oxc_span::{GetSpan, SourceType, Span};
use serde::Serialize;
use serde_json::{Value, json};
use tree_sitter::Node;

use crate::lang::{Lang, syntax};

const SHOWN_CHARS: usize = 60;
const SHORT_TEXT: usize = 3;
const LONG_RUN: usize = 20;
const HIDDEN: &str = "[hidden]";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub enum Test {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// The left side in the right one.
    In,
    StartsWith,
    EndsWith,
    /// The first operand holds the second.
    Holds,
    /// A regular expression and a text, in either order.
    Matches,
    /// Every character of the text is of one class (`isdigit`).
    Class(String),
    Truthy,
    /// The value before `??` is there.
    Present,
    /// A `case` with its value when it is a plain literal, and the site whose operand is the
    /// value switched on.
    Case(Option<String>, Option<usize>),
    /// A branch with no condition of its own: `default`, with the site of the value switched on,
    /// and `catch`.
    Branch(Option<usize>),
    /// Holds the value switched on. It has no outcome.
    Subject,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Site {
    pub file: String,
    pub line: u32,
    pub column: u32,
    pub text: String,
    pub secret: bool,
    pub test: Test,
}

impl Site {
    /// The outcomes the site can have: `true` and `false`, or only `true` for a branch.
    pub fn outcomes(&self) -> &'static [bool] {
        match self.test {
            Test::Subject => &[],
            Test::Branch(_) | Test::Case(..) => &[true],
            _ => &[true, false],
        }
    }
}

struct Wrap {
    start: usize,
    end: usize,
    before: String,
    after: String,
}

struct Copy<'t> {
    text: &'t str,
    file: &'t str,
    prefix: &'static str,
    parts: Vec<Part>,
    sites: Vec<Site>,
    wraps: Vec<Wrap>,
    first: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Text,
    Pattern,
    Comment,
}

#[derive(Clone, Copy)]
struct Part {
    start: usize,
    end: usize,
    kind: Kind,
}

fn names_a_secret(code: &str) -> bool {
    let code = code.to_uppercase();
    crate::app::SECRET_NAME_PARTS
        .iter()
        .any(|part| code.contains(part))
}

fn plain_words(text: &str) -> bool {
    static WORDS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        let word = r"(?:\p{Lu}?\p{Ll}{1,19}|\p{Lu}{1,19}|\p{Lo}{1,19})";
        regex::Regex::new(&format!(
            r"^[-./:@_]{{0,2}}{word}(?:[-_ .:/]{word})*[:/=]?$"
        ))
        .expect("a fixed pattern")
    });
    text.chars().count() <= SHORT_TEXT || WORDS.is_match(text)
}

fn may_show(part: Kind, inner: &str) -> bool {
    match part {
        Kind::Text => plain_words(inner),
        Kind::Pattern => {
            !crate::personal_data::likely(inner)
                && !inner
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                    .any(|run| run.len() >= LONG_RUN)
        }
        Kind::Comment => false,
    }
}

/// A literal of the source, without what it holds when that may be a secret.
fn literal(text: &str, kind: Kind, secret: bool) -> String {
    let open = text.find(['\'', '"', '`', '/']).unwrap_or(0);
    let quotes = if text[open..].starts_with("\"\"\"") || text[open..].starts_with("'''") {
        3
    } else {
        1
    };
    let close = text
        .rfind(['\'', '"', '`', '/'])
        .map_or(text.len(), |at| at + 1 - quotes);
    let Some(inner) = text.get(open + quotes..close) else {
        return HIDDEN.into();
    };
    if inner.is_empty() || (!secret && may_show(kind, inner)) {
        return text.into();
    }
    format!("{}{HIDDEN}{}", &text[..open + quotes], &text[close..])
}

impl Copy<'_> {
    /// The source from `start` to `end` on one line, without comments and without texts that may
    /// be secrets, and whether the code names one. `on`: what a `case` is compared with does.
    fn shown(&self, start: usize, end: usize, on: bool) -> (String, bool) {
        let first = self.parts.partition_point(|p| p.start < start);
        let mut inside: Vec<Part> = Vec::new();
        for part in self.parts[first..].iter().take_while(|p| p.start < end) {
            if inside.last().is_none_or(|last| last.end <= part.start) {
                inside.push(*part);
            }
        }
        let mut code = String::new();
        let mut at = start;
        for part in &inside {
            code += &self.text[at..part.start];
            at = part.end;
        }
        code += self.text.get(at..end).unwrap_or_default();
        let secret = on || names_a_secret(&code);
        let mut out = String::new();
        let mut at = start;
        for part in &inside {
            out += &self.text[at..part.start];
            out += &match part.kind {
                Kind::Comment => " ".to_string(),
                kind => literal(&self.text[part.start..part.end], kind, secret),
            };
            at = part.end;
        }
        out += self.text.get(at..end).unwrap_or_default();
        let line = out.split_whitespace().collect::<Vec<_>>().join(" ");
        (line, secret)
    }

    fn site(&mut self, start: usize, end: usize, test: Test) -> usize {
        let before = &self.text[..start];
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        let on = match test {
            Test::Case(_, Some(subject)) => self.sites[subject - self.first].secret,
            _ => false,
        };
        let (whole, secret) = self.shown(start, end, on);
        let mut text: String = whole.chars().take(SHOWN_CHARS).collect();
        if text.len() < whole.len() {
            text.push_str("...");
        }
        self.sites.push(Site {
            file: self.file.to_string(),
            line: u32::try_from(line).unwrap_or(u32::MAX),
            column: u32::try_from(column).unwrap_or(u32::MAX),
            text,
            secret,
            test,
        });
        self.first + self.sites.len() - 1
    }

    fn wrap(&mut self, start: usize, end: usize, call: &str) {
        self.wraps.push(Wrap {
            start,
            end,
            before: format!("{}{call}, (", self.prefix),
            after: "))".into(),
        });
    }

    fn insert(&mut self, at: usize, text: String) {
        self.wraps.push(Wrap {
            start: at,
            end: at,
            before: text,
            after: String::new(),
        });
    }

    fn finish(self) -> (String, Vec<Site>) {
        let mut edits: Vec<(usize, u8, usize, usize, &str)> = Vec::new();
        for (i, w) in self.wraps.iter().enumerate() {
            let width = usize::MAX - (w.end - w.start);
            if w.start == w.end {
                edits.push((w.start, 1, 0, i, w.before.as_str()));
                continue;
            }
            edits.push((w.end, 0, w.end - w.start, usize::MAX - i, w.after.as_str()));
            edits.push((w.start, 2, width, i, w.before.as_str()));
        }
        edits.sort();
        let mut out = String::with_capacity(self.text.len() * 2);
        let mut at = 0;
        for (offset, _, _, _, text) in edits {
            out.push_str(&self.text[at..offset]);
            out.push_str(text);
            at = offset;
        }
        out.push_str(&self.text[at..]);
        (out, self.sites)
    }
}

/// The instrumented copy of `text` and its sites, numbered from `first`. `None` when the file did
/// not parse: nothing is known about its conditions then.
pub fn copy(language: Lang, file: &str, text: &str, first: usize) -> Option<(String, Vec<Site>)> {
    match language {
        Lang::Ts => js(file, text, first),
        Lang::Python => python(file, text, first),
        _ => None,
    }
}

fn js(file: &str, text: &str, first: usize) -> Option<(String, Vec<Site>)> {
    let allocator = oxc_allocator::Allocator::default();
    let source_type = SourceType::from_path(file).unwrap_or_else(|_| SourceType::ts());
    let ret = oxc_parser::Parser::new(&allocator, text, source_type).parse();
    if ret.fatal_error {
        return None;
    }
    let mut v = Js(Copy {
        text,
        file,
        prefix: "globalThis.__ra.",
        parts: js_parts(&ret.program),
        sites: Vec::new(),
        wraps: Vec::new(),
        first,
    });
    v.visit_program(&ret.program);
    Some(v.0.finish())
}

#[derive(Default)]
struct Literals(Vec<Part>);

impl Literals {
    fn add(&mut self, span: Span, kind: Kind) {
        let (start, end) = range(span);
        self.0.push(Part { start, end, kind });
    }
}

impl<'a> Visit<'a> for Literals {
    fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
        self.add(it.span, Kind::Text);
    }

    fn visit_template_literal(&mut self, it: &TemplateLiteral<'a>) {
        self.add(it.span, Kind::Text);
        walk::walk_template_literal(self, it);
    }

    fn visit_reg_exp_literal(&mut self, it: &RegExpLiteral<'a>) {
        self.add(it.span, Kind::Pattern);
    }

    fn visit_jsx_text(&mut self, it: &JSXText<'a>) {
        self.add(it.span, Kind::Comment);
    }
}

fn js_parts(program: &Program) -> Vec<Part> {
    let mut found = Literals::default();
    found.visit_program(program);
    for comment in &program.comments {
        found.add(comment.span, Kind::Comment);
    }
    in_order(found.0)
}

fn in_order(mut parts: Vec<Part>) -> Vec<Part> {
    parts.sort_by_key(|p| (p.start, std::cmp::Reverse(p.end)));
    parts
}

fn python_parts(node: Node, out: &mut Vec<Part>) {
    let kind = match node.kind() {
        "string" => Some(Kind::Text),
        "comment" => Some(Kind::Comment),
        _ => None,
    };
    out.extend(kind.map(|kind| Part {
        start: node.start_byte(),
        end: node.end_byte(),
        kind,
    }));
    for child in syntax::named_children(node) {
        python_parts(child, out);
    }
}

struct Js<'t>(Copy<'t>);

fn range(span: Span) -> (usize, usize) {
    (span.start as usize, span.end as usize)
}

fn method(name: &str) -> Option<Test> {
    Some(match name {
        "startsWith" | "startswith" => Test::StartsWith,
        "endsWith" | "endswith" => Test::EndsWith,
        "includes" | "has" => Test::Holds,
        "test" | "exec" | "match" | "fullmatch" | "search" => Test::Matches,
        "isdigit" | "isnumeric" | "isdecimal" => Test::Class("0123456789".into()),
        "isalpha" | "islower" => Test::Class("abcdefgh".into()),
        "isupper" => Test::Class("ABCDEFGH".into()),
        "isalnum" => Test::Class("a1b2c3d4".into()),
        "isspace" => Test::Class(" ".into()),
        _ => return None,
    })
}

impl Js<'_> {
    fn operand(&mut self, site: usize, n: usize, span: Span) {
        let (start, end) = range(span);
        self.0.wrap(start, end, &format!("v({site}, {n}"));
    }

    fn truth(&mut self, span: Span, test: Test) -> usize {
        let (start, end) = range(span);
        let present = test == Test::Present;
        let site = self.0.site(start, end, test);
        let call = if present { "n" } else { "t" };
        self.0.wrap(start, end, &format!("{call}({site}"));
        site
    }

    fn condition(&mut self, e: &Expression) {
        match e.get_inner_expression() {
            Expression::UnaryExpression(u) if u.operator == UnaryOperator::LogicalNot => {
                self.condition(&u.argument);
            }
            Expression::LogicalExpression(l) if l.operator != LogicalOperator::Coalesce => {
                self.condition(&l.right);
            }
            Expression::BinaryExpression(b) if comparison(b.operator).is_some() => {}
            Expression::CallExpression(c) if call_test(c).is_some() => {}
            Expression::ChainExpression(c) if chain_test(c).is_some() => {}
            Expression::BooleanLiteral(_) | Expression::NumericLiteral(_) => {}
            inner => {
                let site = self.truth(inner.span(), Test::Truthy);
                self.operand(site, 0, inner.span());
            }
        }
    }

    fn arguments(&mut self, site: usize, arguments: &[Argument]) {
        for (n, a) in arguments.iter().take(2).enumerate() {
            match a.as_expression() {
                Some(e) => self.operand(site, n + 1, e.span()),
                None => break,
            }
        }
    }

    fn spine<'a>(&mut self, e: &Expression<'a>)
    where
        Self: Visit<'a>,
    {
        match e {
            Expression::CallExpression(c) => {
                self.spine(&c.callee);
                for a in &c.arguments {
                    self.visit_argument(a);
                }
            }
            Expression::StaticMemberExpression(m) => self.spine(&m.object),
            Expression::PrivateFieldExpression(m) => self.spine(&m.object),
            Expression::ComputedMemberExpression(m) => {
                self.spine(&m.object);
                self.visit_expression(&m.expression);
            }
            Expression::TSNonNullExpression(t) => self.spine(&t.expression),
            other => self.visit_expression(other),
        }
    }
}

fn comparison(op: BinaryOperator) -> Option<Test> {
    Some(match op {
        BinaryOperator::Equality | BinaryOperator::StrictEquality => Test::Eq,
        BinaryOperator::Inequality | BinaryOperator::StrictInequality => Test::Ne,
        BinaryOperator::LessThan => Test::Lt,
        BinaryOperator::LessEqualThan => Test::Le,
        BinaryOperator::GreaterThan => Test::Gt,
        BinaryOperator::GreaterEqualThan => Test::Ge,
        BinaryOperator::In => Test::In,
        BinaryOperator::Instanceof => Test::Truthy,
        _ => return None,
    })
}

fn call_test(c: &CallExpression) -> Option<Test> {
    match &c.callee {
        Expression::StaticMemberExpression(m) if !c.optional && !c.arguments.is_empty() => {
            method(m.property.name.as_str())
        }
        _ => None,
    }
}

fn chain_test(c: &ChainExpression) -> Option<Test> {
    match &c.expression {
        ChainElement::CallExpression(c) => call_test(c),
        _ => None,
    }
}

impl<'a> Visit<'a> for Js<'_> {
    fn visit_binary_expression(&mut self, it: &BinaryExpression<'a>) {
        if let Some(test) = comparison(it.operator) {
            let site = self.truth(it.span, test);
            if it.operator != BinaryOperator::Instanceof {
                self.operand(site, 0, it.left.span());
                self.operand(site, 1, it.right.span());
            }
        }
        walk::walk_binary_expression(self, it);
    }

    fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
        if let Some(test) = call_test(it)
            && let Expression::StaticMemberExpression(m) = &it.callee
        {
            let site = self.truth(it.span, test);
            if !matches!(m.object, Expression::Super(_)) {
                self.operand(site, 0, m.object.span());
            }
            self.arguments(site, &it.arguments);
        }
        walk::walk_call_expression(self, it);
    }

    fn visit_chain_expression(&mut self, it: &ChainExpression<'a>) {
        match &it.expression {
            ChainElement::CallExpression(c) => {
                if let Some(test) = call_test(c) {
                    let site = self.truth(it.span, test);
                    self.arguments(site, &c.arguments);
                }
                self.spine(&c.callee);
                for a in &c.arguments {
                    self.visit_argument(a);
                }
            }
            ChainElement::StaticMemberExpression(m) => self.spine(&m.object),
            ChainElement::PrivateFieldExpression(m) => self.spine(&m.object),
            ChainElement::ComputedMemberExpression(m) => {
                self.spine(&m.object);
                self.visit_expression(&m.expression);
            }
            ChainElement::TSNonNullExpression(t) => self.spine(&t.expression),
        }
    }

    fn visit_logical_expression(&mut self, it: &LogicalExpression<'a>) {
        if it.operator == LogicalOperator::Coalesce {
            let site = self.truth(it.left.span(), Test::Present);
            self.operand(site, 0, it.left.span());
        } else {
            self.condition(&it.left);
        }
        walk::walk_logical_expression(self, it);
    }

    fn visit_if_statement(&mut self, it: &IfStatement<'a>) {
        self.condition(&it.test);
        walk::walk_if_statement(self, it);
    }

    fn visit_conditional_expression(&mut self, it: &ConditionalExpression<'a>) {
        self.condition(&it.test);
        walk::walk_conditional_expression(self, it);
    }

    fn visit_while_statement(&mut self, it: &WhileStatement<'a>) {
        self.condition(&it.test);
        walk::walk_while_statement(self, it);
    }

    fn visit_do_while_statement(&mut self, it: &DoWhileStatement<'a>) {
        self.condition(&it.test);
        walk::walk_do_while_statement(self, it);
    }

    fn visit_for_statement(&mut self, it: &ForStatement<'a>) {
        if let Some(test) = &it.test {
            self.condition(test);
        }
        walk::walk_for_statement(self, it);
    }

    fn visit_switch_statement(&mut self, it: &SwitchStatement<'a>) {
        let (start, end) = range(it.discriminant.span());
        let subject = self.0.site(start, end, Test::Subject);
        self.0.wrap(start, end, &format!("d({subject}"));
        for case in &it.cases {
            let Some(test) = &case.test else {
                let site = self.0.site(
                    case.span.start as usize,
                    case.span.start as usize + 7,
                    Test::Branch(Some(subject)),
                );
                let first = case.consequent.first();
                let at = first.map_or(case.span.end, |s| s.span().start) as usize;
                self.0.insert(at, format!("{}h({site}); ", self.0.prefix));
                continue;
            };
            let literal = match test.get_inner_expression() {
                Expression::StringLiteral(s) => Some(json!(s.value.display().to_string())),
                Expression::NumericLiteral(n) => Some(json!(n.value)),
                _ => None,
            };
            let (start, end) = range(test.span());
            let site = self.0.site(
                case.span.start as usize,
                end,
                Test::Case(literal.map(|l| l.to_string()), Some(subject)),
            );
            self.0.wrap(start, end, &format!("c({site}, {subject}"));
        }
        walk::walk_switch_statement(self, it);
    }

    fn visit_catch_clause(&mut self, it: &CatchClause<'a>) {
        let start = it.span.start as usize;
        let site = self.0.site(start, start + 5, Test::Branch(None));
        self.0.insert(
            it.body.span.start as usize + 1,
            format!("{}h({site}); ", self.0.prefix),
        );
        walk::walk_catch_clause(self, it);
    }

    fn visit_ts_type(&mut self, _: &TSType<'a>) {}
    fn visit_ts_enum_declaration(&mut self, _: &TSEnumDeclaration<'a>) {}
}

fn python(file: &str, text: &str, first: usize) -> Option<(String, Vec<Site>)> {
    let tree = syntax::parse(&tree_sitter_python::LANGUAGE.into(), text)?;
    if tree.root_node().has_error() {
        return None;
    }
    let mut parts = Vec::new();
    python_parts(tree.root_node(), &mut parts);
    let mut v = Python {
        copy: Copy {
            text,
            file,
            prefix: "_ra_",
            parts: in_order(parts),
            sites: Vec::new(),
            wraps: Vec::new(),
            first,
        },
        only_tested: HashSet::new(),
    };
    v.visit(tree.root_node());
    Some(v.copy.finish())
}

struct Python<'t> {
    copy: Copy<'t>,
    /// Nodes whose value is only tested for truth, so a `bool` can stand in for it.
    only_tested: HashSet<usize>,
}

fn field<'t>(node: Node<'t>, name: &str) -> Option<Node<'t>> {
    node.child_by_field_name(name)
}

impl Python<'_> {
    fn truth(&mut self, node: Node, test: Test) -> usize {
        let call = if self.only_tested.contains(&node.id()) {
            "c"
        } else {
            "t"
        };
        let site = self.copy.site(node.start_byte(), node.end_byte(), test);
        self.copy.wrap(
            node.start_byte(),
            node.end_byte(),
            &format!("{call}({site}"),
        );
        site
    }

    fn operand(&mut self, site: usize, n: usize, node: Node) {
        self.copy.wrap(
            node.start_byte(),
            node.end_byte(),
            &format!("v({site}, {n}"),
        );
    }

    fn condition(&mut self, node: Node, only: bool) {
        if only {
            self.only_tested.insert(node.id());
        }
        match node.kind() {
            "parenthesized_expression" => {
                for inner in syntax::named_children(node) {
                    if inner.kind() != "comment" {
                        self.condition(inner, only);
                    }
                }
            }
            "not_operator" => {
                if let Some(inner) = field(node, "argument") {
                    self.condition(inner, true);
                }
            }
            "boolean_operator" => {
                if let Some(right) = field(node, "right") {
                    self.condition(right, only);
                }
            }
            "comparison_operator" | "true" | "false" | "integer" => {}
            "call" if self.call_test(node).is_some() => {}
            _ => {
                let site = self.truth(node, Test::Truthy);
                self.operand(site, 0, node);
            }
        }
    }

    fn call_test(&self, node: Node) -> Option<Test> {
        let function = field(node, "function").filter(|f| f.kind() == "attribute")?;
        let name = syntax::text(field(function, "attribute")?, self.copy.text);
        method(name).filter(|t| !matches!(t, Test::Holds) && name != "test" && name != "exec")
    }

    fn comparison(&mut self, node: Node) {
        let mut cursor = node.walk();
        let operators: Vec<String> = node
            .children_by_field_name("operators", &mut cursor)
            .map(|o| syntax::text(o, self.copy.text).to_string())
            .collect();
        let operands: Vec<Node> = syntax::named_children(node)
            .into_iter()
            .filter(|n| n.kind() != "comment")
            .collect();
        let words = operators.join(" ");
        let test = match (words.as_str(), operands.len()) {
            ("==" | "is", 2) => Test::Eq,
            ("!=" | "<>" | "is not", 2) => Test::Ne,
            ("<", 2) => Test::Lt,
            ("<=", 2) => Test::Le,
            (">", 2) => Test::Gt,
            (">=", 2) => Test::Ge,
            ("in", 2) => Test::In,
            _ => Test::Truthy,
        };
        let site = self.truth(node, test);
        for (n, operand) in operands.into_iter().take(2).enumerate() {
            self.operand(site, n, operand);
        }
    }

    fn branch(&mut self, node: Node, label: Node, test: Test) {
        let Some(body) = field(node, "consequence").or_else(|| {
            syntax::named_children(node)
                .into_iter()
                .find(|n| n.kind() == "block")
        }) else {
            return;
        };
        let Some(first) = syntax::named_children(body)
            .into_iter()
            .find(|n| n.kind() != "comment")
        else {
            return;
        };
        let at = first.start_byte();
        let line = self.copy.text[..at].rfind('\n').map_or(0, |i| i + 1);
        let indent = &self.copy.text[line..at];
        let then = if indent.trim().is_empty() {
            format!("\n{indent}")
        } else {
            "; ".into()
        };
        let end = self.copy.text[label.start_byte()..]
            .find('\n')
            .map_or(label.end_byte(), |n| label.start_byte() + n)
            .min(label.end_byte());
        let site = self
            .copy
            .site(node.start_byte(), end.max(node.start_byte()), test);
        self.copy.insert(at, format!("_ra_h({site}){then}"));
    }

    fn visit(&mut self, node: Node) {
        match node.kind() {
            "string"
            | "type"
            | "case_pattern"
            | "import_statement"
            | "import_from_statement"
            | "decorator" => return,
            "if_statement" | "elif_clause" | "while_statement" => {
                if let Some(c) = field(node, "condition") {
                    self.condition(c, true);
                }
            }
            "conditional_expression" => {
                if let Some(c) = syntax::named_children(node)
                    .into_iter()
                    .filter(|n| n.kind() != "comment")
                    .nth(1)
                {
                    self.condition(c, true);
                }
            }
            "assert_statement" | "if_clause" => {
                if let Some(c) = node.named_child(0) {
                    self.condition(c, true);
                }
            }
            "boolean_operator" => {
                if let Some(left) = field(node, "left") {
                    self.condition(left, self.only_tested.contains(&node.id()));
                }
            }
            "comparison_operator" => self.comparison(node),
            "call" => {
                if let Some(test) = self.call_test(node) {
                    let site = self.truth(node, test);
                    if let Some(object) = field(node, "function").and_then(|f| field(f, "object")) {
                        self.operand(site, 0, object);
                    }
                    let arguments = field(node, "arguments").map(syntax::named_children);
                    for (n, a) in arguments.into_iter().flatten().take(2).enumerate() {
                        if matches!(
                            a.kind(),
                            "keyword_argument"
                                | "list_splat"
                                | "dictionary_splat"
                                | "comment"
                                | "for_in_clause"
                        ) {
                            break;
                        }
                        self.operand(site, n + 1, a);
                    }
                }
            }
            "except_clause" => {
                let label = syntax::named_children(node)
                    .into_iter()
                    .find(|n| n.kind() != "block")
                    .unwrap_or(node);
                self.branch(node, label, Test::Branch(None));
            }
            "match_statement" => self.matching(node),
            _ => {}
        }
        for child in syntax::named_children(node) {
            self.visit(child);
        }
    }

    fn matching(&mut self, node: Node) {
        let mut cursor = node.walk();
        let subjects: Vec<Node> = node
            .children_by_field_name("subject", &mut cursor)
            .filter(Node::is_named)
            .collect();
        let subject = match subjects[..] {
            [one] if one.kind() != "list_splat" => {
                let site = self
                    .copy
                    .site(one.start_byte(), one.end_byte(), Test::Subject);
                self.copy
                    .wrap(one.start_byte(), one.end_byte(), &format!("d({site}"));
                Some(site)
            }
            _ => None,
        };
        let Some(body) = field(node, "body") else {
            return;
        };
        for clause in syntax::named_children(body) {
            if clause.kind() != "case_clause" {
                continue;
            }
            let pattern = syntax::named_children(clause)
                .into_iter()
                .find(|n| n.kind() == "case_pattern");
            let Some(pattern) = pattern else { continue };
            let literal = python_literal(syntax::text(pattern, self.copy.text));
            self.branch(
                clause,
                pattern,
                Test::Case(literal.map(|l| l.to_string()), subject),
            );
        }
    }
}

fn python_literal(text: &str) -> Option<Value> {
    if let Ok(n) = text.parse::<i64>() {
        return Some(json!(n));
    }
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let inner = text.strip_prefix(quote)?.strip_suffix(quote)?;
    (!inner.contains(['\\', quote])).then(|| json!(inner))
}

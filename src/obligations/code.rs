use std::collections::BTreeMap;
use std::path::Path;

use oxc_allocator::Allocator;
use oxc_ast::ast::{Directive, JSXText, RegExpLiteral, StringLiteral, TemplateElement};
use oxc_ast_visit::Visit;
use oxc_parser::Parser;
use oxc_span::SourceType;
use tree_sitter::{Language, Node, Tree};

use super::evidence::{Opened, open};
use super::standing::fnv16;
use super::{other_facts, py_file, ts_file};
use crate::lang::Lang;
use crate::lang::syntax::{self, named_children};

pub(super) fn digests<'a>(
    root: &Path,
    lang: Lang,
    ids: impl IntoIterator<Item = &'a str>,
) -> BTreeMap<String, String> {
    let mut by_file: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for id in ids {
        if let Some((file, _)) = named(id) {
            by_file.entry(file).or_default().push(id);
        }
    }
    let mut out = BTreeMap::new();
    for (file, ids) in by_file {
        let Opened::Text(text) = open(root, file) else {
            continue;
        };
        let text = crate::recording::strip_enable_blocks(text);
        out.extend(super::facts::on_stack_for(&text, &|| {
            let source = Source::read(lang, file, &text);
            ids.iter()
                .map(|id| (id.to_string(), source.digest(id)))
                .collect::<Vec<_>>()
        }));
    }
    out
}

pub(super) fn owner(id: &str) -> &str {
    let Some((_, rest)) = named(id) else {
        return id;
    };
    if id.starts_with("error:") {
        rest.split(':').next().unwrap_or(rest)
    } else {
        rest
    }
}

fn named(id: &str) -> Option<(&str, &str)> {
    id.strip_prefix("export:")
        .or_else(|| id.strip_prefix("error:"))?
        .split_once('#')
}

type Span = (usize, usize);

#[derive(Clone, Copy)]
struct Mark {
    span: Span,
    comment: bool,
}

enum Shape {
    Ts(Vec<Mark>),
    Tree(Tree),
    Raw,
}

struct Source {
    lang: Lang,
    text: String,
    bodies: Vec<(String, Span)>,
    aliases: Vec<(String, String)>,
    shape: Shape,
}

impl Source {
    fn read(lang: Lang, file: &str, text: &str) -> Self {
        let mut text = text.replace("\r\n", "\n");
        if lang == Lang::Ts {
            text = text.replace('\r', "\n");
        }
        let mut aliases = Vec::new();
        let (bodies, shape) = match lang {
            Lang::Ts => {
                let facts = ts_file::read(file, &text);
                let mut bodies = facts.bodies;
                bodies.extend(facts.values);
                aliases = facts.aliases;
                (bodies, marks(file, &text).map_or(Shape::Raw, Shape::Ts))
            }
            Lang::Python => match crate::lang::python::parse(&text) {
                Some(tree) => {
                    let facts = py_file::read(file, &text, Some(&tree), &Default::default());
                    (facts.bodies, Shape::Tree(tree))
                }
                None => (Vec::new(), Shape::Raw),
            },
            _ => match syntax::parse(&grammar(lang), &text) {
                Some(tree) => {
                    let bodies = other_facts(lang, file, &text)
                        .named
                        .into_iter()
                        .filter_map(|n| Some((n.name, declaration(&tree, &text, n.line)?)))
                        .collect();
                    (bodies, Shape::Tree(tree))
                }
                None => (Vec::new(), Shape::Raw),
            },
        };
        Self {
            lang,
            text,
            bodies,
            aliases,
            shape,
        }
    }

    fn owner(&self, id: &str) -> Option<&str> {
        let (_, rest) = named(id)?;
        if id.starts_with("export:") {
            let head = rest.split(['.', ':']).next().unwrap_or(rest);
            let local = self.aliases.iter().rev().find(|(name, _)| name == head);
            if let Some((_, local)) = local {
                return self.within(&format!("{local}{}", &rest[head.len()..]));
            }
        }
        self.within(rest)
    }

    fn within(&self, rest: &str) -> Option<&str> {
        let exact = |rest: &str| {
            self.bodies
                .iter()
                .map(|(name, _)| name.as_str())
                .filter(|name| {
                    rest.strip_prefix(name)
                        .is_some_and(|tail| tail.is_empty() || tail.starts_with(':'))
                })
                .max_by_key(|name| name.len())
        };
        exact(rest).or_else(|| exact(rest.split(':').next()?.rsplit_once('.')?.0))
    }

    fn digest(&self, id: &str) -> String {
        let Some(owner) = self.owner(id) else {
            return fnv16(self.text.as_bytes());
        };
        let mut out = Vec::new();
        for (_, span) in self.bodies.iter().filter(|(name, _)| name == owner) {
            self.tokens(*span, &mut out);
            out.push(b'\n');
        }
        fnv16(&out)
    }

    fn tokens(&self, (from, to): Span, out: &mut Vec<u8>) {
        let raw = &self.text.as_bytes()[from..to];
        match &self.shape {
            Shape::Ts(marks) => ts_tokens(self.text.as_bytes(), marks, (from, to), out),
            Shape::Tree(tree) => match tree.root_node().descendant_for_byte_range(from, to) {
                Some(node) if node.has_error() || node.byte_range() != (from..to) => {
                    out.extend(raw);
                }
                Some(node) if self.lang == Lang::Python => python_tokens(node, &self.text, out),
                Some(node) => tree_tokens(self.lang, node, &self.text, out),
                None => out.extend(raw),
            },
            Shape::Raw => out.extend(raw),
        }
    }
}

fn grammar(lang: Lang) -> Language {
    match lang {
        Lang::C => tree_sitter_c::LANGUAGE.into(),
        Lang::Csharp => tree_sitter_c_sharp::LANGUAGE.into(),
        Lang::Go => tree_sitter_go::LANGUAGE.into(),
        Lang::Java => tree_sitter_java::LANGUAGE.into(),
        Lang::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
        Lang::Php => tree_sitter_php::LANGUAGE_PHP.into(),
        Lang::Powershell => tree_sitter_powershell::LANGUAGE.into(),
        Lang::Ruby => tree_sitter_ruby::LANGUAGE.into(),
        Lang::Swift => tree_sitter_swift::LANGUAGE.into(),
        Lang::Ts | Lang::Python => tree_sitter_python::LANGUAGE.into(),
    }
}

const DECLARATIONS: [&str; 22] = [
    "class",
    "class_declaration",
    "class_statement",
    "constructor_declaration",
    "enum_declaration",
    "function_declaration",
    "function_definition",
    "function_statement",
    "init_declaration",
    "interface_declaration",
    "local_function_statement",
    "method",
    "method_declaration",
    "method_definition",
    "module",
    "object_declaration",
    "protocol_declaration",
    "record_declaration",
    "secondary_constructor",
    "singleton_method",
    "struct_declaration",
    "type_declaration",
];

fn declaration(tree: &Tree, text: &str, line: u32) -> Option<Span> {
    let row = (line as usize).checked_sub(1)?;
    let start: usize = text.split_inclusive('\n').take(row).map(str::len).sum();
    let code = text.get(start..)?.lines().next()?;
    let at = start + (code.len() - code.trim_start().len());
    let root = tree.root_node();
    let mut node = root.descendant_for_byte_range(at, at)?;
    while !(node.is_named() && DECLARATIONS.contains(&node.kind())) {
        match node.parent() {
            Some(up) if up != root => node = up,
            _ => break,
        }
    }
    (node != root).then(|| (node.start_byte(), node.end_byte()))
}

fn marks(file: &str, text: &str) -> Option<Vec<Mark>> {
    struct Literals(Vec<Mark>);
    impl Literals {
        fn add(&mut self, span: oxc_span::Span, comment: bool) {
            self.0.push(Mark {
                span: (span.start as usize, span.end as usize),
                comment,
            });
        }
    }
    impl<'a> Visit<'a> for Literals {
        fn visit_string_literal(&mut self, it: &StringLiteral<'a>) {
            self.add(it.span, false);
        }
        fn visit_directive(&mut self, it: &Directive<'a>) {
            self.add(it.expression.span, false);
        }
        fn visit_template_element(&mut self, it: &TemplateElement<'a>) {
            self.add(it.span, false);
        }
        fn visit_reg_exp_literal(&mut self, it: &RegExpLiteral<'a>) {
            self.add(it.span, false);
        }
        fn visit_jsx_text(&mut self, it: &JSXText<'a>) {
            self.add(it.span, false);
        }
    }
    if text.contains(['\u{2028}', '\u{2029}']) || ts_file::nests_too_deep(text).is_some() {
        return None;
    }
    let source_type = SourceType::from_path(file).unwrap_or_else(|_| SourceType::ts());
    let allocator = Allocator::default();
    let ret = Parser::new(&allocator, text, source_type).parse();
    if ret.fatal_error || !ret.diagnostics.is_empty() {
        return None;
    }
    let mut found = Literals(Vec::new());
    found.visit_program(&ret.program);
    for comment in &ret.program.comments {
        found.add(comment.span, true);
    }
    found.0.sort_by_key(|m| m.span);
    Some(found.0)
}

fn python_tokens(node: Node, source: &str, out: &mut Vec<u8>) {
    let text = &source[node.byte_range()];
    match node.kind() {
        "comment" => return,
        "string" => {
            let body = text.strip_prefix('\'').and_then(|t| t.strip_suffix('\''));
            match body.filter(|b| !b.contains(['\'', '"', '\\'])) {
                Some(body) => out.extend(format!("\"{body}\"").into_bytes()),
                None => out.extend(text.as_bytes()),
            }
            out.push(b'\n');
            return;
        }
        "block" => {
            out.extend(b"{\n");
            for child in named_children(node) {
                python_tokens(child, source, out);
                if child.kind() != "comment" {
                    out.extend(b";\n");
                }
            }
            out.extend(b"}\n");
            return;
        }
        _ => {}
    }
    if node.child_count() == 0 {
        if text != ";" {
            out.extend(text.as_bytes());
            out.push(b'\n');
        }
        return;
    }
    let mut cursor = node.walk();
    let children: Vec<Node> = node
        .children(&mut cursor)
        .filter(|c| c.kind() != "comment")
        .collect();
    let one_tuple = (node.kind() == "tuple" && children.len() <= 4)
        || (node.kind() == "subscript" && children.len() <= 5);
    for (i, child) in children.iter().enumerate() {
        let closes = children
            .get(i + 1)
            .is_some_and(|next| matches!(next.kind(), ")" | "]" | "}"));
        if child.kind() == "," && closes && !one_tuple {
            continue;
        }
        python_tokens(*child, source, out);
    }
}

fn tree_tokens(lang: Lang, node: Node, source: &str, out: &mut Vec<u8>) {
    let (kind, text) = (node.kind(), &source[node.byte_range()]);
    if kind.contains("comment") {
        return;
    }
    let whole = ["string", "regex", "heredoc", "char", "text"];
    if node.child_count() == 0 || whole.iter().any(|part| kind.contains(part)) {
        if !text.trim().is_empty() {
            out.extend(text.as_bytes());
            out.push(b'\n');
        }
        return;
    }
    let mut cursor = node.walk();
    let children: Vec<Node> = node
        .children(&mut cursor)
        .filter(|c| !c.kind().contains("comment"))
        .collect();
    let optional = matches!(
        lang,
        Lang::Go | Lang::Kotlin | Lang::Swift | Lang::Ruby | Lang::Powershell
    ) && !kind.contains("for");
    out.extend(format!("({kind}\n").into_bytes());
    let mut at = node.start_byte();
    for (i, child) in children.iter().enumerate() {
        let gap = source[at.min(child.start_byte())..child.start_byte()].trim();
        if !gap.is_empty() && !node_has_comment(node, at, child.start_byte()) {
            out.extend(gap.as_bytes());
            out.push(b'\n');
        }
        at = child.end_byte();
        let closes = children
            .get(i + 1)
            .is_some_and(|next| matches!(next.kind(), ")" | "]" | "}"));
        if (child.kind() == "," && closes) || (child.kind() == ";" && optional) {
            continue;
        }
        tree_tokens(lang, *child, source, out);
    }
    out.extend(b")\n");
}

fn node_has_comment(node: Node, from: usize, to: usize) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .any(|c| c.kind().contains("comment") && c.start_byte() >= from && c.end_byte() <= to)
}

fn ts_tokens(source: &[u8], marks: &[Mark], (from, to): Span, out: &mut Vec<u8>) {
    let word = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$') || b >= 0x80;
    let start = out.len();
    let mut marks = marks[marks.partition_point(|m| m.span.0 < from)..]
        .iter()
        .peekable();
    let (mut space, mut newline) = (false, false);
    let mut at = from;
    while at < to {
        while marks.next_if(|m| m.span.0 < at).is_some() {}
        let mark = marks.next_if(|m| m.span.0 == at && m.span.1 > at);
        let end = mark.map_or(at + 1, |m| m.span.1);
        let piece = &source[at..end];
        at = end;
        let blank = mark.is_none() && piece[0].is_ascii_whitespace();
        if blank || mark.is_some_and(|m| m.comment) {
            space = true;
            newline |= piece.contains(&b'\n');
            continue;
        }
        let (c, before) = (piece[0], &out[start..]);
        if newline && ends_a_statement(before, &source[end - piece.len()..to]) {
            out.push(b'\n');
        } else if space
            && before
                .last()
                .is_some_and(|l| (word(c) && word(*l)) || joins(*l, c))
        {
            out.push(b' ');
        }
        space = false;
        newline = false;
        if mark.is_some() {
            let quoted = piece.len() > 1 && matches!(c, b'"' | b'\'') && piece.last() == Some(&c);
            if quoted {
                out.push(b'"');
                out.extend(&piece[1..piece.len() - 1]);
                out.push(b'"');
            } else {
                out.extend(piece);
            }
            continue;
        }
        let before = &out[start..];
        if matches!(c, b')' | b']' | b'}')
            && before.last() == Some(&b',')
            && !matches!(before.iter().rev().nth(1), None | Some(b',' | b'['))
        {
            out.pop();
        }
        if c == b'}' && out[start..].last() == Some(&b';') {
            out.pop();
        }
        out.push(c);
    }
}

fn joins(last: u8, next: u8) -> bool {
    (last == next && b"+-/<".contains(&next)) || (last == b'!' && next == b'=')
}

fn ends_a_statement(before: &[u8], after: &[u8]) -> bool {
    let word = before
        .rsplit(|b| !b.is_ascii_alphanumeric() && !matches!(b, b'_' | b'$'))
        .next()
        .unwrap_or_default();
    let alone: [&[u8]; 6] = [
        b"return",
        b"throw",
        b"break",
        b"continue",
        b"yield",
        b"async",
    ];
    let modifiers: [&[u8]; 10] = [
        b"get",
        b"set",
        b"accessor",
        b"type",
        b"abstract",
        b"declare",
        b"interface",
        b"namespace",
        b"module",
        b"using",
    ];
    let not = after.starts_with(b"!") && !after.starts_with(b"!=");
    !before.is_empty()
        && (after.starts_with(b"++")
            || after.starts_with(b"--")
            || alone.contains(&word)
            || (modifiers.contains(&word) && !b".,;:=()[]{}<>?".contains(&after[0]))
            || (not && !b"=(,&|?:{};[!+-*/%<>~^".contains(&before[before.len() - 1])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(lang: Lang, file: &str, text: &str, rest: &str) -> String {
        let source = Source::read(lang, file, text);
        let end = [format!(".{rest}"), format!("::{rest}")];
        let name = source
            .bodies
            .iter()
            .map(|(name, _)| name.as_str())
            .find(|name| end.iter().any(|end| name.ends_with(end)));
        let name = name.filter(|_| lang != Lang::Ts).unwrap_or(rest);
        let id = format!("export:{file}#{name}");
        assert!(source.owner(&id).is_some(), "{id}: {:?}", source.bodies);
        source.digest(&id)
    }

    #[test]
    fn a_formatter_changes_nothing_and_the_code_changes_the_digest() {
        let ts = "export function f(a: string, b: number) {\n  return g(a, 'x y', /a b/) + b // sum\n}\n";
        let same = "export function f(\n    a: string,\n    b: number,\n) {\n    /* sum */ return g(\n        a,\n        \"x y\",\n        /a b/,\n    ) + b\n}\n";
        let read = |text: &str| of(Lang::Ts, "a.ts", text, "f");
        assert_eq!(read(ts), read(same));
        for changed in [
            ts.replace("x y", "x  y"),
            ts.replace("x y", "xy"),
            ts.replace("/a b/", "/ab/"),
            ts.replace("+ b", "- b"),
            ts.replace("'x y'", "`x y`"),
            ts.replace("return g", "return\n    g"),
            ts.replace("return g", "return /* a\n */ g"),
        ] {
            assert_ne!(read(ts), read(&changed), "{changed}");
        }
    }

    #[test]
    fn python_indentation_that_moves_a_statement_changes_the_digest() {
        let py = "def f(a):\n    if a > 1:\n        g(a, 'x')\n        h()\n    return (a,)\n";
        let read = |text: &str| of(Lang::Python, "a.py", text, "f");
        let same = "def f(\n  a,\n):\n  # why\n  if a > 1:\n    g(\n      a,\n      \"x\",\n    )\n    h()\n  return (a,)\n";
        assert_eq!(read(py), read(same));
        for changed in [
            py.replace("        h()", "    h()"),
            py.replace("(a,)", "(a)"),
            py.replace("> 1", ">= 1"),
        ] {
            assert_ne!(read(py), read(&changed), "{changed}");
        }
    }

    #[test]
    fn a_method_a_class_and_a_statement_are_read_from_the_id() {
        let ts = "export class Box {\n  get(x: number) {\n    if (x < 0) throw new Error('a:b')\n    return x\n  }\n  put() { return 1 }\n}\n";
        let edited = ts.replace("return 1", "return 2");
        let read = |text: &str, rest: &str| of(Lang::Ts, "a.ts", text, rest);
        let path = "Box.get:throw new Error('a:b')";
        assert_eq!(read(ts, path), read(&edited, path));
        assert_ne!(read(ts, "Box"), read(&edited, "Box"));
        assert_eq!(
            owner("error:a.ts#Box.get:throw new Error('a:b')"),
            "Box.get"
        );
        assert_eq!(owner("export:a.ts#Box"), "Box");
    }

    #[test]
    fn a_language_read_by_lines_has_a_digest_too() {
        let go = "package a\n\nfunc F(x int) int {\n\treturn x + 1 // one\n}\n\nfunc G(x int) int {\n\treturn x\n}\n";
        let read = |text: &str| of(Lang::Go, "a.go", text, "F");
        assert_eq!(read(go), read(&go.replace("return x\n", "return x - 1\n")));
        assert_eq!(read(go), read(&go.replace("// one", "// 1")));
        assert_ne!(read(go), read(&go.replace("x + 1", "x + 2")));
        let two = go.replace("return x + 1", "y := x\n\t-g(y)\n\treturn y");
        assert_ne!(read(&two), read(&two.replace("x\n\t-g", "x - g")));
    }

    #[test]
    fn a_line_break_before_an_increment_is_code() {
        let ts = "export function f(a: number, b: number) {\n  a\n  ++b\n  return a + b\n}\n";
        let moved = ts.replace("a\n  ++b", "a++\n  b");
        let read = |text: &str| of(Lang::Ts, "a.ts", text, "f");
        assert_ne!(read(ts), read(&moved));
    }
    #[test]
    fn a_change_that_looks_like_formatting_still_changes_the_digest() {
        let ts = |text: &str| of(Lang::Ts, "a.tsx", text, "f");
        for (a, b) in [
            ("a.match(/x  y/)", "a.match(/x y/)"),
            ("a.match(/ x/)", "a.match(/x/)"),
            ("a + ++b", "a++ + b"),
            ("a - --b", "a-- - b"),
            ("a // c\r + b", "a // c + b"),
            ("a\r ++b", "a ++; b"),
            ("`x  ${a}`", "`x ${a}`"),
            ("<b>a  b</b>", "<b>a b</b>"),
            ("[a,,]", "[a,]"),
        ] {
            let wrap = |x: &str| format!("export function f(a, b) {{\n  return {x}\n}}\n");
            assert_ne!(ts(&wrap(a)), ts(&wrap(b)), "{a}");
        }
        let cr = "export function f(a) {\r  return\r  a\r}\r";
        assert_ne!(ts(cr), ts(&cr.replace("return\r", "return ")));
        for (lang, file, text, from, to) in [
            (
                Lang::Ruby,
                "a.rb",
                "module M\n  def self.f(a)\n    a =~ /x  y/\n  end\nend\n",
                "x  y",
                "x y",
            ),
            (
                Lang::Ruby,
                "a.rb",
                "module M\n  def self.f(a)\n    g -1\n  end\nend\n",
                "g -1",
                "g - 1",
            ),
            (
                Lang::Ruby,
                "a.rb",
                "module M\n  def self.f(a)\n    <<~T\n    x  y\n  T\n  end\nend\n",
                "x  y",
                "x y",
            ),
            (
                Lang::Go,
                "a.go",
                "package a\n\nfunc F(a *int, b int) int {\n\treturn b & ^*a\n}\n",
                "b & ^*a",
                "b ^ *a",
            ),
            (
                Lang::Java,
                "A.java",
                "public class A {\n  public static int f(int a, int b) {\n    return a + ++b;\n  }\n}\n",
                "a + ++b",
                "a++ + b",
            ),
        ] {
            assert!(text.contains(from));
            let rest = if lang == Lang::Go { "F" } else { "f" };
            let read = |text: &str| of(lang, file, text, rest);
            assert_ne!(read(text), read(&text.replace(from, to)), "{text}");
        }
    }

    #[test]
    fn an_exported_name_is_followed_to_the_body_it_names() {
        for text in [
            "function local(a) { return a + 1 }\nfunction other() { return 5 }\nexport { local as f }\n",
            "function local(a) { return a + 1 }\nfunction other() { return 5 }\nexports.f = local\n",
            "const local = (a) => a + 1\nfunction other() { return 5 }\nexport { local as f }\n",
            "function other() { return 5 }\nexport const f = wrap((a) => a + 1)\n",
        ] {
            let read = |text: &str| of(Lang::Ts, "a.js", text, "f");
            assert_ne!(read(text), read(&text.replace("+ 1", "+ 2")), "{text}");
            assert_eq!(
                read(text),
                read(&text.replace("return 5", "return 6")),
                "{text}"
            );
        }
        for text in [
            "function other() { return 5 }\nexport default function named(a) { return a + 1 }\n",
            "function other() { return 5 }\nfunction named(a) { return a + 1 }\nexport default named\n",
            "function other() { return 5 }\nexport default function (a) { return a + 1 }\n",
        ] {
            let read = |text: &str| of(Lang::Ts, "a.ts", text, "default");
            assert_ne!(read(text), read(&text.replace("+ 1", "+ 2")), "{text}");
            assert_eq!(
                read(text),
                read(&text.replace("return 5", "return 6")),
                "{text}"
            );
        }
        let class = "class Inner {\n  get(a) { return a + 1 }\n  put() { return 5 }\n}\nexport { Inner as Box }\n";
        let read = |text: &str| of(Lang::Ts, "a.ts", text, "Box.get");
        assert_ne!(read(class), read(&class.replace("+ 1", "+ 2")));
        assert_eq!(read(class), read(&class.replace("return 5", "return 6")));
    }

    #[test]
    fn an_expression_body_is_part_of_the_function() {
        for (lang, file, text, rest) in [
            (
                Lang::Kotlin,
                "a.kt",
                "fun f(x: Int): Int =\n    x + 1\n\nfun g(): Int = 5\n",
                "f",
            ),
            (
                Lang::Csharp,
                "A.cs",
                "public static class A {\n  public static int F(int x)\n    => x + 1;\n  public static int G() => 5;\n}\n",
                "F",
            ),
            (
                Lang::Ruby,
                "a.rb",
                "module M\n  def self.f(x) =\n    x + 1\n\n  def self.g = 5\nend\n",
                "f",
            ),
            (
                Lang::Swift,
                "a.swift",
                "public func f(_ x: Int) -> Int {\n    x + 1\n}\n\npublic func g() -> Int { 5 }\n",
                "f",
            ),
        ] {
            let read = |text: &str| of(lang, file, text, rest);
            assert_ne!(read(text), read(&text.replace("x + 1", "x + 2")), "{text}");
        }
    }

    #[test]
    fn a_rewrapped_chain_is_formatting() {
        for (lang, file, text) in [
            (
                Lang::Ruby,
                "a.rb",
                "module M\n  def self.f(a)\n    a\n        .b\n        .c(1)\n  end\nend\n",
            ),
            (
                Lang::Kotlin,
                "a.kt",
                "fun f(a: A): B {\n    return a\n        .b()\n        .c(1)\n}\n",
            ),
            (
                Lang::Swift,
                "a.swift",
                "public func f(a: A) -> B {\n    return a\n        .b()\n        .c(1)\n}\n",
            ),
        ] {
            let flat = text.replace("\n        .", ".");
            assert_ne!(text, flat);
            assert_eq!(
                of(lang, file, text, "f"),
                of(lang, file, &flat, "f"),
                "{text}"
            );
        }
    }

    #[test]
    fn a_function_that_is_not_found_is_tied_to_its_whole_file() {
        let ts = "export * from './b'\nconst x = 1\n";
        let read = |text: &str| Source::read(Lang::Ts, "a.ts", text).digest("export:a.ts#f");
        assert_ne!(read(ts), read(&ts.replace("= 1", "= 2")));
    }
}

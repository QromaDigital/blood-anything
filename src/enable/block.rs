use std::borrow::Cow;

use super::{END, START, find_block};
use crate::lang::Lang;

pub(super) const NOTE: &str = "While this block is here, callers get the Blood port: edits to the functions it lists have no effect until the port changes too. `blood-anything map --check` tells when the original changed.";

const ANY: &str = "blood-anything any string";
const LISTED: &str = "blood_anything_listed_names";
const SWITCHED: &str = "blood_anything_switched_names";
const INDENT: char = '\u{1}';
const DEDENT: char = '\u{2}';

#[derive(Debug, PartialEq)]
pub(super) enum State {
    Off,
    On { names: Vec<String> },
    Broken(String),
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word(String),
    Text(String),
    Mark(char),
    Comment(String),
}

struct Matched {
    names: Vec<String>,
    used: usize,
    complete: bool,
}

pub(super) fn js_variable(crate_name: &str) -> String {
    format!("__bloodAnything_{}", crate::front_door::ident(crate_name))
}

pub(super) fn python_function(crate_name: &str) -> String {
    format!("_blood_anything_{}", crate::front_door::ident(crate_name))
}

pub(super) fn js(
    var: &str,
    switch: &str,
    here: &str,
    module: &str,
    listed: &str,
    assignments: &str,
) -> String {
    format!(
        "// {NOTE}\n\
         // @ts-ignore\n\
         const {var} = ((p) => p && p.env.BLOOD_ANYTHING_MODE !== 'old' && p.env.{switch} !== 'original' && (() => {{ try {{ const m = p.getBuiltinModule('node:module'); const at = p.getBuiltinModule('node:path').join({here}, {module}); const rust = m.createRequire(at)(at); const missing = [{listed}].filter((n) => typeof rust[n] !== 'function'); if (missing.length) throw new Error('the Blood module does not provide ' + missing.join(', ')); return rust }} catch (e) {{ if (p.env.BLOOD_ANYTHING_MODE === 'new') throw e }} }})())(globalThis.process)\n\
         // @ts-ignore\n\
         if ({var}) {{ {assignments} }}\n"
    )
}

fn js_until_6_3(var: &str, switch: &str, here: &str, module: &str, assignments: &str) -> String {
    format!(
        "const {var} = ((p) => p && p.env.BLOOD_ANYTHING_MODE !== 'old' && p.env.{switch} !== 'original' && (() => {{ try {{ const m = p.getBuiltinModule('node:module'); const at = p.getBuiltinModule('node:path').join({here}, {module}); return m.createRequire(at)(at) }} catch (e) {{ if (p.env.BLOOD_ANYTHING_MODE === 'new') throw e }} }})())(globalThis.process)\n\
         if ({var}) {{ {assignments} }}\n"
    )
}

pub(super) fn python(
    fun: &str,
    switch: &str,
    package: &str,
    lib: &str,
    listed: &str,
    switched: &str,
) -> String {
    python_with(
        fun,
        switch,
        package,
        lib,
        &format!(
            "        missing = [name for name in [{listed}] if not callable(getattr(native, name, None))]\n\
             \x20       if missing:\n\
             \x20           raise ImportError(\"the Blood module does not provide \" + \", \".join(missing))\n"
        ),
        switched,
    )
}

fn python_with(
    fun: &str,
    switch: &str,
    package: &str,
    lib: &str,
    check: &str,
    switched: &str,
) -> String {
    format!(
        "# {NOTE}\n\
         def {fun}():\n\
         \x20   import importlib, os, sys\n\
         \x20   mode = os.environ.get(\"BLOOD_ANYTHING_MODE\")\n\
         \x20   if mode == \"old\" or os.environ.get(\"{switch}\") == \"original\":\n\
         \x20       return\n\
         \x20   at = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), {package}))\n\
         \x20   sys.path.insert(0, at)\n\
         \x20   try:\n\
         \x20       native = importlib.import_module({lib})\n\
         {check}\
         \x20   except ImportError:\n\
         \x20       if mode == \"new\":\n\
         \x20           raise\n\
         \x20       return\n\
         \x20   finally:\n\
         \x20       sys.path.remove(at)\n\
         \x20   globals().update({{name: getattr(native, name) for name in [{switched}]}})\n\
         \n\
         \n\
         {fun}()\n\
         del {fun}\n"
    )
}

pub(super) fn powershell(switch: &str, wrapper: &str) -> String {
    format!(
        "# {NOTE}\n\
         if ($env:BLOOD_ANYTHING_MODE -ne 'old' -and $env:{switch} -ne 'original') {{\n\
         \x20   try {{\n\
         \x20       . (Join-Path $PSScriptRoot '{wrapper}')\n\
         \x20   }} catch {{\n\
         \x20       if ($env:BLOOD_ANYTHING_MODE -eq 'new') {{ throw }}\n\
         \x20   }}\n\
         }}\n"
    )
}

fn shapes(crate_name: &str, lang: Lang) -> Vec<Vec<Token>> {
    let switch = crate::front_door::kill_switch(crate_name);
    let any = format!("{ANY:?}");
    let texts = match lang {
        Lang::Python => {
            let fun = python_function(crate_name);
            vec![
                python(&fun, &switch, &any, &any, LISTED, SWITCHED),
                python_with(&fun, &switch, &any, &any, "", SWITCHED),
            ]
        }
        Lang::Powershell => vec![powershell(&switch, ANY)],
        _ => {
            let var = js_variable(crate_name);
            ["import.meta.dirname", "__dirname"]
                .iter()
                .flat_map(|here| {
                    [
                        js(&var, &switch, here, &any, LISTED, SWITCHED),
                        js_until_6_3(&var, &switch, here, &any, SWITCHED),
                    ]
                })
                .collect()
        }
    };
    texts
        .iter()
        .map(|text| {
            tokens(text, lang)
                .into_iter()
                .map(|(token, _)| token)
                .filter(|token| !matches!(token, Token::Comment(_)))
                .collect()
        })
        .collect()
}

fn tokens(text: &str, lang: Lang) -> Vec<(Token, usize)> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut out = Vec::new();
    let mut indents = vec![0];
    let mut open = 0usize;
    for (line, content) in text.lines().enumerate() {
        let mut rest = content.trim_start();
        if lang == Lang::Python && open == 0 && !rest.is_empty() && !rest.starts_with('#') {
            let width = content.len() - rest.len();
            while indents.last().is_some_and(|last| *last > width) {
                indents.pop();
                out.push((Token::Mark(DEDENT), line));
            }
            if indents.last().is_none_or(|last| *last < width) {
                indents.push(width);
                out.push((Token::Mark(INDENT), line));
            }
        }
        while let Some(c) = rest.chars().next() {
            let comment = match lang {
                Lang::Python | Lang::Powershell => rest.strip_prefix('#'),
                _ => rest.strip_prefix("//"),
            };
            if let Some(comment) = comment {
                out.push((Token::Comment(comment.trim().to_string()), line));
                break;
            }
            let length = if matches!(c, '\'' | '"' | '`') {
                let length = quoted(rest, c, lang);
                let inner = rest[c.len_utf8()..length]
                    .strip_suffix(c)
                    .unwrap_or(&rest[c.len_utf8()..length]);
                out.push((Token::Text(inner.to_string()), line));
                length
            } else if word(c) {
                let length = rest.find(|c| !word(c)).unwrap_or(rest.len());
                if lang != Lang::Python || &rest[..length] != "import" {
                    out.push((Token::Word(rest[..length].to_string()), line));
                }
                length
            } else {
                match c {
                    '(' | '[' | '{' => open += 1,
                    ')' | ']' | '}' => open = open.saturating_sub(1),
                    _ => {}
                }
                let before = &content[..content.len() - rest.len()];
                let call = c == '(' && before.ends_with(|b| word(b) || matches!(b, ')' | ']'));
                if call || !matches!(c, '(' | ')' | '{' | '}' | ',' | ';') {
                    out.push((Token::Mark(c), line));
                }
                c.len_utf8()
            };
            rest = rest[length..].trim_start();
        }
    }
    out
}

fn quoted(text: &str, quote: char, lang: Lang) -> usize {
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c == '\\' && lang != Lang::Powershell {
            chars.next();
        } else if c == quote {
            if lang == Lang::Powershell && chars.peek().is_some_and(|(_, next)| *next == quote) {
                chars.next();
                continue;
            }
            return at + c.len_utf8();
        }
    }
    text.len()
}

fn known_comment(text: &str) -> bool {
    matches!(text, "@ts-ignore" | "@ts-expect-error") || text == NOTE
}

fn follow(shape: &[Token], found: &[(Token, usize)], lang: Lang) -> Matched {
    let mut names = Vec::new();
    let mut at = 0;
    let comments = |at: &mut usize| {
        while matches!(found.get(*at), Some((Token::Comment(c), _)) if known_comment(c)) {
            *at += 1;
        }
    };
    for expected in shape {
        comments(&mut at);
        let here = found.get(at).map(|(token, _)| token);
        match expected {
            Token::Word(list) if list == LISTED || (list == SWITCHED && lang == Lang::Python) => {
                while let Some((Token::Text(name), _)) = found.get(at) {
                    if list == SWITCHED {
                        names.push(name.clone());
                    }
                    at += 1;
                    comments(&mut at);
                }
            }
            Token::Word(list) if list == SWITCHED => {
                let Some(Token::Word(var)) = shape.get(1) else {
                    continue;
                };
                while let Some(
                    [
                        (Token::Word(_), _),
                        (Token::Mark('='), _),
                        (Token::Word(from), _),
                        (Token::Mark('.'), _),
                        (Token::Word(name), _),
                    ],
                ) = found.get(at..at + 5)
                    && from == var
                {
                    names.push(name.clone());
                    at += 5;
                    comments(&mut at);
                }
            }
            Token::Text(any) if any == ANY && matches!(here, Some(Token::Text(_))) => at += 1,
            _ if here == Some(expected) => at += 1,
            _ => {
                return Matched {
                    names,
                    used: at,
                    complete: false,
                };
            }
        }
    }
    comments(&mut at);
    Matched {
        names,
        used: at,
        complete: true,
    }
}

fn best(crate_name: &str, lang: Lang, found: &[(Token, usize)]) -> Matched {
    shapes(crate_name, lang)
        .iter()
        .map(|shape| follow(shape, found, lang))
        .max_by_key(|m| (m.complete, m.used))
        .unwrap_or(Matched {
            names: Vec::new(),
            used: 0,
            complete: false,
        })
}

fn quote_line(text: &str, line: usize) -> String {
    let content = text.lines().nth(line).unwrap_or_default().trim();
    let short: String = content.chars().take(80).collect();
    let more = if short.len() < content.len() {
        "..."
    } else {
        ""
    };
    format!("line {} (`{short}{more}`)", line + 1)
}

pub(super) struct Assigned {
    pub(super) to: String,
    pub(super) export: String,
    pub(super) at: String,
}

pub(super) fn assigned(text: &str, crate_name: &str) -> Vec<Assigned> {
    let var = js_variable(crate_name);
    tokens(text, Lang::Ts)
        .windows(5)
        .filter_map(|five| match five {
            [
                (Token::Word(to), line),
                (Token::Mark('='), _),
                (Token::Word(from), _),
                (Token::Mark('.'), _),
                (Token::Word(export), _),
            ] if *from == var => Some(Assigned {
                to: to.clone(),
                export: export.clone(),
                at: quote_line(text, *line),
            }),
            _ => None,
        })
        .collect()
}

pub(super) fn read(text: &str, crate_name: &str, lang: Lang) -> State {
    let comment = if matches!(lang, Lang::Python | Lang::Powershell) {
        "#"
    } else {
        "//"
    };
    let start_tag = format!("{START} {crate_name} is on.");
    let end_tag = format!("{END} {crate_name}");
    let lines_with = |wanted: &dyn Fn(&str) -> bool| -> Vec<usize> {
        text.lines()
            .enumerate()
            .filter(|(_, line)| wanted(line))
            .map(|(i, _)| i)
            .collect()
    };
    let starts = lines_with(&|line| line.contains(&start_tag));
    let ends = lines_with(&|line| line.trim_end().ends_with(&end_tag));
    let mixed = starts
        .iter()
        .map(|at| (at, &start_tag))
        .chain(ends.iter().map(|at| (at, &end_tag)))
        .find(|(at, tag)| {
            let line = text.lines().nth(**at).unwrap_or_default();
            line.split_once(tag.as_str())
                .is_none_or(|(before, _)| before.trim() != comment)
        });
    if let Some((at, _)) = mixed {
        return State::Broken(format!(
            "line {} holds other text next to the marker of the block, and removing the block would \
             delete it. Put the marker back on its own line",
            at + 1
        ));
    }
    let inside = |first: usize, last: usize| -> Vec<(Token, usize)> {
        let body: Vec<&str> = text
            .lines()
            .take(last)
            .skip(first.saturating_add(1))
            .collect();
        tokens(&body.join("\n"), lang)
            .into_iter()
            .map(|(token, line)| (token, line + first + 1))
            .collect()
    };
    match (starts.as_slice(), ends.as_slice()) {
        ([], []) => leftover(text, crate_name, lang),
        (&[start], &[end]) if start < end => {
            let found = inside(start, end);
            let matched = best(crate_name, lang, &found);
            if matched.complete && matched.used == found.len() {
                return State::On {
                    names: matched.names,
                };
            }
            let Some((_, line)) = found.get(matched.used) else {
                return State::Broken(format!(
                    "the block on lines {} to {} was edited: a part of it is missing before line {}. \
                     Delete those lines by hand",
                    start + 1,
                    end + 1,
                    end + 1
                ));
            };
            State::Broken(format!(
                "the block on lines {} to {} was edited: {} is not what `enable` wrote there, and \
                 removing the block would delete it. Move your own lines out of the block, or delete \
                 the block by hand",
                start + 1,
                end + 1,
                quote_line(text, *line)
            ))
        }
        (&[start], []) => {
            let found = inside(start, usize::MAX);
            let matched = best(crate_name, lang, &found);
            let last = matched
                .used
                .checked_sub(1)
                .filter(|_| matched.complete)
                .and_then(|at| found.get(at));
            let lost = format!(
                "the block starts on line {} and its last line, `{comment} {end_tag}`, is missing",
                start + 1
            );
            State::Broken(match (last, found.get(matched.used)) {
                (Some((_, line)), _) => {
                    format!("{lost}. Put that line back after line {}", line + 1)
                }
                (None, Some((_, line))) => format!(
                    "{lost}; {} is not what `enable` wrote there either. Delete the rest of the block \
                     by hand",
                    quote_line(text, *line)
                ),
                (None, None) => format!("{lost}. Delete the rest of the block by hand"),
            })
        }
        ([], &[end]) => State::Broken(format!(
            "the block ends on line {} and its first line, `{comment} {start_tag} ...`, is missing. \
             Delete the rest of the block by hand, up to that line",
            end + 1
        )),
        _ => {
            let mut at: Vec<usize> = starts.iter().chain(&ends).map(|line| line + 1).collect();
            at.sort_unstable();
            State::Broken(format!(
                "the marker lines of the block are repeated or out of order (lines {}). Delete the \
                 blocks by hand",
                at.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        }
    }
}

fn leftover(text: &str, crate_name: &str, lang: Lang) -> State {
    let name = match lang {
        Lang::Python => python_function(crate_name),
        Lang::Powershell => {
            let found: Vec<_> = tokens(text, lang)
                .into_iter()
                .filter(|(token, _)| !matches!(token, Token::Comment(_)))
                .collect();
            let shape = &shapes(crate_name, lang)[0];
            return (0..found.len())
                .find(|at| follow(shape, &found[*at..], lang).complete)
                .map_or(State::Off, |at| {
                    State::Broken(format!(
                        "both marker lines of the block are missing, and its code is still there, \
                         from {}. Delete the block by hand",
                        quote_line(text, found[at].1)
                    ))
                });
        }
        _ => js_variable(crate_name),
    };
    if !text.contains(&name) {
        return State::Off;
    }
    tokens(text, lang)
        .into_iter()
        .find(|(token, _)| *token == Token::Word(name.clone()))
        .map_or(State::Off, |(_, line)| {
            State::Broken(format!(
                "the marker lines of the block are missing, and its code is still there from {}. \
                 Delete that code by hand",
                quote_line(text, line)
            ))
        })
}

pub(crate) fn blank(text: &str, lang: Lang) -> Cow<'_, str> {
    let mut out = Cow::Borrowed(text);
    let owners: Vec<String> = text
        .lines()
        .filter_map(|line| {
            let (_, after) = line.split_once(START)?;
            Some(after.split_once(" is on.")?.0.trim().to_string())
        })
        .collect();
    for owner in owners {
        if !matches!(read(&out, &owner, lang), State::On { .. }) {
            continue;
        }
        if let Some((start, end, _)) = find_block(&out, &owner) {
            let lines = "\n".repeat(out[start..end].matches('\n').count());
            out = Cow::Owned(format!("{}{lines}{}", &out[..start], &out[end..]));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(body: &str, comment: &str) -> String {
        format!(
            "{comment} {START} text-blood is on. `blood-anything disable x` removes this block.\n{body}{comment} {END} text-blood\n"
        )
    }

    fn python_text() -> String {
        let body = python(
            "_blood_anything_text_blood",
            "BLOOD_ANYTHING_UNIT_TEXT",
            "\"./x\"",
            "\"text_blood\"",
            "\"a\", \"b\"",
            "\"a\"",
        );
        format!("def a(): pass\n{}", block(&body, "#"))
    }

    #[test]
    fn a_generated_block_gives_back_the_names_it_switched() {
        assert_eq!(
            read(&python_text(), "text-blood", Lang::Python),
            State::On {
                names: vec!["a".into()]
            }
        );
        let body = js(
            "__bloodAnything_text_blood",
            "BLOOD_ANYTHING_UNIT_TEXT",
            "__dirname",
            "\"./index.cjs\"",
            "\"a\", \"é_é\"",
            "a = __bloodAnything_text_blood.a; é_é = __bloodAnything_text_blood.é_é",
        );
        assert_eq!(
            read(&block(&body, "//"), "text-blood", Lang::Ts),
            State::On {
                names: vec!["a".into(), "é_é".into()]
            }
        );
        let body = js(
            "__bloodAnything_text_blood",
            "BLOOD_ANYTHING_UNIT_TEXT",
            "__dirname",
            "\"./index.cjs\"",
            "\"default\"",
            "slug = __bloodAnything_text_blood.default",
        );
        assert_eq!(
            read(&block(&body, "//"), "text-blood", Lang::Ts),
            State::On {
                names: vec!["default".into()]
            }
        );
        let body = powershell("BLOOD_ANYTHING_UNIT_TEXT", "it''s/x.ps1");
        assert_eq!(
            read(&block(&body, "#"), "text-blood", Lang::Powershell),
            State::On { names: Vec::new() }
        );
    }

    #[test]
    fn a_powershell_block_without_its_marker_lines_is_still_seen() {
        let body = powershell("BLOOD_ANYTHING_UNIT_TEXT", "x.ps1");
        let text = format!("function A {{}}\n{body}function B {{}}\n");
        assert!(matches!(
            read(&text, "text-blood", Lang::Powershell),
            State::Broken(why) if why.contains("marker lines")
        ));
        let own = "if ($env:BLOOD_ANYTHING_UNIT_TEXT -ne 'original') { 'on' }\n";
        assert_eq!(read(own, "text-blood", Lang::Powershell), State::Off);
    }

    #[test]
    fn windows_line_ends_do_not_make_a_block_look_edited() {
        let text = python_text().replace('\n', "\r\n");
        assert!(matches!(
            read(&text, "text-blood", Lang::Python),
            State::On { .. }
        ));
    }

    #[test]
    fn a_line_changed_or_removed_inside_the_block_is_seen() {
        let text = python_text();
        for edited in [
            text.replace("            raise\n", "            return\n"),
            text.replace("    sys.path.insert(0, at)\n", ""),
            text.replace("    globals().update", "globals().update"),
            text.replace(
                "\n_blood_anything_text_blood()\n",
                "\n_blood_anything_text_blood\n",
            ),
            text.replace("# >>>", "x = 1 # >>>"),
            text.replace("# <<<", "x = 1 # <<<"),
            text.replace("[\"a\"]", "[\"a\"] + EXTRA"),
            text.replace("del _blood_anything_text_blood\n", ""),
        ] {
            assert_ne!(edited, text);
            assert!(
                matches!(read(&edited, "text-blood", Lang::Python), State::Broken(_)),
                "{edited}"
            );
        }
    }

    #[test]
    fn repeated_markers_are_not_taken_for_one_block() {
        let text = python_text();
        let State::Broken(why) = read(&format!("{text}{text}"), "text-blood", Lang::Python) else {
            panic!("two blocks");
        };
        assert!(why.contains("repeated"), "{why}");
    }

    #[test]
    fn a_crate_with_a_longer_name_is_another_crate() {
        let text = python_text().replace("text", "text_more");
        assert_eq!(read(&text, "text-blood", Lang::Python), State::Off);
    }

    #[test]
    fn blank_keeps_the_line_numbers_and_every_edited_block() {
        let text = format!("{}LAST = 1\n", python_text());
        let blanked = blank(&text, Lang::Python);
        assert!(!blanked.contains("BLOOD_ANYTHING"), "{blanked}");
        assert_eq!(blanked.lines().count(), text.lines().count());
        assert_eq!(blanked.lines().last(), Some("LAST = 1"));
        let edited = text.replace("# <<<", "raise ValueError('mine')\n# <<<");
        assert_eq!(blank(&edited, Lang::Python), edited);
    }
}

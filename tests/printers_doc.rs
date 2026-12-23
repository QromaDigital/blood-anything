//! The stdout bullet of "What a call is compared on" in `docs/how-it-works.md` names every call
//! `stdout_printers` in `src/lang/effects.rs` treats as printing to standard output: a printer
//! added to the code without the doc naming it (Ruby `printf`, `putc` and `p`, Kotlin `print`, PHP
//! `vprintf` and C# `Console.Out` were) fails here. A name counts wherever the bullet gives it, not
//! per language: `print` named for Python also covers Kotlin's.

/// The string entries of `stdout_printers`, read from the source as text.
fn code_printers() -> Vec<String> {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lang/effects.rs"))
        .unwrap();
    let body = src
        .split("fn stdout_printers(lang: Lang)")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("`fn stdout_printers` is in src/lang/effects.rs");
    let mut printers = Vec::new();
    for line in body.lines() {
        // Drop comments; the entries hold no `//` and no escaped quotes, so every other `"` opens a
        // string literal.
        let line = line.split("//").next().unwrap();
        printers.extend(line.split('"').skip(1).step_by(2).map(str::to_string));
    }
    printers
}

/// The bullet that starts "**What it printed to standard output**", up to the next bullet.
fn doc_bullet() -> String {
    let doc = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/how-it-works.md"))
        .unwrap();
    let rest = doc
        .split("- **What it printed to standard output**")
        .nth(1)
        .expect("the stdout bullet is in docs/how-it-works.md");
    rest.split("\n- ").next().unwrap().to_string()
}

#[test]
fn the_stdout_bullet_names_every_printer_in_the_code() {
    let printers = code_printers();
    assert!(
        printers.len() >= 20,
        "read only {printers:?} from `stdout_printers`; has the function moved?"
    );
    let bullet = doc_bullet();
    let mut missing: Vec<String> = Vec::new();
    for entry in &printers {
        let name = entry.trim_end_matches(['(', ' ', '.']);
        if !bullet.contains(&format!("`{name}`")) && !bullet.contains(&format!("`{name}*`")) {
            missing.push(name.to_string());
        }
    }
    missing.dedup();
    assert!(
        missing.is_empty(),
        "docs/how-it-works.md's stdout bullet does not name {missing:?} from `stdout_printers`"
    );
}

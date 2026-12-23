use std::path::{Path, PathBuf};

use blood_anything::obligations::standing::{DECISIONS_FILE, Standing, standing, waive};

const RARE: &str = "error:src/levy.ts#levy:throw new TypeError(\"blocked amount\");";
const RARE_PY: &str = "error:ledger.py#levy:raise TypeError(\"blocked amount\")";

const TS: &str = "export function levy(amount: number): number {\n\
                  \x20 if (amount > 300000 && amount % 9973 === 7608) throw new TypeError(\"blocked amount\");\n\
                  \x20 return Math.floor(amount * 0.02);\n}\n";
const PY: &str = "def levy(amount: int) -> int:\n\
                  \x20   if amount > 300000 and amount % 9973 == 7608:\n\
                  \x20       raise TypeError(\"blocked amount\")\n\
                  \x20   return amount * 2 // 100\n";

fn repo(tag: &str, file: &str, text: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "blood-anything-waiver-code-{tag}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    put(&root, file, text);
    if file.ends_with(".py") {
        put(
            &root,
            "pyproject.toml",
            "[project]\nname = \"ledger\"\nversion = \"0.1.0\"\n",
        );
    } else {
        put(
            &root,
            "package.json",
            "{ \"name\": \"ledger\", \"type\": \"module\" }\n",
        );
    }
    root
}

fn put(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn blocks(s: &Standing, id: &str) -> bool {
    s.blocking.uncovered.iter().any(|u| u.id == id)
}

fn waived(s: &Standing, id: &str) -> bool {
    s.waived.iter().any(|w| w.id == id)
}

#[test]
fn a_widened_condition_reopens_the_waiver_and_a_new_one_can_be_written() {
    for (tag, file, text, id, from, to) in [
        (
            "ts",
            "src/levy.ts",
            TS,
            RARE,
            "amount > 300000 && amount % 9973 === 7608",
            "amount > 100",
        ),
        (
            "py",
            "ledger.py",
            PY,
            RARE_PY,
            "amount > 300000 and amount % 9973 == 7608",
            "amount > 100",
        ),
    ] {
        let root = repo(&format!("widened-{tag}"), file, text);
        waive(&root, &[id.to_string()], "finance freezes one amount").unwrap();
        let before = standing(&root).unwrap();
        assert!(waived(&before, id) && !blocks(&before, id), "{before:#?}");

        put(&root, file, &text.replace(from, to));
        let after = standing(&root).unwrap();
        assert!(blocks(&after, id) && !waived(&after, id), "{after:#?}");
        assert!(
            after
                .notes
                .iter()
                .any(|n| n.contains(id) && n.contains("ADR-001") && n.contains("`levy` changed")),
            "{after:#?}"
        );

        waive(&root, &[id.to_string()], "every amount above 100 now").unwrap();
        let again = standing(&root).unwrap();
        assert!(waived(&again, id) && !blocks(&again, id), "{again:#?}");
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn reformatting_the_function_keeps_the_waiver() {
    let ts = "// a new header\n\nexport function levy(\n    amount: number,\n): number {\n\
              \x20   // the rare one\n\
              \x20   if (amount > 300000 && amount % 9973 === 7608)\n\
              \x20       throw new TypeError(\"blocked amount\");\n\n\
              \x20   return Math.floor(\n        amount * 0.02, /* rate */\n    );\n}\n";
    let py = "# a new header\n\n\ndef levy(\n    amount: int,\n) -> int:\n\
              \x20 # the rare one\n\
              \x20 if amount > 300000 and amount % 9973 == 7608:\n\
              \x20     raise TypeError(\"blocked amount\")\n\n\
              \x20 return amount * 2 // 100\n";
    for (tag, file, text, id, formatted) in [
        ("ts", "src/levy.ts", TS, RARE, ts),
        ("py", "ledger.py", PY, RARE_PY, py),
    ] {
        let root = repo(&format!("formatted-{tag}"), file, text);
        waive(&root, &[id.to_string()], "finance freezes one amount").unwrap();
        put(&root, file, formatted);
        let after = standing(&root).unwrap();
        assert!(waived(&after, id) && !blocks(&after, id), "{after:#?}");
        std::fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_python_raise_moved_out_of_its_condition_reopens_the_waiver() {
    let root = repo("moved", "ledger.py", PY);
    waive(&root, &[RARE_PY.to_string()], "finance freezes one amount").unwrap();
    put(
        &root,
        "ledger.py",
        "def levy(amount: int) -> int:\n\
         \x20   if amount > 300000 and amount % 9973 == 7608:\n\
         \x20       pass\n\
         \x20   raise TypeError(\"blocked amount\")\n\
         \x20   return amount * 2 // 100\n",
    );
    assert!(blocks(&standing(&root).unwrap(), RARE_PY));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_waiver_written_before_code_was_kept_still_holds() {
    let root = repo("old", "src/levy.ts", TS);
    waive(&root, &[RARE.to_string()], "finance freezes one amount").unwrap();
    let path = root.join(DECISIONS_FILE);
    let text = std::fs::read_to_string(&path).unwrap();
    let old: String = text
        .lines()
        .filter(|l| !l.starts_with("code ="))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_ne!(old, text, "{text}");
    std::fs::write(&path, old).unwrap();
    put(
        &root,
        "src/levy.ts",
        &TS.replace("amount > 300000 && amount % 9973 === 7608", "amount > 100"),
    );
    assert!(waived(&standing(&root).unwrap(), RARE));
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_enable_block_is_not_a_change_of_the_code() {
    let root = repo("enable", "src/levy.ts", TS);
    waive(&root, &[RARE.to_string()], "cannot happen").unwrap();
    let block = "{\n// >>> blood-anything: levy-blood is on. `blood-anything disable blood/levy-blood` removes this block.\nif (globalThis.levy) return globalThis.levy(amount);\n// <<< blood-anything: levy-blood\n";
    put(&root, "src/levy.ts", &TS.replacen("{\n", block, 1));
    assert!(waived(&standing(&root).unwrap(), RARE));
    let own = "{\nif (globalThis.levy) return globalThis.levy(amount);\n";
    put(&root, "src/levy.ts", &TS.replacen("{\n", own, 1));
    assert!(blocks(&standing(&root).unwrap(), RARE));
    let _ = std::fs::remove_dir_all(&root);
}

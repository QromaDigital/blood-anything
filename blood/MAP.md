# Port map: blood-anything in Blood

Goal: the whole tool in Blood. `blood/app` is the entry point; what it does not answer it hands,
unchanged, to the Rust program (`BLOOD_ANYTHING_RUST`, else `blood-anything-rust` beside it).

## Rules

- A command, option or input the Blood code does not cover fails `NotPorted` before it prints or
  writes anything. Never guess: Rust answers it.
- Output, error text and exit codes match the Rust program byte for byte.
- `src/` stays as it is until nothing falls back.
- `docs.blood` is generated: run `scripts/blood-docs.py` after a change to the docs.

## State

211,700 lines of Rust without tests, 110 of 126 modules in one import cycle, so the port goes by
command and not by module.

| Command | State | Left to Rust |
| --- | --- | --- |
| `explain` | done | `--help`, usage errors |
| `rules` | reading | `--add`, UTF-16 or a byte-order mark, crates of `bridge`, apps of `new` |
| `log` | reading | `--json`, logs with unreadable lines, crates of `bridge` |
| every other command | open | all of it |

Next, smallest first: `log --json`, `rules --add`, `clean`, `result`, `cases`, `contract`, `brief`
(needs the manifest, `src/bridge.rs`), then `record`/`diff` (process and harness), the generators
(`codegen_*`), the language readers (`src/lang`, `src/ts`, `src/obligations`), `gate`, `app`, `mcp`.

Open question: the language readers use oxc, syn and tree-sitter. tree-sitter is C, which Blood can
link. oxc and syn are Rust and have no Blood version.

## Check

`blood/app/cases.jsonl` holds the cases. In an empty folder, with RUST the Rust program and BLOOD
the build of `blood/app`:

    RUST app record . --no-traps --inputs cases.jsonl -- RUST
    BLOOD_ANYTHING_RUST=RUST RUST app replay . --build BLOOD

With `BLOOD_ANYTHING_RUST` naming no file, the cases that fail are the ones that fall back.
Last run, 2026-12-23, Windows, Blood 0.0.19 (5e0e1cdf): 174 of 174 match, 136 without Rust.

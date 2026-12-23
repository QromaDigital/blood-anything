# Port map: blood-anything in Blood

Goal: the whole tool in Blood. `blood/app` is the entry point; what it does not answer it hands,
unchanged, to the Rust program (`BLOOD_ANYTHING_RUST`, else `blood-anything-rust` beside it).

## Rules

- A command, option or input the Blood code does not cover fails `NotPorted` before it prints or
  writes anything (`clean` may have removed files: Rust removes the rest). Never guess.
- Output, error text and exit codes match the Rust program byte for byte.
- `src/` stays as it is until nothing falls back.
- `docs.blood` and `help.blood` are generated: run `scripts/blood-docs.py <Rust program>` after a
  change to the docs or to a command's options.

## State

211,700 lines of Rust without tests, 110 of 126 modules in one import cycle, so the port goes by
command and not by module.

| Command | State | Left to Rust |
| --- | --- | --- |
| `--help`, `-h`, `help`, `--version` | done | `--version --json`, unknown commands |
| `explain` | done | usage errors |
| `rules` | done | UTF-16 or a byte-order mark, crates of `bridge`, apps of `new`, the hint for another folder |
| `log` | done | logs with unreadable lines, `--json` with held-out counts, crates of `bridge` |
| `cases` | reading, `--stats` | `--minimize`, recordings it would refuse |
| `clean` | done | caches holding links, a relative `CARGO_TARGET_DIR` |
| `result` | done | errors |
| `bench` | `--compare` | measuring, reports it cannot read or that are empty |
| every other command | open | all of it |

Next, smallest first: the manifest (`src/bridge.rs`), with `contract`, `brief` and `cases --minimize`
on it, then
`record`/`diff` (process and harness), the generators (`codegen_*`), the language readers
(`src/lang`, `src/ts`, `src/obligations`), `gate`, `app`, `mcp`.

Open question: the language readers use oxc, syn and tree-sitter. tree-sitter is C, which Blood can
link. oxc and syn are Rust and have no Blood version.

## Check

`blood/app/cases.jsonl` holds the cases. In an empty folder, with RUST the Rust program and BLOOD
the build of `blood/app`:

    RUST app record . --no-traps --inputs cases.jsonl -- RUST
    BLOOD_ANYTHING_RUST=RUST RUST app replay . --build BLOOD

With `BLOOD_ANYTHING_RUST` naming no file, the cases that fail are the ones that fall back.
Last run, 2026-12-24, Windows, Blood 0.0.19 (5e0e1cdf): 563 of 563 match, 437 without Rust.

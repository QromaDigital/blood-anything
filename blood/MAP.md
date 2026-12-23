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
| `rules` | done | UTF-16 or a byte-order mark, crates of `bridge`, apps of `new` |
| `log` | done | logs with unreadable lines, `--json` with held-out counts, crates of `bridge` |
| `cases` | reading, `--stats` | `--minimize`, recordings it would refuse |
| `coverage` | done | C bridges, interval bounds with exponents or over 15 digits, manifests with `batches`, `domain` or `end_state`, recordings it would refuse |
| `new` | done | folders or names it refuses, paths with quotes or letters outside ASCII |
| `spec` | `approve` | `check`, cases with tables, links, values of several lines, errors |
| `clean` | done | caches holding links, a relative `CARGO_TARGET_DIR` |
| `result` | done | errors |
| `bench` | `--compare` | measuring, reports it cannot read or that are empty |
| every other command | open | all of it |

What the rest waits for:

- `app` and `drift` write TOML cases: Blood's `toml` package, or more of the reader in `spec.blood`.
  `spec check` also builds and replays the app.
- `manifest.blood` reads the manifest. `contract`, `brief`, `map`, `diff`, `gate`, `report`, `enable` and `cases --minimize`
  also check the recording against the original's source. That check follows the original's
  imports (`harness::imported_closure`), so it needs the language readers.
- The language readers: Blood's `tree_sitter` package for all but TypeScript/JavaScript.

- `app replay` and `spec check` run programs and compare exit codes. Blood 0.0.19 on Windows gives
  another code for one above 255 (256 reads as 1, 259 as 3), so a wrong build could pass. They stay
  in Rust until Blood gives the whole code.
- `disable`, `obligations waive` and `obligations attest` also need the audit log's fingerprints or
  the source readers.

Open question: TypeScript and JavaScript are read with oxc, and Rust source with syn. Both are Rust
and have no Blood version. Reading those languages with tree-sitter would have to match oxc's answers.

## Check

`blood/app/cases.jsonl` holds the cases. This records them with the Rust program and replays them on
the build of `blood/app`, with the Rust program to fall back on and without:

    scripts/check-blood-port.sh <Rust program> <Blood program>

CI runs it on Linux and macOS. Last run here, 2026-12-24, Windows, Blood 0.0.19 (5e0e1cdf): 861 of 861 match, 579 without Rust.

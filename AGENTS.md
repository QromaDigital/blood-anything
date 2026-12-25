# Blood Anything for agents

blood-anything ports code from TypeScript/JavaScript, Python, C, Go, Ruby, Java, Kotlin, PHP, C#, PowerShell or Swift to [Blood](https://github.com/anomalyco/blood), one piece at a time, and checks each piece against what the original really does. The first part is for agents that port code with it. The second is for agents that change this repository.

## Porting code with it

Read [`skills/blood-anything/SKILL.md`](skills/blood-anything/SKILL.md) and follow it. It covers a single function, a [whole app](skills/blood-anything/whole-app.md) and a [new app](skills/blood-anything/new-app.md). Before you write a port, read the file for its language in [`skills/blood-anything/languages/`](skills/blood-anything/languages).

```sh
cargo install --git https://github.com/QromaDigital/blood-anything --locked
blood-anything doctor      # what is missing, and the command that installs it
blood-anything setup       # adds the MCP server and the skill to coding agents
```

Three things to hold on to:

- A port is done when `blood-anything gate` passes, not when it compiles or looks right.
- When `diff` shows a difference, change the port. Do not edit the recording to make it match.
- `force` and the `accept_*` options go past a check. They are the user's decision, so ask first.

## Changing this repository

It is a Rust program, forked from [rust-anything](https://github.com/erkamyaman/rust-anything), with Blood as the target. [CONTRIBUTING.md](CONTRIBUTING.md) lists what to install for each language.

| Where | What |
|---|---|
| `src/blood.rs`, `src/blood/` | the Blood backend |
| `src/lang/` | what is particular to each source language |
| `src/analyze/` | finding what to port, and in which order |
| `src/obligations/` | the list of what a whole app must still do after the port |
| the rest of `src/` | the engine: record, build, diff, gate and the app commands |
| `tests/`, `tests/fixtures/` | one file per suite, and the small projects they run on |
| `skills/`, `plugin/` | what agents are given; the skill is in both |
| `docs/` | the documentation; `explain` prints parts of it |
| `blood/app/` | the tool itself being ported to Blood; read `blood/MAP.md` first |
| `demo/ports/` | small real ports that CI builds and checks |

### Build and test

```sh
cargo build                                        # a debug build is enough to check a fix
cargo run -- doctor                                # which language runtimes this machine has
scripts/test-area.sh                               # lists the areas
scripts/test-area.sh gate                          # runs the suites of one area
cargo test --lib analyze::                         # one module's unit tests
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test                                         # everything; about 20 minutes
```

On Windows, if linking fails with another Rust toolchain, build with the MSVC one, such as `stable-x86_64-pc-windows-msvc`.

Work with one area at a time, and run everything once before you push or open a pull request.

A test whose language runtime is missing skips itself and says so in the log. A skipped test is not a passed one: report what was skipped. `BLOOD_ANYTHING_REQUIRE=node,python3 cargo test` makes missing ones fail. CONTRIBUTING.md also lists the failures that come from the machine and not from your change.

### Rules

- Keep changes to the engine's files small, so they stay easy to compare with rust-anything.
- `unsafe` is forbidden in this crate.
- Never weaken a check in `diff` or `gate` to make a port or a test pass. Refusing wrong ports is what the tool is for.
- `skills/blood-anything/` and `plugin/skills/blood-anything/` must be identical. Change both; `tests/plugin.rs` checks it.
- After a change to `CONTRIBUTING.md`, `docs/inputs.md`, `docs/STATUS.md`, `docs/types.md` or a command's options, run `python scripts/blood-docs.py target/debug/blood-anything` (on Windows, give the full path to `blood-anything.exe`). It writes `blood/app/docs.blood` and `blood/app/help.blood`, so do not edit those by hand.
- Code in `blood/app` answers byte for byte like the Rust program, or fails `NotPorted` before it prints anything. Never guess.
- Text files use LF line endings, also on Windows, because tests compare them byte for byte.
- Note a change that users will see in `CHANGELOG.md`.
- Keep `LICENSE-MIT` and the credit to rust-anything in `CREDITS.md`. Add a new library there too.

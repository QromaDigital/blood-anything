# Contributing

blood-anything is a fork of the rust-anything engine with a Blood backend (`src/blood.rs`,
`src/blood/`). A change to an engine file is easiest to compare with upstream when it stays small.

## Set up

You need Rust (stable, 1.97 or newer) and Blood 0.0.19 or newer. The tests also run the language each part handles, and
skip a part whose runtime is missing, so install the ones you touch:

| For | Install |
| --- | --- |
| TypeScript/JavaScript | Node 24 (22.6+ works except for `profile`) |
| Python | Python 3.9+ |
| C | a C compiler (`cc`) and Python 3.9+ (the recorder calls the library through ctypes) |
| Go | Go 1.22+ |
| Ruby | Ruby 3.x |
| Java | a JDK (17+) |
| Kotlin | the Kotlin compiler (`kotlinc`) and a JDK 17+ |
| PHP | PHP 8 |
| C# | the .NET SDK |
| PowerShell | PowerShell 7.4+ (`pwsh`) |
| Swift | Xcode or a Swift 5.9+ toolchain (`swiftc`) |
| wasm bridges | `rustup target add wasm32-unknown-unknown` and the matching `wasm-bindgen-cli` |

`cargo run -- doctor` lists which of these runtimes you have, their versions, and the command
that installs or updates each one. To make a missing runtime fail its tests instead of skipping
them (CI does this), name it in `BLOOD_ANYTHING_REQUIRE`, e.g.
`BLOOD_ANYTHING_REQUIRE=node,python3,go,ruby,java cargo test`.

## A fast loop

A full `cargo test` builds and runs every language's suites: about 20 minutes on a 4-core
container. While you work, and when a port you are making needs a fix in blood-anything:

- **Build in debug.** `cargo build`, then run `target/debug/blood-anything` (or
  `cargo run -- <command>`). The generated glue, drivers and templates are compiled into the
  binary, so a debug build checks a fix against a real port as well as a release build does, and
  builds in a fraction of the time. A port's own crate is built with `--release` either way.
- **Test one area.** `scripts/test-area.sh <area>` runs the suites of one area (`ts`, `python`,
  `record`, `gate`, `app`, `docs`, ...; with no area it lists them), and `cargo test --lib
  <module>::` runs one module's unit tests. Run the whole `cargo test` once before the pull
  request.
- **Know which failures are the machine's.** These fail or skip for reasons outside your change:
  - Run as root (a container): the three tests that need a read-only file to refuse a write skip
    and say so.
  - `JAVA_TOOL_OPTIONS` or `_JAVA_OPTIONS` set (Claude Code's cloud containers set them):
    `java_cli_records_and_replays` and `java_cli_lifts_to_pure_rust` fail, because the JVM's
    "Picked up ..." line is recorded as the program's stderr. Unset both.
  - A POSIX locale (`LANG` unset or `C`): `java_cli_lifts_to_pure_rust` also fails, as the JVM
    reads `héllo` as 6 characters. Run with `LANG=C.UTF-8`.
  - A missing runtime: its tests skip, and say so in the log, unless `BLOOD_ANYTHING_REQUIRE`
    names it.
  - A loaded machine: the Java CLI tests can time out, and pass when run alone.

  When a failure looks unrelated, run the same test on the base commit (a separate worktree)
  before changing anything for it. `.github/workflows/ci.yml` says what CI covers.


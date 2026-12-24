# Install, update and develop

How to install blood-anything, keep it up to date and remove it. Back to the [README](../README.md).

## Install

This builds the CLI from source, which takes a few minutes. It needs Rust 1.97 or newer.

```sh
cargo install --git https://github.com/QromaDigital/blood-anything --locked
```

A port also needs the [Blood compiler](https://github.com/anomalyco/blood/releases) 0.0.19 or newer
and Clang 16 or newer, which Blood links with. Blood supports macOS and Linux; its Windows build is
experimental. Rust stays required: the bindings between the original language and the Blood library
are a generated Rust crate.

Run `blood-anything doctor` to check your tools. It exits with code 1 when a required one is missing
or an agent has no MCP or skill configuration. If only the agent rows fail, you can still run
`blood-anything analyze .`.

To [connect your agents](#agents), preview the changes with `blood-anything setup --dry-run`, then
run `blood-anything setup`.

The plugin starts `blood-anything mcp` from `PATH`. In a cloud environment, add the installation
command to the environment's setup script.

`record`, `diff` and `bench` run the original in its own runtime: Node 22.6+ for TS (it runs `.ts`
sources directly, adding `--experimental-strip-types` on 22.6 to 22.17), Python 3.9+ for Python
and C (ctypes), Go 1.22+, Ruby 3+, JDK 17+ (`javac` and `java`), `kotlinc` for Kotlin, PHP 8+
with the FFI extension, the .NET SDK (`dotnet`) for C#, PowerShell 7.4+ (`pwsh`), and Swift 5.9+ (`swiftc`, from Xcode or a
Swift toolchain). `profile` passes `--cpu-prof` to a `node` command as arguments when that Node refuses it in `NODE_OPTIONS` (22.14 does); through a wrapper such as `npx` or `npm run` it needs a Node that allows it there (24 does). C also needs a C compiler. wasm bridges also need `rustup target add wasm32-unknown-unknown` and
`cargo install wasm-bindgen-cli --version <the crate's wasm-bindgen version> --locked`; `build` names
the exact version.

### Windows

Blood has no Windows release yet, but its repository builds one: the experimental
`blood-windows-x86_64-release` artifact of a green `Compiler release` run on
[GitHub Actions](https://github.com/anomalyco/blood/actions). Each is a development build, so it can
differ from the release of the same number, and GitHub deletes artifacts after a while. With the
[GitHub CLI](https://cli.github.com) signed in, take the number at the end of the run's address:

```powershell
gh run download RUN_ID -R anomalyco/blood -n blood-windows-x86_64-release -D blood-download
Get-FileHash blood-download\*.zip          # the same as in blood-download\SHA256SUMS.txt
Expand-Archive blood-download\*.zip C:\blood
$env:PATH = "C:\blood\bin;$env:PATH"       # this window only; add C:\blood\bin to PATH to keep it
blood --version
```

Blood links with Clang 16 or newer ([LLVM](https://github.com/llvm/llvm-project/releases)).

Native Windows CI uses the `x86_64-pc-windows-msvc` Rust target. Install the stable MSVC
toolchain and Visual Studio Build Tools with the **Desktop development with C++** workload; the
C compiler and linker are required for C bridges and native Rust extensions. Install the runtime
for the source language you are migrating. Python may be available as either `python3` or
`python`; blood-anything detects both. The GNU Windows target is not exercised by CI. C units
record and diff only on Linux or macOS (WSL on Windows): the C driver runs each case in a forked
process, and Windows has no fork.

Run the native bridge integration suite from a Developer PowerShell prompt:

```powershell
rustup default stable-x86_64-pc-windows-msvc
cargo test --locked --test native -- --nocapture
```

The suite builds and loads real DLL-backed Node and Python extensions and the supported native
bridges for each runtime present on `PATH`. Missing optional runtimes are reported as skipped;
Cargo, the active Rust standard library, and the MSVC linker are required. If Cargo reports that
it cannot find `std`, reinstall the active target with
`rustup target remove x86_64-pc-windows-msvc` followed by
`rustup target add x86_64-pc-windows-msvc`. If linking fails, run from a Visual Studio Developer
PowerShell and verify that `where.exe link` finds the MSVC linker. Tests use temporary folders,
including a path with spaces and Unicode characters, and remove generated artifacts after a
successful run.

## Agents

An agent needs two things: the MCP server (`blood-anything mcp`, every step as a tool) and the
skill in [`skills/blood-anything/`](../skills/blood-anything) (the workflow in `SKILL.md`, with
`whole-app.md` for a whole app, `new-app.md` for a new app (`new`, `spec approve`, `spec check`)
and one file per language in `languages/`). Every route below still needs the `blood-anything` CLI
installed.

### `blood-anything setup`

`blood-anything setup` registers the MCP server with Claude Code, Codex, Cursor, Gemini CLI and
OpenCode, and copies the skill to `~/.claude/skills/`, `~/.codex/skills/`, `~/.cursor/skills/`
and `~/.config/opencode/skills/`. `setup` does not install the skill for Gemini.

### Plugins

The repository is a Claude Code plugin marketplace (`.claude-plugin/marketplace.json`); the plugin
carries the skill and the MCP server:

```sh
claude plugin marketplace add <path to this repository>
claude plugin install blood-anything@blood-anything
```

### The skill alone

Copy [`skills/blood-anything/`](../skills/blood-anything) yourself, as a whole folder named
`blood-anything`, into a folder the agent reads. One copy in `~/.agents/skills/` reaches Codex,
Cursor, GitHub Copilot, Gemini CLI and OpenCode.

| Agent | Your home folder | A project |
| --- | --- | --- |
| Claude Code | `~/.claude/skills/` | `.claude/skills/` |
| Codex | `~/.agents/skills/` | `.agents/skills/` |
| Cursor | `~/.cursor/skills/`, `~/.agents/skills/` (also reads `~/.claude/skills/`, `~/.codex/skills/`) | `.cursor/skills/`, `.agents/skills/` |
| GitHub Copilot | `~/.copilot/skills/`, `~/.agents/skills/` | `.github/skills/`, `.claude/skills/`, `.agents/skills/` |
| Gemini CLI | `~/.gemini/skills/`, `~/.agents/skills/` | `.gemini/skills/`, `.agents/skills/` |
| OpenCode | `~/.config/opencode/skills/`, `~/.claude/skills/`, `~/.agents/skills/` | `.opencode/skills/`, `.claude/skills/`, `.agents/skills/` |

The folders come from each agent's skills documentation (checked 2026-11-27 by rust-anything).

### The MCP server by hand

To add the MCP server to one project (`.mcp.json`):

```json
{ "mcpServers": { "blood-anything": { "command": "blood-anything", "args": ["mcp"] } } }
```

OpenCode takes a local server under `mcp.servers` and the whole argv in one `command` array, in
`~/.config/opencode/opencode.json` (an older file that lists servers directly under `mcp` keeps
that shape):

```json
{
  "mcp": {
    "servers": {
      "blood-anything": { "type": "local", "command": ["blood-anything", "mcp"] }
    }
  }
}
```

The server refuses `force`, `allow_large_tolerance`, the `accept_*` arguments of `gate` and `dumped` of `app_record`, and tells the agent to ask you.
To let your agent use them, start it with `"args": ["mcp", "--allow-loosening"]`.
`blood-anything doctor` accepts both forms. Running `blood-anything setup` again writes the entry
without `--allow-loosening`, so add it again if you still want it.

Every tool, its parameters and what it may touch: [docs/tools.md](tools.md). The server also
offers two prompts, `port_unit` and `port_whole_app`, built from the skill.
Both accept `blood_issue` and, with it, `domain`. For example, pass
`{"path":".","blood_issue":"use_after_move","domain":"web"}` to `port_unit` to include
checks for a moved value and the caller's HTTP response.

### When the Blood compiler refuses a port

Run `blood-anything explain blood` to list the supported diagnostics, topics and domains.
`blood-anything explain blood use_after_move --domain web` says what to check on the original
before changing the port, and which `blood guide` page has the language's rules. It works offline.

### Skill resources

The server also serves the skill itself through MCP's skills extension
(`io.modelcontextprotocol/skills`): `skills/list` and `skills/get` describe it at
`skill://blood-anything/SKILL.md`, and `resources/read` returns `SKILL.md`, `whole-app.md`,
`new-app.md` and each `languages/` file. A client that supports the extension (VS Code shows
server skills as slash commands) gets the skill from the MCP server alone, with no plugin and no
copied files.

### Cloud sessions

A cloud agent session (Claude Code on the web, Codex cloud) starts from a fresh container, and the
MCP server in `.mcp.json` fails with `Executable not found in $PATH` until `blood-anything` is
installed there. Install it in the environment's setup script, which runs before the session
starts:

```sh
cargo install --git https://github.com/QromaDigital/blood-anything --locked   # a few minutes
```

`blood-anything doctor` then lists the runtimes the port needs that the container lacks.

## In CI

The repository is also a GitHub Action that runs `blood-anything gate` on each crate and fails the
job when any of them fails. The runner needs Rust and the Blood compiler, plus the runtime of the original (Node is
already on GitHub's images):

```yaml
- uses: actions/checkout@v4
- uses: QromaDigital/blood-anything@v0.1.0
  with:
    crates: |
      blood/parse-blood
      blood/format-blood
    base: ${{ github.event.pull_request.base.sha }}
    accept-trust-changes: ${{ vars.BLOOD_ANYTHING_ACCEPTED }}
```

The Action writes the answer of each gate to the job summary: what was tested, what is unknown and
what the result rests on. Recorded inputs and results are left out. What a port prints is shown in the log but not
obeyed as a workflow command. This covers output while the gate runs. It is not isolation: a process
the port leaves behind can still print. The port runs with the permissions of the job, so give the
job only the permissions it needs.

A fresh clone has no record of the last passing gate, so without `base` the gate cannot see that a
pull request deleted a test or recorded fewer cases. With `base`, `gate --base` compares the crate
with that commit and fails on each change that makes the gate easier to pass or changes what it
compares with:

- a recorded call that is gone or has another answer, and a new entry in `known-diffs.jsonl` or
  `known-failures.txt`
- in `blood-anything.json`: an export or batch that is gone or has another signature, a larger
  tolerance, a narrower domain, ignored key order or error messages, another original
- fewer tests or assertions, more ignored or `should_panic` tests, more `recorded-literal`,
  `INFALLIBLE` or `SPAWNS` marks
- a looser `gate-settings.json`, a new waiver, attestation, size allowance or binding
- a changed original, pinned clock, `.cargo/config.toml`, `rust-toolchain.toml` or `clippy.toml`,
  and a new or changed dependency or build setting in `Cargo.toml`
- a crate newly marked lifted in `blood/app/blood-anything.json`, which skips the replay

Some of these are meant. The check prints the list and its SHA-256. After reading the list, the
owner adds that digest to the repository variable (`BLOOD_ANYTHING_ACCEPTED` above; several are
separated by spaces). Another list has another digest, so an old approval does not cover a new
change. A crate the base does not have is listed in a note and not compared.

This is only as strong as the branch protection around it. A branch that can edit the workflow file
can drop the input, so put `.github/` under a code owner's review. The check does not judge whether
the base was right, does not see one test replaced by a weaker one when the counts stay the same or
a test that returns early, and does not read `Cargo.lock`, build scripts, path dependencies, the
proofs Anneal checks or a spec written inside a `.rs` file. `base` needs a blood-anything
version that has `gate --base`.

On your machine: `blood-anything gate blood/parse-blood --base origin/main`.

## Development

```sh
cargo test                        # unit tests, fixture repo, record/diff/shadow loop (needs node), app record/replay per language
cargo clippy --all-targets -- -D warnings
cargo fmt
scripts/test-area.sh gate         # one area's suites; with no area, the list
```

A debug build (`cargo build`) is enough to try a change on a real port, and some tests fail for
reasons of the machine (root, `JAVA_TOOL_OPTIONS`, a POSIX locale): see "A fast loop" in
[CONTRIBUTING.md](../CONTRIBUTING.md#a-fast-loop), or `blood-anything explain dev`.

## Update or remove

```sh
cargo install --git https://github.com/QromaDigital/blood-anything --locked   # update
blood-anything setup                                             # refresh agent settings
blood-anything setup --remove && cargo uninstall blood-anything  # remove
```

`setup --remove` takes out only blood-anything's entries; the copies it saved
(`<file>.blood-anything.bak`) stay until you delete them.

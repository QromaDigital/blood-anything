# Blood Anything

Port TypeScript/JavaScript, Python, C, Go, Ruby, Java, Kotlin, PHP, C#, PowerShell or Swift code to
[Blood](https://github.com/anomalyco/blood), one piece at a time, and prove each piece against the
original.

You or your coding agent write the Blood. This tool does the rest: it finds what is worth moving,
builds the bridge so your app can call it, records what the original really does, replays that
against the port, and refuses to call it done until everything matches.

It is a fork of [rust-anything](https://github.com/erkamyaman/rust-anything) by Erkam Yaman (MIT)
with Blood as the target instead of Rust. The recording, checking and app tooling is theirs. It is
not affiliated with that project or with Blood.

## Install

```sh
cargo install --git https://github.com/QromaDigital/blood-anything --locked
blood-anything doctor      # says what is missing
blood-anything setup       # adds the MCP server and the skill to your coding agents
```

This builds the tool from source, which takes a few minutes. You need [Blood](https://github.com/anomalyco/blood/releases) 0.0.19 or newer, Rust (the bridge between
your language and Blood is a generated Rust crate), and the runtime of the language you port.
Details: [Install](docs/install.md).

## Try it

```sh
blood-anything analyze .                       # what to port first, and what will bite
blood-anything bridge . src/slug.ts            # makes blood/slug-blood with stubs
blood-anything record blood/slug-blood         # runs the original, saves its answers
# write blood/slug-blood/src/port.blood
blood-anything build blood/slug-blood
blood-anything diff blood/slug-blood           # which answers differ, and where
blood-anything gate blood/slug-blood           # done, or what is missing
blood-anything enable blood/slug-blood         # every caller gets the Blood version
blood-anything disable blood/slug-blood        # and back, byte for byte
```

Only the slow part, with an agent doing the writing:

```sh
blood-anything go --agent claude -- node bench.mjs
```

[A first port, step by step](docs/examples/first-port.md)

## What it can do

| You want to | Commands |
| --- | --- |
| Know if it is worth it | `worth-it`, `profile`, `projects`, `analyze`, `brief` |
| Port one unit | `bridge`, `refresh`, `record`, `explore`, `build`, `diff`, `gate` |
| Port the hot path in one go | `go` |
| Look for what the recording missed | `fuzz`, `mutate`, `coverage`, `cases`, `confidence`, `next` |
| Measure it | `bench`, `profile --hotpath` |
| Switch it on safely | `shadow`, `enable`, `disable`, `drift`, `log` |
| Port a whole app (CLI, server or library) | `app record`, `app front-door`, `app wire`, `app replay`, `app lift` |
| Start a new app in Blood | `new`, `spec check`, `spec approve` |
| Change a port that passes | `equiv` |
| Check the checker | `selftest` |
| Ship and report | `package`, `report`, `map`, `contract`, `result`, `obligations` |

Every step is also an MCP tool: `blood-anything mcp` ([list](docs/tools.md)).

## How a port is laid out

```
blood/slug-blood/
  src/port.blood      the port: this is what you write
  src/port.rs         the types each function takes and returns; the bodies are generated
  src/glue.blood      generated: how the bridge calls the port
  package.blood       the Blood package
  cases.jsonl         what the original answered
```

To change a type, change it in `src/port.rs`, run `blood-anything refresh <crate>`, and match it in
`src/port.blood`. `gate` refuses a port with logic written in Rust.

## Know before you use it

- **Blood is pre-alpha.** Its compiler changes between releases; this was built against 0.0.19 and tried on
  a development build of 0.0.20.
- **Small functions can get slower.** Every call crosses a bridge. `bench` tells you, and `go` leaves
  a slower port off.
- **A pass covers what was tried**, not every input. See [what it can't
  catch](docs/how-it-works.md#what-it-cant-catch).
- **Not every language was tested with Blood.** [Status](docs/STATUS.md) says which were, and what
  is known not to work.

## Docs

[How it works](docs/how-it-works.md) · [Whole apps](docs/whole-apps.md) · [Languages](docs/languages.md) ·
[Types](docs/types.md) · [Tools](docs/tools.md) · [Packaging](docs/packaging.md) · [FAQ](docs/faq.md) ·
[Privacy](docs/privacy.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) ·
[Changelog](CHANGELOG.md)

## License

MIT, as the original: see [LICENSE-MIT](LICENSE-MIT). What it builds on: [CREDITS.md](CREDITS.md).

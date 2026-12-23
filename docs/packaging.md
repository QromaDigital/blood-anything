# Ship a port as a package

Once a port passes `gate`, `blood-anything package <crate>` lays it out the way end users install
Rust extensions: maturin wheels for Python, napi-rs's per-platform npm packages for Node, one npm
package for wasm, and for a whole Node CLI's front door, an npm command backed by a binary per
platform ([below](#a-whole-cli-front-door)). It writes files only. It builds nothing for other
platforms (the generated GitHub Actions workflow does that) and never publishes. Back to the
[README](../README.md).

```sh
blood-anything package blood/fuzzy-blood                     # writes blood/fuzzy-blood/package/
blood-anything package blood/fuzzy-blood --dry-run           # lists the files instead
blood-anything package blood/textkit-blood --name textkit-fast --version 2.0.0 --out dist/textkit
```

| Flag | Default |
| --- | --- |
| `--name` | the crate name (`fuzzy-blood`): one ported unit is not the whole original package |
| `--version` | the original package's: the nearest `package.json`, or `pyproject.toml` (`setup.cfg`, `__version__`) |
| `--out` | `<crate>/package` |
| `--fallback` | napi only: the module loaded where no binary fits |
| `--dry-run` | write nothing, list the files |

The output folder holds `blood-anything-package.json`, the list of files the last run wrote; a
rerun replaces those and leaves anything else you added. A non-empty folder without it is
refused.

`package` refuses a crate whose `src/port.blood` still calls `unported(..)` or has a function
that only traps (`--dry-run` still lists what it would write). For napi and wasm it then runs the
recorded cases through the package it just wrote, with `BLOOD_ANYTHING_MODE=new` so the loader
cannot fall back to the original, and fails on a case that differs; the printed notes say
`Verified: all N recorded cases ...`, or `Not verified: ...` when there are no recorded cases or no
binary for this machine. A wheel is not built or run by `package`; its note says so.

The notes also name the exports of the original that the package does not have: functions and
classes kept in the original, others the crate never mentions, and constants (TS/JS and Python).
Someone who replaces the original package with this one still needs them. When both packages can be
installed under different names, import them from the original. When this one takes the original's
import name, as a Python wheel does, first move them to a module that stays, or keep the original
under another name.

## Python (PyO3)

A self-contained maturin project: `pyproject.toml`, a copy of the crate (`Cargo.toml` with an
empty `[workspace]`, `Cargo.lock`, `build.rs`, `src/`) and the wrapper package, renamed to the
original's module. The port of `src/textkit/` installs as `import textkit`; a single module such
as `src/textkit/words.py` installs as `textkit.words`. The bridge already builds against PyO3's
`abi3-py39`, so one wheel per platform covers every CPython from 3.9 on.

```sh
pip install blood/textkit-blood/package                       # builds with maturin from PyPI
cd blood/textkit-blood/package && maturin build --release     # or a wheel in target/wheels
```

`.github/workflows/<name>-wheels.yml` builds wheels with `PyO3/maturin-action` for macOS
(arm64, x86_64), Linux (manylinux x86_64, aarch64) and Windows x86_64, plus an sdist, installs and
imports the wheel where the runner can run it, and uploads everything as artifacts.

## Node (napi-rs)

The napi-rs layout:

```
package/
  package.json        main package: optionalDependencies on every <name>-<platform>
  index.cjs           the Blood port for this platform, or the fallback
  native.cjs          picks the binary: ./npm/<key>/ (a local build), then <name>-<key>
  binding.cjs         the crate's index.cjs (codecs, error classes) over that binary
  fallback/           the original, when it is one plain JS file that imports nothing
  guard/              the unit's adapter guard (<stem>.guard.js), when it has one
  npm/<key>/          one package per platform, each holding <lib>.<key>.node
```

Keys are napi-rs's: `darwin-arm64`, `darwin-x64`, `linux-x64-gnu`, `linux-arm64-gnu`,
`win32-x64-msvc`. npm installs only the platform package whose `os`, `cpu` and `libc` match. Where
none does (musl, FreeBSD, 32-bit), `index.cjs` loads the fallback: the original file copied in,
or the module given with `--fallback` (for example the original npm package). The fallback is
silent unless `BLOOD_ANYTHING_DEBUG` is set, and `module.bloodAnythingBackend` (`'blood'` or
`'original'`) says which one answered; with `BLOOD_ANYTHING_MODE=new` the loader throws instead of
falling back, which is the mode to check an installed package in: a `diff --module
<package>/index.cjs` without it can pass with no Blood running. A TypeScript
original is not copied, since Node does not strip types under `node_modules`; pass built JS with
`--fallback`. Without a fallback the package throws, naming the platform and the builds it has.
`BLOOD_ANYTHING_MODE=old` loads the fallback on any platform.

When the crate was built (`blood-anything build`), this machine's binary is copied into its
platform folder, so the package can be tried before CI runs:

```sh
npm pack blood/fuzzy-blood/package/npm/darwin-arm64 && npm pack blood/fuzzy-blood/package
npm install ./fuzzy-blood-darwin-arm64-0.1.0.tgz ./fuzzy-blood-0.1.0.tgz
```

`.github/workflows/<name>-npm.yml` builds every platform with cargo (macOS x86_64 is
cross-compiled on the arm64 runner; Linux is built on Ubuntu 22.04, so it needs glibc 2.35 or
newer), checks that the binary loads where the runner can load it, and packs every package into
the `npm-tarballs` artifact. Publish the platform packages before the main one, and only under
names you own: until `<name>-<key>` exists on npm, anyone could publish it.

## Node (wasm-bindgen)

One package for every platform: `index.cjs`, the built `pkg/` and its type declarations. Run
`blood-anything build` first; `package` refuses without `pkg/`.

## A whole CLI (front door)

Pointed at a front door (`blood/app`, made by `app front-door` and `app wire`) of a Node CLI,
`package` lays out the command itself, the way esbuild and Biome ship theirs: one npm package per
platform holding the front door binary, and a main package that installs the command and depends
on the original at the exact version that was recorded. Every run the Blood port covers is answered
by the binary; every other run goes to that original, so the command prints what the original
prints either way.

```sh
blood-anything package blood/app --name prettier-rs              # original from ./node_modules
blood-anything package blood/app --original prettier@3.6.2 --out dist/prettier-rs
```

| Flag | Default |
| --- | --- |
| `--name` | `<app>-rs` (`prettier-rs`) |
| `--version` | the original's version (`3.6.2`) |
| `--bin` | the package name without its scope; repeat for more commands |
| `--original` | the package the front door runs (`node node_modules/<package>/...`), at the version installed in the repository's `node_modules` (`BLOOD_ANYTHING_REPO` or two folders above the front door). Only an exact version is accepted |

```
dist/prettier-rs/
  package.json        bin, dependencies: { prettier: "3.6.2" }, optionalDependencies on <name>-<key>
  bin/prettier        a Node launcher (see below)
  lib/native.cjs      finds this platform's binary and the pinned original
  lib/install.cjs     postinstall: puts the binary in place of the launcher
  LICENSE*            the notices beside the front door and in the folder above it
  npm/<key>/          one package per platform: bin/<binary>, the same notices
```

How a run reaches the original:

- The launcher runs the binary with `BLOOD_ANYTHING_ORIGINAL_BASE` set to the folder Node resolved
  the pinned original from (it skips a copy of another version, such as a project's own
  `prettier`). With no binary for the platform, or with `BLOOD_ANYTHING_MODE=old`, it runs the
  original itself.
- Outside Windows, the postinstall script copies the binary over the launcher, so a run the port
  covers starts no Node process. The binary then looks for `node_modules/<original>` in the
  folders above itself, nearest first, which is the main package's own `node_modules` or the
  folder npm hoisted it to. A dev build outside `node_modules` keeps running the original from
  the repository. With install scripts off (`--ignore-scripts`, pnpm's default for dependencies)
  the launcher stays: same output, plus Node's start-up on every run.

When the front door was built (`cargo build --release --locked` in `blood/app`), this machine's binary
is copied in. `package` refuses it when it is older than the front door's sources, a wired unit
crate's (and the path dependencies they name), `Cargo.lock` or `build.rs`. A binary that is not
recorded as built from the current contents of those files is built again with
`cargo build --release --locked`, in place, and a note says so; this also replaces a binary you
signed or stripped yourself, so do that on the packaged copy. Then `package` replays the
recorded cases through that very file before packaging (`app replay --build <the binary>`), failing
on a difference. It also compares the original's version it would pin with the one `app record`
stored in `blood-anything.cases.json`, and refuses a different one (`--original name@version` or
installing the recorded version fixes it; a recording without the stored version says so in the
notes). What the generated description claims is that the binary matched the original on the
recorded runs, not on every run.

```sh
npm pack dist/prettier-rs/npm/darwin-arm64 && npm pack dist/prettier-rs
npm install -g ./prettier-rs-darwin-arm64-3.6.2.tgz ./prettier-rs-3.6.2.tgz
```

`.github/workflows/<name>-npm.yml` builds the binary for every platform and packs every
package.

## Where the workflow goes

GitHub runs workflows only from the repository's `.github/workflows/`. `package` writes the
workflow inside the output folder, with `working-directory` set to that folder relative to the
repository root, and says where to move it.

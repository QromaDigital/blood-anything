# How much does a passing replay tell you?

A match says what happened on the calls you recorded under the comparison rules you chose. To decide what to test next, look for inputs the recording missed and try a deliberate mistake. These commands work on a generated bridge. Install the development build with `cargo install --path . --locked` from a trusted checkout if your installed release lacks them.

```sh
blood-anything next . --json
blood-anything coverage blood/check-blood
blood-anything confidence blood/check-blood --json
```

Use the [two-call walkthrough](examples/first-port.md) to create `blood/check-blood`. Run `diff` and `gate` on the build under review. The inspection commands do not compile or run the port. They take the recording lock and can recover the original cases from an interrupted fuzz round.

## Pick a boundary

`next` at a repository root names the most urgent unfinished port and its next step (`crate` in the JSON says which one). A crate whose manifest cannot be read is named too. With no unfinished port it suggests `analyze`. In the [migration plan](how-it-works.md#reading-a-recommendation), read `next[].plan` for runtime prerequisites, evidence and a recommendation to record, review or defer a unit. On [Three.js](https://github.com/erkamyaman/rust-anything/blob/main/docs/examples/three-rs/README.md), planning with `--lang ts --include 'src/**'` moved math before cameras and both before animation. It also identified two conflicting `reference` exports. All five remaining suggestions scaffolded with `bridge`. Scaffolding alone says nothing about compilation or behavior.

## Find a gap in recorded inputs

Use `coverage` to inspect input shapes, duplicates, class calls and error counts. Specify numeric domains you care about. The tool cannot infer a business rule from a number type. Each `--interval` names the function, zero-based recorded argument position and finite lower and upper bounds. C lengths derived from a buffer do not take up a recorded position. Supply up to 16 intervals per function.

```sh
blood-anything coverage "$VERIFY_DIR/bridge" \
  --interval sampleCurve:0:0:1 --interval sampleCurve:1:0:1 --interval sampleCurve:3:0:1
```

In the [case study](https://github.com/erkamyaman/rust-anything/blob/main/docs/examples/three-rs/README.md#reproduce) based on [Thomas O’Neill](https://github.com/oneilltomhq)’s [three-rs](https://github.com/oneilltomhq/three-rs), the three arguments are time and two x coordinates. The original recording had 449 curve calls. Only 33 used a time strictly inside (0, 1), and just five of those had both x coordinates in [0, 1]. Adding 504 probes raised those counts to 953, 537 and 509. There was still no interior sample in the top quarter of the first x coordinate. A useful next case has that coordinate set to 0.9 with an interior time. Keep the earlier recording for comparison.

The report separates endpoints, strict interiors, outside values and non-finite inputs. An interior quarter without a representable observation or an interior share below 10% of finite calls can trigger `thin_interior`. `thin_joint` means fewer than half the interior calls also had the other selected arguments in range. Pair counts describe observed relationships. These are heuristics. Numeric comparisons use binary64. Distinct counters are bounded and the report flags truncation and unrecognized cases. A 16 MiB row limit and a 1,024-level nesting limit bound the audit. When a verified recording exceeds an audit limit, `confidence` marks coverage unavailable and retains the other evidence. Beyond 2,048 nested containers verification itself stops before parsing the row. The recording remains unverified. No argument values are printed. Input counts cannot establish branch coverage. For TS/JS and Python, `record` measures that itself and names the outcomes no input reached ([how](inputs.md#inputs-for-conditions-no-input-reached)).

## Check whether the cases would catch a mistake

For a trusted generated JS/TS N-API bridge, start with one experiment.

```sh
blood-anything mutate blood/check-blood --limit 1
```

The baseline must compile and match the entire verified recording. The tool makes deterministic source edits such as flipping a comparison, swapping call arguments or changing `min` to `max`. In the walkthrough this changes `contains('@')` to `starts_with('@')` and one of the two calls catches it. It tries at most eight by default, configurable from 1 to 64. A small wrapper may have no eligible edits. For a specific hypothesis, supply one or more complete replacements for `src/port.rs` with `--variant`. This CLI-only option replaces automatic generation.

For the walkthrough, save the earlier `starts_with` implementation to `wrong.rs` outside the bridge, leaving the corrected `contains` implementation in place. Run `blood-anything mutate blood/check-blood --variant wrong.rs`. One mismatch is enough to detect that change. On the isolated Three-rs math build, a shortcut returning `t` for equal control points at interior times differed from the original on 63 calls.

| Outcome | What to do |
| --- | --- |
| `detected` | Check the mismatches count. The cases distinguished this variant. |
| `surviving` | Look for a distinguishing input. An equivalent edit can survive. |
| `invalid` | The changed program failed to compile. Choose a meaningful change. |
| `inconclusive` | Inspect the build, timeout, panic or replay failure before drawing a conclusion. |

`blood-anything mutate blood/check-blood --hunt` looks for an input that tells each surviving change from the port and prints the command that records it. [When a change survives](how-it-works.md#when-a-change-survives) explains the answers.

Each trial uses a private copy and a fresh release library. The tool checks the recording, ignores known-difference allowances and keeps the configured comparison policy. Custom batch indexes must pass the baseline too. A broken batch trial is inconclusive. Use standalone manifests for dependencies inheriting workspace settings. Staging refuses symbolic links, special files, incomplete fuzz recovery and oversized copies. Staging limits include 64 local crates, 20,000 files and 256 MiB. Variant files have a combined 64 MiB limit. Cargo and Node can execute arbitrary local code, including build scripts. A temporary copy provides no sandbox. Use only trusted code.

## Outcome and level

Each claim in `gate --json` has two separate fields. `outcome` says what happened to a check. `level` says how strong the evidence is.

| Level | Meaning |
| --- | --- |
| `measured` | a timing or a count on this machine |
| `inferred` | a pattern seen in recordings |
| `tested` | compared on particular inputs: replay, new inputs and mutation runs are never more than this |
| `bounded` | a verifier covered every input up to a stated limit. No command produces this yet |
| `proven` | [Anneal](https://github.com/google/anneal) accepted a spec, for the functions it names. It proves Rust code, so it says nothing about a port in Blood |
| `unknown` | it did not run, is not supported here, or did not finish |

A port has no overall level. `against` names what the claim compares with: `original`, `reference-port` or `spec`. `rests_on` lists the assumptions, for example a float tolerance.

The `canary` claim is `tested`. It says the replay noticed changed answers, and nothing about inputs that were not tried.

[`equiv`](how-it-works.md#changing-a-port-that-already-passes) is `tested`, against `reference-port`. It never combines with a level against the original: a port that matches a reference that matched the original has not been compared with the original by this command. What was not compared, such as batch functions, is listed in a `not_run` claim, `equiv-not-compared`.

The Node and Python bench drivers get their input over stdin and seal the timings with a key made for that run. The port still runs in the process that times it, so a port that behaves differently while it is timed is not detected.

## Read the report and decide

`confidence` shows the original contract digest, match counts, exceptions, unchecked effects, input gaps, held-out comparisons by source (fresh, boundary, explored and perturbed), and mutation outcomes. The local assessment is `blocked`, `incomplete`, `review` or `checked`. Even `checked` requires a human decision about callers, [fallbacks](how-it-works.md#switch-a-port-on-and-off), live traffic and rollback.

- `current` means a saved result has a matching local fingerprint. Read the outcome too. A current failure is still a failure.
- `stale` means the port, recording, comparison settings, local Rust dependencies or built library changed, or the result was made by another blood-anything release, toolchain, runtime or Cargo setting. In the second case the `reason` field says so. Rebuild first if sources changed, then rerun the command.
- `absent` or `invalid` means there is no usable result. Partial replays, custom Node flags and command-line comparison overrides cannot certify the full default replay. A custom diff leaves the last default host observation available for inspection. A gate with Node overrides requires a default run to establish fresh evidence. A skipped or disabled held-out check supplies no fresh evidence.
- `logged_gate` is there when this machine has no gate result of its own for the port, as in a fresh clone. It is the newest gate line of the committed `blood/audit.jsonl`, with its date and port version. Anyone who can edit the repository can edit that line, so it is never a check made here: `gate` stays `absent` or `stale`, and the assessment does not change. Run `gate` to check it.

The hashes cover the manifest, recording, approvals, gate settings, generated loaders and local Rust sources. Explicit Cargo path dependencies include build dependencies and local overrides in the bridge manifest’s `[patch]` and `[replace]` tables. For a workspace member the scan uses the workspace manifest, lockfile, inherited dependencies and root overrides. A local path declared at the workspace root may invalidate a result even when unused. Cargo config files and build-related environment variables are part of `verifier_id`, a hash of the setup that made the result. Cargo and rustup read them from the folder you run the command in, so run the commands from the same folder.

The scan follows nested `include!` expressions relative to each source file. It hashes `include_str!` and `include_bytes!` targets as data. A linked or out-of-crate target or more than 4,096 literal includes across the dependency graph can prevent a current result. A literal include inside a `macro_rules!` definition prevents a current result because the expansion site determines the path. Renamed macros and computed paths need separate review.

When Blood Anything cannot establish build freshness, `confidence` reports an unverified build and default replay stops. For a macro include, move the include to a direct constant at the intended location and rebuild. For a JS-only diagnostic you can explicitly select a module with `diff --module PATH`. This bypasses the native build check and cannot establish a current default result.

`build` writes `.blood-anything/built-from.json` with the content hashes of the sources and the installed library, including `#[path]` modules and files a `build.rs` declares with `rerun-if-changed`. A replay runs only while both match, and `gate` does the same for the tests. File dates can only cause an extra refusal. A `build.rs` that reads files it does not declare, or that declares a folder, is outside the hash, and registry crates are covered only through `Cargo.lock`.

Replay and gate observations also include the built artifact. Mutation trials rebuild privately. Local receipts in `.blood-anything/` can be edited, so they catch mistakes and not a person who forges them. They cannot attest to remote packages, undeclared build-script inputs or runtime state. Rerun after any such change. For an independent check, pass the [contract digest](how-it-works.md#check-one-boundary-in-two-jobs) from the original job to a separate replay.

`next` returns one reason, a stable `code`, an argument vector `argv` or null, `review_required` and `settles`. With `settles: true` the command changes the answer, for example `compare_messages` with `record --messages`. With `false` it only shows more, for example a failing case again. `argv` is null when only a person can settle the question: an original that varies for a reason `--pin-clock` does not reach, an accepted difference, a setting that loosens the comparison. `next` can reproduce a held-out failure with its seed and input budget. Check the command and working directory, use an argument array without shell evaluation, and stop for human review when flagged. No suggestion automatically accepts a difference.

All four commands support `--json`. Successful inspection exits 0 even when it reports a problem. `mutate` exits 0 only if all attempted variants were detected, 1 for a completed run with any other outcome, and 2 on setup errors. The mutation response includes `saved`. A completed experiment can return `saved: false` when inputs changed, another experiment published first or the result could not be written. The [MCP tools](tools.md) accept `crate`, with `intervals` for inspection or `limit` for automatic mutation. The original `gate` remains the command that enforces the configured checks.

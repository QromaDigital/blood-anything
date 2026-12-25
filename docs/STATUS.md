# Status

What was run with Blood, and what was not. Updated 2026-12-24, on Windows 11 x64 with Blood 0.0.19.
The finished ports were built and checked again with a development build of 0.0.20.

## Summary

- **The engine** (recording, comparing, gating, whole apps) is a fork of rust-anything 6.4.0, which
  its authors ran on real projects in most of these languages. Those runs made Rust, not Blood, so
  they are not counted here.
- **The Blood part** (the bridge, the generated glue, the build, the checks that read Blood) was run
  end to end for all 11 languages: TypeScript/JavaScript, Python, Java, Kotlin and PowerShell on
  Windows, and Go, Ruby, PHP, C#, C and Swift on GitHub's Linux machines (Swift on macOS too).
- **Go, Ruby, PHP, C#, C and Swift** were run on [small originals](../demo/ports) of three or four
  functions: numbers, text, lists and errors. [This workflow](../.github/workflows/ports.yml) makes
  those ports again on every push, and checks that one planted mistake is caught in each language.
- **Tests** of version 0.1.7. A test whose tools are missing skips itself and counts as passed.

  | System | Blood | Passed | Failed |
  | --- | --- | --- | --- |
  | Windows 11 x64 | 0.0.19 | 5,062 | 0 |
  | Linux x64 (GitHub) | 0.0.20 | 5,266 | 0 |
  | macOS arm64 (GitHub), version 0.1.6 | 0.0.20 | 5,261 | 0 |

  On Windows, two of them failed in the full run and passed when run again on their own. GitHub had no
  Mac free for 0.1.7.

  The Linux machine also has Go, Ruby, PHP, C# and a C compiler, so recording and comparing ran there
  for those languages, with a Rust stand-in as the port and not a Blood one.
- **`selftest`** catches 40 of 40 deliberately wrong ports. Blood itself refuses to build 14 of them,
  because they read files, start programs or print without declaring it.
- **macOS and Linux**: the [test workflow](../.github/workflows/ci.yml) runs the tests on both; no
  port was made there by hand. **Android** was tried on
  emulators with Android 9, 11 and 15, not on a phone.

Read one language only: `blood-anything explain status <lang>`.

**Run**: done end to end with a Blood port. **Not run**: the code is there and nobody has tried it
with Blood yet.

## Porting units

| Language | Status | Notes |
| --- | --- | --- |
| TypeScript/JavaScript | Run | napi and wasm. Functions, a class, async, JSON objects, UTF-16 offsets, pinned clock and random numbers, `--batch`. The largest unit matched 1455 recorded calls and 674 new inputs |
| Python | Run | Functions, a class, exceptions, pinned clock and random numbers: 552 recorded calls and 577 new inputs matched. Integers beyond 64 bits raise `OverflowError` |
| Java | Run | One class of static methods: 335 of 358 recorded calls matched. The other 23 return half of an emoji, which a Blood `str` cannot hold; they pass only as accepted differences |
| C | Run | A small port matched 594 recorded calls, gate passed (Linux). A larger one was called directly on Windows, 120,000 calls equal to the original. `record` and `diff` need `fork`, which Windows does not have |
| Go | Run | A small port matched 781 recorded calls, gate passed (Linux) |
| Ruby | Run | A small port matched 805 recorded calls, gate passed (Linux) |
| Kotlin | Run | 535 recorded calls match, gate passed (kotlinc 2.2.21) |
| Java and Kotlin for Android | Run | 537 calls of a Kotlin original recorded on Android 15 match, and a wrong port is caught: compiled for ARM64 (translated by the emulator), and as WebAssembly on x86_64 and 32-bit x86 with Android 9. On an Android 11 emulator, 537 calls of a Java original match on `armeabi-v7a` and `arm64-v8a` (both translated by the emulator) and `x86_64`; GitHub repeats that on every push. Not tried on a phone |
| PHP | Run | A small port matched 805 recorded calls, gate passed (Linux) |
| C# | Run | A small port matched 781 recorded calls, gate passed (Linux) |
| PowerShell | Run | 412 recorded calls match, gate passed (pwsh 7.7) |
| Swift | Run | A small port matched 568 recorded calls, gate passed (Linux and macOS) |

## Commands

| Command | Status | Notes |
| --- | --- | --- |
| `bridge`, `record`, `diff`, `gate`, `build` | Run for the languages marked Run above | |
| `bench` | Run | Functions that take under about 4 microseconds are slower than in Node (4 to 22 times: the crossing costs more than the work); an edit distance is 1.6 times faster over its recorded inputs and 2 to 8 times on 8 to 512 characters; a batch over 50,000 items took 3.4 ms against Node's 8.0 ms |
| `--batch` (TS/JS) | Run | One function; `run` equals the function item by item |
| `fuzz`, `mutate`, `equiv`, `explore`, `enable`, `disable`, `shadow`, `package`, `report` | Run on TS/JS | `mutate` works on TS/JS (napi) only, as in the original tool; the rest except `equiv` was run on Python too, or shares its code. The Python wheel was not built |
| `app record`, `front-door`, `wire`, `replay`, `lift`, `drift` | Run | A small Node CLI (30 cases) and a small Node server (28 cases) became programs that run without Node |
| `app shadow`, `app handoff` | Run | The server above; a CLI that writes a file, original against itself |
| `selftest` (TS/JS, Python) | Run | Catches deliberately wrong Blood ports |
| MCP server | Run | 41 tools, the same ones as the original tool |
| `BigDecimal` and `BigInteger` seams (Java) | Not run | |

## Speed next to Rust

The same functions, ported once to Blood with this tool and once to Rust with rust-anything 6.4.0,
called from Node on the same Windows PC. Best of nine rounds, crossing included. The Blood column is
version 0.1.7, which runs small calls in WebAssembly and the others through N-API.

| Function and input | Node | Blood | Rust |
| --- | --- | --- | --- |
| Edit distance, 256 characters | 834 µs | 96 µs | 89 µs |
| Edit distance, 10 characters | 1.9 µs | 0.66 µs | 0.71 µs |
| Slug, 1,000 characters | 11.3 µs | 4.6 µs | 13.7 µs |
| Slug, 10 characters | 0.12 µs | 0.38 µs | 0.52 µs |
| Mean of 50,000 numbers | 154 µs | 177 µs | 375 µs |
| Mean of 10 numbers | 0.04 µs | 0.21 µs | 0.21 µs |
| Greatest common divisor | 0.02 µs | 0.11 µs | 0.14 µs |

So Blood is ahead of Rust or level with it here, except in the long edit distance, where it is 5 to 10%
slower. A function that does very little is still slower than in Node with either language, because the
call has to leave JavaScript or cross into WebAssembly. Port the function that holds the loop. The slug
is written over bytes in Blood and over characters in Rust, which is part of its difference.

A batch (`--batch`) gives the biggest gain: it crosses once and runs on all cores. The edit distance
of one text to many, on the same PC with 12 threads:

| Batch | Node, one by one | Blood batch | Times faster |
| --- | --- | --- | --- |
| 1,000 texts of 256 characters | 1,008 ms | 13.5 ms | 75 |
| 100 texts of 256 characters | 101 ms | 1.7 ms | 59 |
| 10,000 texts of 10 characters | 20.8 ms | 0.6 ms | 34 |
| 100 texts of 10 characters | 0.18 ms | 0.04 ms | 5 |

## Which command covers which language

The tables above say what was run. This one says what each language can be asked for. It comes from
the engine this tool shares with rust-anything. `yes` means the command does its job for that
language; `no` means it refuses and prints what to use instead.

| Language | `analyze` | whole app | unit bridge | `record`/`diff` | `shadow` | `enable` | `profile` | `package` |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| TypeScript/JavaScript | yes | yes | napi-rs, wasm-bindgen | yes | yes | yes (napi, wasm) | yes (`node` on 22.6+; `npx` and `npm run` where Node allows `--cpu-prof` in `NODE_OPTIONS`, as 24 does) | napi, wasm, CLI front door (Node CLIs) |
| Python | yes | yes (parenthesized main guards recognized) | PyO3 | yes | yes (module) | yes (PyO3) | yes | PyO3 |
| C | yes | yes | `extern "C"` drop-in | yes | yes (`CAbi` file) | no | no (`perf record -g`) | no |
| Go | yes | yes | dispatcher + generated driver | yes | yes | no | yes | no |
| Ruby | yes | yes | magnus, FFI | yes | yes | no | yes | no |
| Java | yes | yes | JNI + binary wire | yes | yes | no | yes | no |
| Kotlin | yes | yes | JNI through the Java bridge | yes (`kotlinc` on PATH) | yes | no | no (JFR) | no |
| PHP | yes | yes (`php -S` front door) | JSON dispatcher over `ext-ffi` | yes (`php` with FFI) | no | no | no (SPX or Xdebug) | no |
| C# | yes | yes (ASP.NET) | JSON dispatcher over P/Invoke | yes (`dotnet` on PATH) | no | no | no (`dotnet-trace`) | no |
| C++ | no | yes (any program: `app record`/`app replay`) | no | no | no | no | no | no |
| Swift | yes | yes (any program: `app record`/`app replay`) | JSON dispatcher over the C ABI (module map) | yes (`swiftc` on PATH) | no | no | no (Instruments) | no |
| Dart | no | yes (any program: `app record`/`app replay`) | no | no | no | no | no | no |
| PowerShell | yes | yes (any program: `app record`/`app replay`) | JSON dispatcher over P/Invoke (Reflection.Emit) | yes (`pwsh` 7.4+) | no | yes | no (`Measure-Command`; start-up first) | no |
| CUDA | no | yes (any program: `app record`/`app replay`) | no | no | no | no | no | no |
| Assembly | no | yes (any program: `app record`/`app replay`) | no | no | no | no | no | no |

C++, Dart, CUDA and Assembly have no adapter, so `analyze` does not read their source; their programs
still run through the whole-app flow, which compares any runnable program's output. `go` needs
`profile`, so it runs where `profile` does.

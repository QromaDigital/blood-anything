# Changelog

## 0.1.7

- **Small calls from Node are about as fast as with rust-anything, or faster.** A TS/JS port is now also
  compiled to WebAssembly, inside the same `.node` file, and calls with numbers, booleans, short text and
  short lists of numbers run there without leaving JavaScript. On a Windows PC `gcd(1071, 462)` went from
  225 to 114 ns, against 139 ns with rust-anything 6.4.0, and a slug of 10 characters from 548 to 377 ns,
  against 517 ns.
- Everything else still goes to the native library: longer arguments, other types, errors, crashes,
  functions that take long, and ports that reach outside themselves (`std.os`, `extern`, the clock).
- **Every native call is cheaper**, in all languages: the reply is written once instead of copied. That
  took about 15 of 100 ns off a small one.

Run `blood-anything refresh` and then `build` on an existing port to get this.

## 0.1.6

- **Fixed:** `diff --profile android` failed on Android 11, which does not let adb read the folder the
  test app wrote its result to.
- **Fixed:** after the first `build --profile android` of a port, `diff` on a 64-bit ARM phone asked for
  that chip to be built again.
- **32-bit ARM on Android has now been run:** 537 of 537 calls of a Java sample match on an Android 11
  emulator, on `arm64-v8a` and `x86_64` too, and GitHub repeats it on every push.
- **Simpler start to a whole-app port:** the agent sends one numbered list of decisions, compares each
  dependency with its Blood replacement, and leaves your cutover steps as a checklist in
  `blood/CUTOVER.md` in place of the script `blood/cutover.sh`.

## 0.1.5

- **Fixed on Android chips other than 64-bit ARM:** every crash of the port that the app caught kept some
  of the port's stack, so after a few thousand of them every call failed. The message of such a crash was
  unreadable; it now has Blood's trap number.
- **Faster small calls:** whole numbers and the lengths of lists cross without `bind`'s checks for
  untrusted bytes, and a whole number comes back without an allocation. On a Windows PC the Blood side of
  `gcd(48, 18)` went from 80 to 51 ns, and of the mean of 100 numbers from about 550 to 250 ns.
- **Faster WebAssembly on Android:** calls use the port's memory and functions again instead of looking
  them up each time. The same `gcd` call went from 6.0 to 0.45 µs, measured on that PC and not on a phone.

Run `blood-anything refresh` and then `build` on an existing port to get this.

## 0.1.4

- **Android on every chip:** `build --profile android` makes `arm64-v8a`, `armeabi-v7a` and `x86_64`
  again, and `x86` on request. Blood compiles for 64-bit ARM only, so the libraries for the other chips
  hold the port as WebAssembly and run it with [wasmi](https://github.com/wasmi-labs/wasmi): the same
  answers, slower, and a library of 3 to 5 MB.
- `diff --profile android` uses the library built for the device, or one that its emulator translates.

Run `blood-anything refresh` on a Java or Kotlin port before you build it for Android.

## 0.1.3

- **Android:** Java and Kotlin ports in Blood build for Android and run there.
  `blood-anything build <crate> --profile android` writes two libraries to ship in `jniLibs/arm64-v8a`,
  and `diff <crate> --profile android` runs the port inside a small app that it installs for the run
  and removes afterwards. 64-bit ARM and Android 9 or newer, which is what Blood compiles for.
  [blood-native](https://github.com/erkamyaman/blood-native) showed that Blood runs there.
- Java has a small original in `demo/ports` too, ported on GitHub on every push.

Run `blood-anything refresh` on a Java or Kotlin port before you build it for Android.

## 0.1.2

Speed. The [status page](docs/STATUS.md#speed-next-to-rust) has the measurements.

- TypeScript and JavaScript: text and lists of numbers are copied across in one step instead of one
  character or number at a time. Text of 1,000 characters runs 3 to 4 times as fast as in 0.1.1, and a
  list of 50,000 numbers more than twice as fast.
- Every language: lists of floats and bytes cross into Blood in one step, and short answers and calls
  reuse their memory.
- A batch of a few hundred heavy items now uses all cores.
- The skill says how to write Blood that builds text quickly.

Run `blood-anything refresh` and `blood-anything build` on the ports you already have.

## 0.1.1

Brings over everything rust-anything 6.4.0 added after the copy 0.1.0 was made from.

- **Security:** a repository you did not write could make 0.1.0 delete or change folders outside the
  project, crash it, or put code into the files it generates. Update before you run it on someone
  else's repository. Found and fixed in rust-anything 6.4.0, most of it reported by Aarish Bhesania
  (@bhesaniaaarish).
- `obligations size` records why one unit may be larger than its original.
- The recording names the program that wrote it, and says when another one compares it.
- `doctor`, `bench` and `analyze` read the Node version a project asks for with the same code.
- Long lists cross into Blood about twice as fast.
- Go, Ruby, PHP, C#, C and Swift were run with real Blood ports, on GitHub on every push.
- Fixes to how Go, Java, Ruby, Swift, C, C#, Python, PHP and PowerShell sources are read.

## 0.1.0

First public version: a fork of [rust-anything](https://github.com/erkamyaman/rust-anything) 6.3.0
that ports code to [Blood](https://github.com/anomalyco/blood) instead of Rust.

- All 60 commands and 41 MCP tools of rust-anything, with ports written in Blood.
- The generated inputs hold `Ⅳ` and U+0345, which are alphabetic in Unicode but not letters.
- Fixes for Windows paths in `mutate`, `profile`, `go` and the recorded test inputs.

[Status](docs/STATUS.md) says which languages were run with Blood.

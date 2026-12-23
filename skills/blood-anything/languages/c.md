# C ports

The bridge is `extern "C"` functions with the original names and a header, so callers do not change. Arguments cross into Blood as packed bytes, which costs on the order of a hundred
nanoseconds a call: `bench` shows small helpers slower than C, so port them with their callers. Scalars keep their C
width and sign (`int` is `i32`, `long` is 32 bits on Windows, `size_t` is `u64`); a port function
returns `T` as the C one does. `profile` does not cover C (use `perf`), and `--batch` and `enable`
are not for C.

## Constructs

- **Errors and undefined behavior**: inputs recorded as `crash:` (a signal in the original) are
  undefined behavior, and any result passes. Undefined behavior that does not crash
  (`ispunct(1000)` reads past glibc's table and returns 1) is recorded like a real result. Tell the
  user and ask whether to keep that function in C (`bridge --keep`) or to list the case in
  `known-diffs.jsonl` with the port's result and the reason ("undefined behavior in C"). `gate`
  counts it as an accepted difference and fails until the user has read the entries and passed
  `--accept-known-diffs`. Never delete the case from `cases.jsonl` or touch `recorded-from.json`:
  `gate` fails on an edited recording, and `record` is the only thing that writes either.
- **Pointers**: a byte pointer with a length parameter is `Vec<u8>` (`mut` when the function writes it: keep its length), a
  pointer to one scalar is `mut Option<T>`, and a returned pointer into a parameter is its offset
  (`Option<u64>`). A `char **` / `const char **` the function points into the first `char` string
  argument is `mut Option<Option<u64>>` (the offset into it). A struct of scalar fields passed or
  returned by value is a struct of the same name in the port (`AVRational`), and an object of its
  fields in cases.
- **Strings**: `const char *` is `Option<Vec<u8>>` in the port: the bytes up to the terminator.
- **Blocked shapes**: contexts, other structs, other `**`, other returned pointers, function
  pointers and variadic functions stay in C: bridge a small wrapper with plain arguments, and say
  so.
- **Integers**: unsigned arithmetic wraps (`wrapping_*`); signed overflow and division by zero are
  undefined, so recorded cases there crash or say nothing.

## Traps

- **libc edges**: `strtod("-")` converts nothing and returns `+0.0`, not `-0.0`; `strtol` with
  base 0 reads `077` as octal and `0x` without a hex digit as `0`; glibc's `toupper(-128)` is
  `128`.
- **Target-dependent C** (inline assembly, `volatile` hardware access, bitfields, `#pragma pack`,
  integers cast to addresses): a recording on this machine says nothing about the target. Keep it
  in C and port the portable logic around it.
- **Macros**: the parser cannot read functions defined through macros, and the plan marks those
  units partial.

## Recording

- In `--inputs`, give buffers as hex text (a number means that many zero bytes, `null` is `NULL`)
  and leave length parameters out; recorded results then hold the return value and what the
  function wrote. For `char **` give the starting offset, `true` for a `NULL` start, or `null` for
  a `NULL` `**`.
- Pass the project's build flags in `CFLAGS` (`-DHAVE_CONFIG_H`, `-I<root>`) when its sources need
  them, and check that the originals compile before reading anything into a failed `record`.

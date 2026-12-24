# Changelog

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

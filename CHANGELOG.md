# Changelog

## 0.1.0

First public version: a fork of [rust-anything](https://github.com/erkamyaman/rust-anything) 6.3.0
that ports code to [Blood](https://github.com/anomalyco/blood) instead of Rust.

- All 60 commands and 41 MCP tools of rust-anything, with ports written in Blood.
- The generated inputs hold `Ⅳ` and U+0345, which are alphabetic in Unicode but not letters.
- Fixes for Windows paths in `mutate`, `profile`, `go` and the recorded test inputs.

[Status](docs/STATUS.md) says which languages were run with Blood.

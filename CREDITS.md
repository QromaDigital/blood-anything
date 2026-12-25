# Credits

Blood Anything builds on the work of other open source projects. Thank you to their authors:

- [rust-anything](https://github.com/erkamyaman/rust-anything) by Erkam Yaman. Blood Anything is a fork of it, with Blood as the target in place of Rust. The recording, checking and app tooling is theirs.
- [Blood](https://github.com/anomalyco/blood) by Anomaly, the language that code is ported to.
- [Matt Pocock's skills](https://github.com/mattpocock/skills), from which the questions, research and working practices for porting a whole app are adapted.

Blood Anything is not affiliated with any of these projects.

## Reading the original's source

- TypeScript and JavaScript: [oxc](https://github.com/oxc-project/oxc).
- The other languages: [Tree-sitter](https://github.com/tree-sitter/tree-sitter) and its grammars for [C](https://github.com/tree-sitter/tree-sitter-c), [C#](https://github.com/tree-sitter/tree-sitter-c-sharp), [Go](https://github.com/tree-sitter/tree-sitter-go), [Java](https://github.com/tree-sitter/tree-sitter-java), [Kotlin](https://github.com/tree-sitter-grammars/tree-sitter-kotlin), [PHP](https://github.com/tree-sitter/tree-sitter-php), [PowerShell](https://github.com/airbus-cert/tree-sitter-powershell), [Python](https://github.com/tree-sitter/tree-sitter-python), [Ruby](https://github.com/tree-sitter/tree-sitter-ruby) and [Swift](https://github.com/alex-pinkus/tree-sitter-swift).
- Rust: [syn](https://github.com/dtolnay/syn) and [proc-macro2](https://github.com/dtolnay/proc-macro2).

## Other libraries

[aho-corasick](https://github.com/BurntSushi/aho-corasick), [anyhow](https://github.com/dtolnay/anyhow), [clap](https://github.com/clap-rs/clap), [encoding_rs](https://github.com/hsivonen/encoding_rs), [find-msvc-tools](https://github.com/rust-lang/cc-rs), [flate2](https://github.com/rust-lang/flate2-rs), [ignore](https://github.com/BurntSushi/ripgrep/tree/master/crates/ignore), [json5](https://github.com/callum-oakley/json5-rs), [percent-encoding](https://github.com/servo/rust-url), [prost](https://github.com/tokio-rs/prost), [regex](https://github.com/rust-lang/regex), [rustix](https://github.com/bytecodealliance/rustix), [serde](https://github.com/serde-rs/serde), [serde_json](https://github.com/serde-rs/json), [sha2](https://github.com/RustCrypto/hashes), [toml_edit](https://github.com/toml-rs/toml) and [unicode-ident](https://github.com/dtolnay/unicode-ident). They bring in others; `Cargo.lock` lists them all with their versions.

## Licences

Blood Anything and rust-anything are under the MIT licence. Both copyright notices are in [LICENSE-MIT](LICENSE-MIT). Each library keeps its own licence, named in its repository.

//! A Go unit is a package: a struct in `types.go` is visible to `api.go`, and a file the host
//! cannot build is not part of the package the go tool sees.

use blood_anything::process;
use std::path::PathBuf;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ra-go-structs-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_two_file_package_bridges_a_function_that_uses_the_other_files_struct() {
    let api =
        "package demo\n\nfunc Move(p Point, dx int) Point {\n    p.X += dx\n    return p\n}\n";
    let types =
        "package demo\n\ntype Point struct {\n    X int `json:\"x\"`\n    Y int `json:\"y\"`\n}\n";
    // Alone, the file cannot see Point, so the export stays in Go.
    let alone = blood_anything::lang::go::exports("api.go", api);
    assert!(alone[0].blocker.is_some(), "{:?}", alone[0].blocker);
    // With the package's other file, the port carries the struct.
    let together = blood_anything::lang::go::exports_with_sources("api.go", api, &[types]);
    let mv = together.iter().find(|f| f.name == "Move").expect("Move");
    assert_eq!(mv.blocker, None, "{:?}", mv.blocker);
    assert_eq!(mv.params[0].ts_type, "{ x: int; y: int }");
}

#[test]
fn a_defined_type_in_another_file_crosses_as_its_underlying_type() {
    let api = "package demo\n\nfunc Lookup(id ID) ID {\n    return id\n}\n";
    let types = "package demo\n\ntype ID string\n";
    // Alone, the name has no declaration and the export stays in Go.
    let alone = blood_anything::lang::go::exports("api.go", api);
    assert!(alone[0].blocker.is_some(), "{:?}", alone[0].blocker);
    // With `types.go`, the wire carries the underlying string, the wrapper keeps the name.
    let together = blood_anything::lang::go::exports_with_sources("api.go", api, &[types]);
    let lookup = together
        .iter()
        .find(|f| f.name == "Lookup")
        .expect("Lookup");
    assert_eq!(lookup.blocker, None, "{:?}", lookup.blocker);
    assert_eq!(lookup.params[0].ts_type, "string");
    assert_eq!(lookup.params[0].native_type.as_deref(), Some("ID"));
    assert_eq!(lookup.returns, "string");
}

#[test]
fn discover_skips_a_file_the_host_cannot_build() {
    let dir = scratch("discover");
    std::fs::write(dir.join("go.mod"), "module example.com/demo\n\ngo 1.22\n").unwrap();
    std::fs::write(
        dir.join("api.go"),
        "package demo\n\nfunc A() int { return 1 }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("win_windows.go"),
        "//go:build windows\n\npackage demo\n\nfunc Win() int { return 1 }\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("gen.go"),
        "//go:build ignore\n\npackage main\n\nfunc main() {}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("linux.go"),
        "package demo\n\nfunc L() int { return 1 }\n",
    )
    .unwrap();
    let os = process::output(
        std::process::Command::new("go")
            .env("GOTOOLCHAIN", "local")
            .env("GOWORK", "off")
            .args(["env", "GOOS"]),
        process::QUICK,
    )
    .ok()
    .filter(|out| out.status.success())
    .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    .or_else(|| std::env::var("GOOS").ok())
    .unwrap_or_else(|| std::env::consts::OS.to_owned());
    let ws = blood_anything::lang::go::discover(&dir).unwrap();
    let paths: Vec<&str> = ws.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"api.go"));
    assert!(
        paths.contains(&"linux.go"),
        "a plain `linux.go` name is not a build suffix: {paths:?}"
    );
    assert_eq!(
        paths.contains(&"win_windows.go"),
        os == "windows",
        "{paths:?}"
    );
    assert!(!paths.contains(&"gen.go"), "{paths:?}");
    assert_eq!(
        blood_anything::lang::go::host_applies("x.go", "//go:build linux\npackage x\n"),
        matches!(os.as_str(), "linux" | "android")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn header_constraints_only_match_real_directives() {
    use blood_anything::lang::go::host_applies;
    assert!(host_applies("x.go", "/*\n//go:build ignore\n*/\npackage p"));
    assert!(!host_applies("x.go", "//go:build\tignore\npackage p"));
    assert!(host_applies("x.go", "// +build ignore\npackage p"));
    assert!(!host_applies("x.go", "// +build ignore\n\npackage p"));
    assert!(!host_applies("x.go", "//go:build go1.999\n\npackage p"));
    assert_ne!(
        host_applies("x.go", "//go:build cgo\npackage p"),
        host_applies("x.go", "//go:build !cgo\npackage p")
    );
}

#[test]
fn named_containers_resolve_before_wire_and_effect_checks() {
    let code = r#"package p
type Base = string
type Z Base
type A []Z
type M map[string]A
type Count uint64
type Bytes []byte
type Cycle []Cycle
func Set(a A) { a[0]="x" }
func Echo(m M) M { return m }
func Read(b Bytes) int { return len(b) }
func Size(c Count) Count { return c }
func CycleSize(c Cycle) int { return len(c) }
func Put(m M) { m["x"] = nil }
func PutFlat(m map[string]string) { m["x"] = "ok" }
"#;
    let out = blood_anything::lang::go::exports("api.go", code);
    assert_eq!(out[0].params[0].ts_type, "string[]");
    assert_eq!(out[0].mutates, ["a"]);
    assert_eq!(out[1].returns, "Record<string, string[]>");
    assert_eq!(out[1].params[0].native_type.as_deref(), Some("M"));
    let put = out.iter().find(|f| f.name == "Put").unwrap();
    // Go copy-back rebuilds the whole map. Replacing even one entry
    // would detach caller-held aliases to slices at untouched keys.
    assert!(
        put.blocker
            .as_deref()
            .is_some_and(|why| why.contains("nested container")),
        "{put:?}"
    );
    assert_eq!(put.mutates, ["m"]);
    let flat = out.iter().find(|f| f.name == "PutFlat").unwrap();
    assert_eq!(flat.blocker, None, "{flat:?}");
    assert_eq!(flat.mutates, ["m"]);
    for (f, reason) in out[2..5]
        .iter()
        .zip(["base64", "unsigned", "refers to itself"])
    {
        assert!(f.blocker.as_deref().unwrap_or("").contains(reason), "{f:?}");
    }
}

#[test]
fn a_space_after_the_tag_colon_is_not_a_json_tag() {
    let src = r#"package p
type S struct { N int `json: "value"` }
func Read(s S) int {return s.N}
"#;
    assert_eq!(
        blood_anything::lang::go::struct_fields(&[src.into()], "S").unwrap()[0].2,
        "N"
    );
}

#[test]
fn invalid_constraints_cannot_be_negated_or_short_circuited_into_matches() {
    use blood_anything::lang::go::host_applies;
    let applies = |expr| host_applies("x.go", &format!("//go:build {expr}\n\npackage p"));
    assert!(applies("(gc)"));
    for expr in [
        "(gc",
        "!(ignore",
        "gc || (ignore",
        "gc ||",
        "!",
        "!!gc",
        "!()",
    ] {
        assert!(!applies(expr), "{expr}");
    }
}

#[test]
fn go_build_context_selects_architecture_and_cgo_files() {
    use blood_anything::lang::go::host_applies;
    let cgo = host_applies("x.go", "//go:build cgo\n\npackage p");
    assert_eq!(host_applies("x.go", "package p\nimport \"C\""), cgo);
    assert_eq!(host_applies("x.go", "package p\nimport (\n_ `C`\n)"), cgo);
    assert!(host_applies(
        "x.go",
        "package p\n// import \"C\"\nconst s = `import \"C\"`"
    ));
    // Compare against Go's compiled file list. Persistent GOENV settings
    // and process environment overrides can produce different feature tags.
    let dir = scratch("build-context");
    std::fs::write(dir.join("go.mod"), "module example.org/demo\n\ngo 1.20\n").unwrap();
    let sources = [
        ("base.go", "package p"),
        ("v1.go", "//go:build amd64.v1\n\npackage p"),
        ("fallback.go", "//go:build !amd64.v1\n\npackage p"),
        ("v3.go", "//go:build amd64.v3\n\npackage p"),
        ("arm.go", "//go:build arm64.v8.0\n\npackage p"),
        ("native.go", "package p\nimport \"C\""),
        ("custom.go", "//go:build integration\n\npackage p"),
        ("unicode.go", "//go:build !café\n\npackage p"),
    ];
    for (name, source) in sources {
        std::fs::write(dir.join(name), source).unwrap();
    }
    let output = process::output(
        std::process::Command::new("go")
            .env("GOTOOLCHAIN", "local")
            .env("GOWORK", "off")
            .current_dir(&dir)
            .args([
                "list",
                "-mod=mod",
                "-f",
                r#"{{join .GoFiles " "}} {{join .CgoFiles " "}}"#,
                ".",
            ]),
        process::QUICK,
    );
    let _ = std::fs::remove_dir_all(&dir);
    let Ok(output) = output else {
        return;
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let files = String::from_utf8_lossy(&output.stdout);
    for (name, source) in sources {
        assert_eq!(
            host_applies(name, source),
            files.split_whitespace().any(|f| f == name),
            "{name}, Go selected {files}"
        );
    }
}

#[test]
fn custom_codecs_in_sibling_files_block_defined_types_and_their_containers() {
    let api = "package p\ntype ID string\ntype Items []ID\ntype Plain string\nfunc Echo(x ID) ID {return x}\nfunc List(x Items) Items {return x}\nfunc Ok(x Plain) Plain {return x}";
    for method in [
        "func (x ID) MarshalJSON() ([]byte,error) {return []byte(\"123\"),nil}",
        "func (x *ID) UnmarshalJSON(b []byte) error {return nil}",
        "func (*ID) MarshalText() ([]byte,error) {return nil,nil}",
        "type Alias = ID\nfunc (x Alias) MarshalJSON() ([]byte,error) {return nil,nil}",
    ] {
        let other = format!("package p\n{method}");
        let out = blood_anything::lang::go::exports_with_sources("api.go", api, &[&other]);
        assert!(
            out[0].blocker.as_deref().unwrap_or("").contains("codec"),
            "{method}: {out:?}"
        );
        assert!(out[1].blocker.is_some(), "{out:?}");
        assert!(out[2].blocker.is_none(), "{out:?}");
    }
}

#[test]
fn escaped_json_tags_have_the_same_key_in_both_wire_encodings() {
    let src = r#"package p
type S struct { N int `json:"\x6e,omitempty"`; M int "json:\"\\u006d\"" }
func Echo(s S) S { return s }
"#;
    let out = blood_anything::lang::go::exports("s.go", src);
    assert_eq!(out[0].returns, "{ n: int; m: int }");
    let fields = blood_anything::lang::go::struct_fields(&[src.into()], "S").unwrap();
    assert_eq!(fields[0].2, "n");
    assert_eq!(fields[1].2, "m");
}

#[test]
fn signature_checks_expand_elements_and_keep_supported_flat_shapes() {
    let src = r#"package p
type Octet uint8
type Element = Octet
type Grid [][]float64
type Ratio float64
type Rates []Ratio
type Items []string
type Rows [][]int
func Bytes(x []Octet) []Octet { return x }
func Return() []Element { return nil }
func Echo(x Grid) Grid { return x }
func Nested(x [][]Ratio) [][]Ratio { return x }
func Set(a Rows) { row := a[0]; row[0] = 7; a[0] = row }
func Fixed(x [4]Octet) [4]Octet { return x }
func Flat(xs Rates) Rates { return xs }
func Update(a Items) { a[0] = "ok" }
func Read(a Rows) int { return a[0][0] }
func Direct(a Rows) { a[0][0] = 7 }
func ViaAlias(a Rows) { row := a[0]; row[0] = 7 }
"#;
    let out = blood_anything::lang::go::exports("api.go", src);
    for (f, why) in out.iter().zip([
        "base64",
        "base64",
        "float markers",
        "float markers",
        "aliases",
    ]) {
        assert!(f.blocker.as_deref().unwrap_or("").contains(why), "{f:?}");
    }
    for f in &out[5..9] {
        assert_eq!(f.blocker, None, "{f:?}");
    }
    assert_eq!(out[7].mutates, ["a"]);
    for f in &out[9..] {
        assert!(
            f.blocker.as_deref().unwrap_or("").contains("aliases"),
            "{f:?}"
        );
    }
}

#[test]
fn range_shadowing_preserves_outer_aliases_and_expires_inner_ones() {
    let src = r#"package p
type Rows [][]int
func Set(xs Rows) { row := xs[0]; for _, row := range xs { _ = row }; row[0] = 7 }
func Nested(xs Rows) { for _, row := range xs { for _, row := range xs { _ = row }; row[0]++ } }
func Other(xs Rows, ys Rows) { row := xs[0]; for _, row := range ys { row[0] = 7 }; _ = row }
func Read(xs Rows) int { row := []int{1}; for _, row := range xs { _ = row }; row[0]++; return row[0] }
"#;
    let out = blood_anything::lang::go::exports("api.go", src);
    assert_eq!(out.len(), 4);
    for (f, param) in out.iter().zip(["xs", "xs", "ys"]) {
        assert!(
            f.blocker
                .as_deref()
                .is_some_and(|why| why.contains("nested container")),
            "{f:?}"
        );
        assert_eq!(f.mutates, [param], "{f:?}");
    }
    assert_eq!(out[3].blocker, None);
    assert!(out[3].mutates.is_empty());
}

#[test]
fn method_names_alone_do_not_implement_codecs_and_aliases_cross_files() {
    use blood_anything::lang::go::{exports_with_sources, used_exported_aliases};
    let types = r#"package p
type ID = string
type Point struct { X int }
func (Point) MarshalText(prefix string) string {return prefix}
func (*Point) UnmarshalJSON(s string) error {return nil}"#;
    let api = "package p\nfunc Echo(x ID) ID {return x}\nfunc F(x Point) Point {return x}";
    let exports = exports_with_sources("api.go", api, &[types]);
    assert_eq!(exports[1].blocker, None);
    assert_eq!(
        used_exported_aliases(&[api.into(), types.into()], &["Echo".into()]),
        ["ID"]
    );
    assert_eq!(
        used_exported_aliases(&[types.into(), api.into()], &["Echo".into()]),
        ["ID"]
    );
}

#[test]
fn profile_respects_the_packages_ignore_rules() {
    use blood_anything::{lang::Lang, profile::exports_judged};
    let dir = scratch("ignored");
    let api = "package p\nfunc Echo(x ID) ID {return x}";
    std::fs::write(dir.join("api.go"), api).unwrap();
    std::fs::write(dir.join("types.go"), "package p\ntype ID string").unwrap();
    assert!(exports_judged(&dir, Lang::Go, "api.go", api)[0].1.is_none());
    std::fs::write(dir.join(".gitignore"), "types.go\n").unwrap();
    assert!(exports_judged(&dir, Lang::Go, "api.go", api)[0].1.is_some());
    let _ = std::fs::remove_dir_all(dir);
}

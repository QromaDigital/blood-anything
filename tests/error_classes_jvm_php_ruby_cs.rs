//! A port whose errors behave like the original's passes `diff --messages` in Java, PHP, Ruby,
//! C# and PowerShell: the glue raises the recorded class with exactly the recorded message, also
//! for checked exceptions, constructors that take other arguments or rewrite the message, and
//! classes the ported file declares. `record --ignore-key-order` is honoured by each driver.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use blood_anything::bridge::{self, Kind};
use blood_anything::harness;

fn project(name: &str, files: &[(&str, &str)]) -> common::Scratch {
    let root = common::Scratch::new(std::env::temp_dir().join(format!(
        "blood-anything-error-classes-{name}-{}",
        std::process::id()
    )));
    for (path, text) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    root
}

fn succeeded(output: &std::process::Output) {
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn counts(out: &Path) -> (u64, u64) {
    let report: serde_json::Value = serde_json::from_slice(&std::fs::read(out).unwrap()).unwrap();
    (
        report["passed"].as_u64().unwrap(),
        report["failed"].as_u64().unwrap(),
    )
}

/// `{"fn": "pairs"}` recorded as `{"a": 2, "b": 1}`, which every unit below returns as b, a.
const PAIRS: &str = "{\"fn\":\"pairs\",\"args\":[1],\"ok\":{\"a\":2,\"b\":1},\"post\":true}\n";

/// `force`: tree-sitter-powershell reads a constructor's `: base($m)` as a parse error.
fn bridged(root: &Path, unit: &str, kind: Option<Kind>, name: &str, force: bool) -> PathBuf {
    let dir = root.join("port");
    bridge::bridge(&bridge::Options {
        root,
        unit,
        kind,
        out: Some(dir.clone()),
        name: Some(name.to_string()),
        force,
        keep: Vec::new(),
        lang: None,
        batch: Vec::new(),
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    dir
}

/// Replaces the one `unimplemented!` stub of the port with `body` and builds it.
fn port_with(dir: &Path, body: &str) {
    let path = dir.join("src/port.rs");
    let port = common::rust_stubs(&std::fs::read_to_string(&path).unwrap());
    let start = port.find("unimplemented!(").expect(&port);
    let end = start + port[start..].find("\")").expect(&port) + 2;
    std::fs::write(&path, format!("{}{body}{}", &port[..start], &port[end..])).unwrap();
    harness::build(dir).unwrap();
}

fn record_and_diff(dir: &Path, inputs: &str) -> serde_json::Value {
    let path = dir.join("inputs.jsonl");
    std::fs::write(&path, inputs).unwrap();
    let out = common::cli()
        .arg("record")
        .arg(dir)
        .args(["--count", "0", "--messages", "--inputs"])
        .arg(&path)
        .output()
        .unwrap();
    succeeded(&out);
    let json = common::cli()
        .arg("diff")
        .arg(dir)
        .arg("--json")
        .output()
        .unwrap();
    serde_json::from_slice(&json.stdout).unwrap_or_else(|e| {
        panic!(
            "{e}: {}\n{}",
            String::from_utf8_lossy(&json.stdout),
            String::from_utf8_lossy(&json.stderr)
        )
    })
}

const JAVA_UNIT: &str = r#"import java.util.LinkedHashMap;
import java.util.Map;

public class Thrower {
    public static int check(int n) throws Exception {
        switch (n) {
            case 1: throw new com.acme.ValidationException("bad age");
            case 2: throw new java.io.IOException("disk");
            case 3: java.time.LocalDate.parse("x"); return 0;
            case 4: throw new com.acme.FieldError("age", "too old");
            case 5: throw new com.acme.NotFound(7);
            case 6: throw new IllegalStateException();
            case 7: throw new java.nio.file.NoSuchFileException("/x");
            default: return n;
        }
    }

    public static Map<String, Integer> pairs(int n) {
        Map<String, Integer> out = new LinkedHashMap<>();
        out.put("b", 1);
        out.put("a", 2);
        return out;
    }
}
"#;

/// What the generated JNI glue does with each `Err` of a faithful port: `from` for the JSON
/// dispatcher, the slot for typed calls (an `Err` without `": "` has an empty type there).
const JAVA_PORT: &str = r#"import bloodanything.BloodAnythingError;

public class Port {
    public static int check(int n) {
        switch (n) {
            case 1: throw BloodAnythingError.from("com.acme.ValidationException: bad age");
            case 2: BloodAnythingError.check(new String[] {"java.io.IOException", "disk"}); return 0;
            case 3: throw BloodAnythingError.from("DateTimeParseException: Text 'x' could not be parsed at index 0");
            case 4: throw new BloodAnythingError("com.acme.FieldError", "age: too old").real();
            case 5: throw BloodAnythingError.from("com.acme.NotFound: record 7 not found");
            case 6: BloodAnythingError.check(new String[] {"", "IllegalStateException"}); return 0;
            case 7: throw BloodAnythingError.from("NoSuchFileException: /x");
            default: return n;
        }
    }

    public static java.util.Map<String, Integer> pairs(int n) {
        java.util.Map<String, Integer> out = new java.util.LinkedHashMap<>();
        out.put("b", 1);
        out.put("a", 2);
        return out;
    }
}
"#;

#[test]
fn java_ports_raise_checked_custom_and_bare_exception_classes() {
    if !common::have("java") || !common::have("javac") {
        return;
    }
    let dir = project(
        "java",
        &[
            (
                "bloodanything/BloodAnythingDriver.java",
                blood_anything::codegen_java::DRIVER_JAVA,
            ),
            (
                "bloodanything/BloodAnythingJson.java",
                blood_anything::codegen_java::JSON_JAVA,
            ),
            (
                "bloodanything/BloodAnythingError.java",
                blood_anything::codegen_java::ERROR_JAVA,
            ),
            (
                "com/acme/ValidationException.java",
                "package com.acme;\npublic class ValidationException extends Exception { public ValidationException(String m) { super(m); } }\n",
            ),
            (
                "com/acme/FieldError.java",
                "package com.acme;\npublic class FieldError extends RuntimeException { public FieldError(String field, String m) { super(field + \": \" + m); } }\n",
            ),
            (
                "com/acme/NotFound.java",
                "package com.acme;\npublic class NotFound extends RuntimeException { public NotFound(int id) { super(\"record \" + id + \" not found\"); } }\n",
            ),
            ("Thrower.java", JAVA_UNIT),
            ("Port.java", JAVA_PORT),
            (
                "original.json",
                r#"{"check":["Thrower","check"],"pairs":["Thrower","pairs"]}"#,
            ),
            (
                "port.json",
                r#"{"check":["Port","check"],"pairs":["Port","pairs"]}"#,
            ),
            (
                "inputs.json",
                &format!(
                    "[{}]",
                    (1..=8)
                        .map(|n| format!("{{\"fn\":\"check\",\"args\":[{n}]}}"))
                        .collect::<Vec<_>>()
                        .join(",")
                ),
            ),
            ("pairs.jsonl", PAIRS),
        ],
    );
    let compiled = Command::new("javac")
        .current_dir(&*dir)
        .args([
            "-d",
            ".",
            "bloodanything/BloodAnythingDriver.java",
            "bloodanything/BloodAnythingJson.java",
            "bloodanything/BloodAnythingError.java",
            "com/acme/ValidationException.java",
            "com/acme/FieldError.java",
            "com/acme/NotFound.java",
            "Thrower.java",
            "Port.java",
        ])
        .output()
        .unwrap();
    succeeded(&compiled);
    let java = |properties: &[&str], args: &[&str]| {
        let output = Command::new("java")
            .current_dir(&*dir)
            .env_remove("BLOOD_ANYTHING_KEY_ORDER")
            .args(properties)
            .args(["-cp", ".", "bloodanything.BloodAnythingDriver"])
            .args(args)
            .output()
            .unwrap();
        succeeded(&output);
    };
    java(
        &[],
        &["record", "original.json", "inputs.json", "cases.jsonl"],
    );
    let cases = std::fs::read_to_string(dir.join("cases.jsonl")).unwrap();
    for line in [
        r#""error":"bad age","error_type":"ValidationException""#,
        r#""error":"null","error_type":"IllegalStateException""#,
        r#""error_type":"DateTimeParseException""#,
    ] {
        assert!(cases.contains(line), "{line}\n{cases}");
    }
    java(
        &["-Dblood-anything.messages=true"],
        &["diff", "port.json", "cases.jsonl", "diff.json"],
    );
    assert_eq!(
        counts(&dir.join("diff.json")),
        (8, 0),
        "{}",
        std::fs::read_to_string(dir.join("diff.json")).unwrap()
    );

    java(&[], &["diff", "port.json", "pairs.jsonl", "diff.json"]);
    assert_eq!(counts(&dir.join("diff.json")), (0, 1));
    java(
        &["-Dblood-anything.keyorder=sort"],
        &["diff", "port.json", "pairs.jsonl", "diff.json"],
    );
    assert_eq!(counts(&dir.join("diff.json")), (1, 0));
}

#[test]
fn the_java_error_lookup_knows_the_parse_and_file_packages() {
    for prefix in [
        "\"java.time.format.\"",
        "\"java.util.regex.\"",
        "\"java.text.\"",
        "\"java.nio.file.\"",
    ] {
        assert!(
            blood_anything::codegen_java::ERROR_JAVA.contains(prefix),
            "{prefix}"
        );
    }
}

fn dotnet() -> Command {
    let mut c = Command::new("dotnet");
    c.env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
        .env("DOTNET_NOLOGO", "1")
        .env("DOTNET_SKIP_FIRST_TIME_EXPERIENCE", "1");
    c
}

const CSHARP_UNIT: &str = r#"namespace Acme
{
    using global::System.Collections.Generic;

    public sealed class RecordNotFound : global::System.Exception
    {
        public RecordNotFound(int id) : base($"record {id} not found") { }
    }

    public static class Thrower
    {
        public static int Check(int n) => n switch
        {
            1 => throw new global::System.ArgumentOutOfRangeException("i", "must be positive"),
            2 => throw new global::System.ArgumentNullException("s"),
            3 => throw new global::System.ObjectDisposedException(null, "closed"),
            4 => throw new RecordNotFound(7),
            5 => throw new global::System.ArgumentException("bad", "x"),
            _ => n,
        };

        public static Dictionary<string, int> Pairs(int n) => new() { ["b"] = 1, ["a"] = 2 };
    }
}

namespace Acme.Blood
{
    using global::System.Collections.Generic;
    using global::BloodAnything.Driver;

    public static class Thrower
    {
        public static int Check(int n) => n switch
        {
            1 => throw DriverCodec.Error("System.ArgumentOutOfRangeException: must be positive (Parameter 'i')"),
            2 => throw DriverCodec.Error("System.ArgumentNullException: Value cannot be null. (Parameter 's')"),
            3 => throw DriverCodec.Error("System.ObjectDisposedException: closed"),
            4 => throw DriverCodec.Error("Acme.RecordNotFound: record 7 not found"),
            5 => throw Named(DriverCodec.Error("System.ArgumentException: bad (Parameter 'x')"), "x"),
            _ => n,
        };

        private static global::System.Exception Named(global::System.Exception e, string parameter) =>
            e is global::System.ArgumentException a && a.ParamName == parameter
                ? e
                : new global::System.InvalidOperationException("ParamName was not kept");

        public static Dictionary<string, int> Pairs(int n) => new() { ["b"] = 1, ["a"] = 2 };
    }
}
"#;

#[test]
fn csharp_ports_raise_parameter_name_and_custom_constructor_exceptions() {
    if !common::have("dotnet") {
        return;
    }
    let dir = project("csharp", &[]);
    let version = dotnet().arg("--version").output().unwrap();
    let major = String::from_utf8_lossy(&version.stdout)
        .trim()
        .split('.')
        .next()
        .unwrap()
        .to_string();
    std::fs::write(
        dir.join("Driver.cs"),
        blood_anything::codegen_csharp::driver(),
    )
    .unwrap();
    std::fs::write(dir.join("Thrower.cs"), CSHARP_UNIT).unwrap();
    std::fs::write(
        dir.join("Check.csproj"),
        format!(
            "<Project Sdk=\"Microsoft.NET.Sdk\">\n  <PropertyGroup>\n    <OutputType>Exe</OutputType>\n    \
             <TargetFramework>net{major}.0</TargetFramework>\n    <Nullable>enable</Nullable>\n    \
             <LangVersion>latest</LangVersion>\n    <AllowUnsafeBlocks>true</AllowUnsafeBlocks>\n  \
             </PropertyGroup>\n</Project>\n"
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("targets.json"),
        r#"{"check": {"original": "Acme.Thrower", "rust": "Acme.Blood.Thrower", "method": "Check"},
            "pairs": {"original": "Acme.Thrower", "rust": "Acme.Blood.Thrower", "method": "Pairs"}}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("inputs.json"),
        format!(
            "[{}]",
            (1..=6)
                .map(|n| format!("{{\"fn\":\"check\",\"args\":[{n}]}}"))
                .collect::<Vec<_>>()
                .join(",")
        ),
    )
    .unwrap();
    std::fs::write(dir.join("pairs.jsonl"), PAIRS).unwrap();
    let built = dotnet()
        .current_dir(&*dir)
        .args(["build", "Check.csproj", "-o", "bin", "--nologo", "-v", "q"])
        .output()
        .unwrap();
    succeeded(&built);
    let run = |env: &[(&str, &str)], args: &[&str]| {
        let mut c = dotnet();
        c.current_dir(&*dir)
            .env_remove("BLOOD_ANYTHING_MESSAGES")
            .env_remove("BLOOD_ANYTHING_KEY_ORDER")
            .envs(env.iter().copied())
            .arg(dir.join("bin").join("Check.dll"))
            .args(args);
        succeeded(&c.output().unwrap());
    };
    run(
        &[],
        &["record", "targets.json", "inputs.json", "cases.jsonl", "0"],
    );
    run(
        &[("BLOOD_ANYTHING_MESSAGES", "1")],
        &[
            "diff",
            "targets.json",
            "cases.jsonl",
            "diff.json",
            "0",
            "rust",
        ],
    );
    assert_eq!(
        counts(&dir.join("diff.json")),
        (6, 0),
        "{}",
        std::fs::read_to_string(dir.join("diff.json")).unwrap()
    );

    let diff_pairs = |env: &[(&str, &str)]| {
        run(
            env,
            &[
                "diff",
                "targets.json",
                "pairs.jsonl",
                "diff.json",
                "0",
                "rust",
            ],
        );
        counts(&dir.join("diff.json"))
    };
    assert_eq!(diff_pairs(&[]), (0, 1));
    assert_eq!(diff_pairs(&[("BLOOD_ANYTHING_KEY_ORDER", "sort")]), (1, 0));
}

const PHP_UNIT: &str = r#"<?php
namespace Acme;

use Vendor\Lib\VendorError;

class ValidationException extends \InvalidArgumentException {}

class NotFound extends \RuntimeException
{
    public function __construct(int $id)
    {
        parent::__construct("record $id not found");
    }
}

function check_age(int $age): int
{
    if ($age < 0) {
        throw new ValidationException("age must not be negative");
    }
    if ($age === 7) {
        throw new NotFound(7);
    }
    if ($age === 13) {
        throw new VendorError("unlucky", vendor_code());
    }
    if ($age > 150) {
        throw new \RangeException("age too large");
    }
    return $age * 2;
}
"#;

/// Composer's loader in miniature: `files` it requires once by id, then an autoloader.
const PHP_AUTOLOAD: &str = r#"<?php
foreach ((require __DIR__ . '/composer/autoload_files.php') as $id => $file) {
    if (empty($GLOBALS['__composer_autoload_files'][$id])) {
        $GLOBALS['__composer_autoload_files'][$id] = true;
        require $file;
    }
}
spl_autoload_register(static function (string $class): void {
    $file = __DIR__ . '/acme/lib/src/' . substr($class, strlen('Vendor\\Lib\\')) . '.php';
    if (str_starts_with($class, 'Vendor\\Lib\\') && is_file($file)) {
        require $file;
    }
});
"#;

#[test]
fn php_ports_raise_classes_of_the_ported_file_and_of_vendor() {
    if !common::have("php") {
        return;
    }
    let root = project(
        "php",
        &[
            (
                "composer.json",
                r#"{"name":"acme/v","autoload":{"psr-4":{"Acme\\":"src/"},"files":["src/validate.php"]}}"#,
            ),
            ("src/validate.php", PHP_UNIT),
            ("vendor/autoload.php", PHP_AUTOLOAD),
            (
                "vendor/composer/autoload_files.php",
                "<?php\nreturn [\n    'a1' => __DIR__ . '/../../src/validate.php',\n    'b2' => __DIR__ . '/../acme/lib/helpers.php',\n];\n",
            ),
            (
                "vendor/acme/lib/helpers.php",
                "<?php\nfunction vendor_code(): int { return 13; }\n",
            ),
            (
                "vendor/acme/lib/src/VendorError.php",
                "<?php\nnamespace Vendor\\Lib;\nclass VendorError extends \\Exception\n{\n    public function __construct(string $m, int $code)\n    {\n        parent::__construct($m, $code);\n    }\n}\n",
            ),
        ],
    );
    let dir = bridged(
        &root,
        "src/validate.php",
        None,
        "validate-classes-blood",
        false,
    );
    let wrapper = std::fs::read_to_string(dir.join("php/validate_classes_blood.php")).unwrap();
    assert!(
        wrapper
            .contains("namespace Acme {\nuse Vendor\\Lib\\VendorError;\nclass ValidationException"),
        "{wrapper}"
    );
    port_with(
        &dir,
        "if age < 0 { return Err(\"Acme\\\\ValidationException: age must not be negative\".into()); }\n    \
         if age == 7 { return Err(\"Acme\\\\NotFound: record 7 not found\".into()); }\n    \
         if age == 13 { return Err(\"Vendor\\\\Lib\\\\VendorError: unlucky\".into()); }\n    \
         if age > 150 { return Err(\"RangeException: age too large\".into()); }\n    \
         Ok(age * 2)",
    );
    let report = record_and_diff(
        &dir,
        "{\"fn\": \"check_age\", \"args\": [-1]}\n{\"fn\": \"check_age\", \"args\": [7]}\n\
         {\"fn\": \"check_age\", \"args\": [13]}\n{\"fn\": \"check_age\", \"args\": [200]}\n\
         {\"fn\": \"check_age\", \"args\": [5]}\n",
    );
    assert_eq!(
        (report["passed"].as_u64(), report["failed"].as_u64()),
        (Some(5), Some(0)),
        "{report:#}"
    );
    assert_eq!(report["comparison"]["messages"], true, "{report:#}");
}

#[test]
fn the_php_driver_ignores_key_order_when_asked() {
    if !common::have("php") {
        return;
    }
    let dir = project(
        "php-keys",
        &[
            (
                "unit.php",
                "<?php\nfunction pairs($n) { return ['b' => 1, 'a' => 2]; }\n",
            ),
            ("targets.json", r#"{"pairs": "pairs"}"#),
            ("cases.jsonl", PAIRS),
        ],
    );
    std::fs::write(
        dir.join("driver.php"),
        blood_anything::codegen_php::driver(),
    )
    .unwrap();
    let run = |sort: bool| {
        let mut c = Command::new("php");
        c.env_remove("BLOOD_ANYTHING_KEY_ORDER");
        if sort {
            c.env("BLOOD_ANYTHING_KEY_ORDER", "sort");
        }
        c.arg(dir.join("driver.php"))
            .arg("diff")
            .arg(dir.join("targets.json"))
            .arg(dir.join("cases.jsonl"))
            .arg(dir.join("diff.json"))
            .arg("0")
            .arg(dir.join("unit.php"));
        succeeded(&c.output().unwrap());
        counts(&dir.join("diff.json"))
    };
    assert_eq!(run(false), (0, 1));
    assert_eq!(run(true), (1, 0));
}

fn have_pwsh_74() -> bool {
    common::have_with(
        "pwsh",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "exit [int]($PSVersionTable.PSVersion -lt [version]'7.4')",
        ],
        "7.4 or newer was not found",
    )
}

#[test]
fn powershell_ports_raise_classes_the_script_defines_and_parameter_names() {
    if !have_pwsh_74() {
        return;
    }
    let root = project(
        "pwsh",
        &[(
            "Tools.ps1",
            "class ValidationError : System.ArgumentException {\n    ValidationError([string]$m) : base($m) {}\n}\n\n\
             function Test-Age {\n    param([int]$Age)\n    \
             if ($Age -lt 0) { throw [ValidationError]::new('age must not be negative') }\n    \
             if ($Age -gt 150) { throw [System.ArgumentOutOfRangeException]::new('Age', 'age too large') }\n    \
             $Age * 2\n}\n",
        )],
    );
    let dir = bridged(&root, "Tools.ps1", None, "tools-classes-blood", true);
    port_with(
        &dir,
        "if age < 0 { return Err(\"ValidationError: age must not be negative\".into()); }\n    \
         if age > 150 { return Err(\"System.ArgumentOutOfRangeException: age too large (Parameter 'Age')\".into()); }\n    \
         Ok((age * 2).into())",
    );
    let report = record_and_diff(
        &dir,
        "{\"fn\": \"Test-Age\", \"args\": [-1]}\n{\"fn\": \"Test-Age\", \"args\": [200]}\n\
         {\"fn\": \"Test-Age\", \"args\": [5]}\n",
    );
    assert_eq!(
        (report["passed"].as_u64(), report["failed"].as_u64()),
        (Some(3), Some(0)),
        "{report:#}"
    );
    let cases = std::fs::read_to_string(dir.join("cases.jsonl")).unwrap();
    assert!(
        cases.contains(r#""error":"age too large (Parameter 'Age')","error_type":"System.ArgumentOutOfRangeException""#),
        "{cases}"
    );
}

#[test]
fn the_powershell_driver_ignores_key_order_when_asked() {
    if !have_pwsh_74() {
        return;
    }
    let dir = project(
        "pwsh-keys",
        &[
            (
                "Tools.ps1",
                "function pairs { param([int]$n) [ordered]@{ b = 1; a = 2 } }\n",
            ),
            ("targets.json", r#"{"pairs": {"params": ["n"]}}"#),
            ("cases.jsonl", PAIRS),
        ],
    );
    std::fs::write(
        dir.join("driver.ps1"),
        blood_anything::codegen_powershell::driver(),
    )
    .unwrap();
    let run = |sort: bool| {
        let mut c = Command::new("pwsh");
        c.env_remove("BLOOD_ANYTHING_KEY_ORDER");
        if sort {
            c.env("BLOOD_ANYTHING_KEY_ORDER", "sort");
        }
        c.args(["-NoProfile", "-NonInteractive", "-File"])
            .arg(dir.join("driver.ps1"))
            .arg("diff")
            .arg(dir.join("targets.json"))
            .arg(dir.join("cases.jsonl"))
            .arg(dir.join("diff.json"))
            .arg("0")
            .arg(dir.join("Tools.ps1"));
        succeeded(&c.output().unwrap());
        counts(&dir.join("diff.json"))
    };
    assert_eq!(run(false), (0, 1));
    assert_eq!(run(true), (1, 0));
}

#[test]
fn the_ruby_driver_ignores_key_order_when_asked() {
    if !common::have("ruby") {
        return;
    }
    let dir = project(
        "ruby-keys",
        &[
            (
                "thrower.rb",
                "module Thrower\n  def self.pairs(*_args)\n    { \"b\" => 1, \"a\" => 2 }\n  end\nend\n",
            ),
            ("targets.json", r#"{"pairs":["Thrower","pairs"]}"#),
            ("cases.jsonl", PAIRS),
        ],
    );
    let run = |sort: bool| {
        let mut c = Command::new("ruby");
        c.env_remove("BLOOD_ANYTHING_KEY_ORDER");
        if sort {
            c.env("BLOOD_ANYTHING_KEY_ORDER", "sort");
        }
        c.arg("-e")
            .arg(blood_anything::codegen_ruby::driver())
            .arg("diff")
            .arg(dir.join("targets.json"))
            .arg(dir.join("cases.jsonl"))
            .arg(dir.join("diff.json"))
            .arg("0")
            .arg(dir.join("thrower.rb"));
        succeeded(&c.output().unwrap());
        counts(&dir.join("diff.json"))
    };
    assert_eq!(run(false), (0, 1));
    assert_eq!(run(true), (1, 0));
}

#[test]
fn ruby_ports_raise_classes_whose_initialize_takes_other_arguments() {
    if !common::have_ruby_3() {
        return;
    }
    let root = project(
        "ruby",
        &[(
            "lib/guard.rb",
            "module Guard\n  class NotFound < StandardError\n    def initialize(id)\n      super(\"record #{id} not found\")\n    end\n  end\n\n  \
             class Pair < StandardError\n    def initialize(a, b)\n      super(\"#{a}/#{b}\")\n    end\n  end\n\n  \
             module_function\n\n  # @param n [Integer]\n  # @return [Integer]\n  def check(n)\n    \
             raise NotFound.new(n) if n == 7\n    raise Pair.new(\"x\", n) if n == 8\n\n    n * 2\n  end\nend\n",
        )],
    );
    let dir = bridged(&root, "lib/guard.rb", None, "guard-classes-blood", false);
    port_with(
        &dir,
        "if n == 7 { return Err(\"Guard::NotFound: record 7 not found\".into()); }\n    \
         if n == 8 { return Err(\"Guard::Pair: x/8\".into()); }\n    \
         Ok(n * 2)",
    );
    let report = record_and_diff(
        &dir,
        "{\"fn\": \"check\", \"args\": [7]}\n{\"fn\": \"check\", \"args\": [8]}\n\
         {\"fn\": \"check\", \"args\": [2]}\n",
    );
    assert_eq!(
        (report["passed"].as_u64(), report["failed"].as_u64()),
        (Some(3), Some(0)),
        "{report:#}"
    );
}

/// The recorder names unit exceptions by their dotted path. Canonical bare
/// names must keep selecting builtins even if the module shadows that name.
#[test]
fn python_ports_raise_the_units_own_exception_class() {
    let Some(python) = common::python() else {
        return;
    };
    let root = project(
        "py-own-error",
        &[
            (
                "pyproject.toml",
                "[project]\nname = \"parse\"\nversion = \"0.1.0\"\n",
            ),
            (
                "parse/__init__.py",
                r##"import builtins
__all__ = ["parse"]
class ParseError(ValueError):
    pass
class TypeError(Exception):
    pass
class RuntimeError:
    pass

def parse(s: str) -> int:
    if s == "n":
        raise builtins.RuntimeError(2)
    if s == "}":
        raise ParseError("unexpected }")
    if s == "!":
        raise TypeError("own type")
    if s == "?":
        raise builtins.TypeError("builtin")
    if s == "#":
        raise builtins.TypeError("builtin", 3)
    return len(s)
"##,
            ),
        ],
    );
    let dir = bridged(&root, "parse/", None, "parse-own-error-blood", false);
    port_with(
        &dir,
        r##"match s.as_str() {
            "n" => Err(serde_json::json!({"$error": {"type": "RuntimeError", "message": "2", "args": [2]}}).to_string()),
            "}" => Err("parse.ParseError: unexpected }".into()),
            "!" => Err("parse.TypeError: own type".into()),
            "?" => Err("TypeError: builtin".into()),
            "#" => Err(serde_json::json!({"$error": {"type": "TypeError", "message": "builtin", "args": ["builtin", 3]}}).to_string()),
            _ => Ok(s.chars().count() as i64),
        }"##,
    );
    let report = record_and_diff(
        &dir,
        r##"{"fn":"parse","args":["}"]}
{"fn":"parse","args":["!"]}
{"fn":"parse","args":["?"]}
{"fn":"parse","args":["#"]}
{"fn":"parse","args":["n"]}
{"fn":"parse","args":["ab"]}
"##,
    );
    assert_eq!(
        (report["passed"].as_u64(), report["failed"].as_u64()),
        (Some(6), Some(0)),
        "{report:#}"
    );
    let script = r##"
import sys
sys.path[:0] = sys.argv[1:]
import parse_own_error_blood as m, parse
for arg, cls in [("}", parse.ParseError), ("!", parse.TypeError), ("?", TypeError), ("#", TypeError), ("n", RuntimeError)]:
    try:
        m.parse(arg)
    except BaseException as error:
        assert type(error) is cls, error
        if arg == "n":
            assert error.args == (2,) and type(error.args[0]) is int
    else:
        assert False, arg
"##;
    let out = Command::new(python)
        .arg("-c")
        .arg(script)
        .arg(dir.join("python"))
        .arg(&root.0)
        .output()
        .unwrap();
    succeeded(&out);
}

/// A Python exception's constructor arguments are part of the contract. `ValueError("negative", -2)`
/// keeps `args == ("negative", -2)`: the recorder writes them next to the message, the wrapper
/// calls the class with them, and a port that raises one string instead is not exact.
#[test]
fn python_ports_keep_exception_constructor_arguments() {
    let Some(python) = common::python() else {
        return;
    };
    let files = [
        (
            "pyproject.toml",
            "[project]\nname = \"pick\"\nversion = \"0.1.0\"\n",
        ),
        (
            "pick/__init__.py",
            r#"def pick(n: int) -> str:
    if n == -3:
        raise TypeError("bad")
    if n == -4:
        raise TypeError("bad", n)
    if n < 0:
        raise ValueError("negative", n)
    return str(n)
"#,
        ),
    ];
    let good = project("py-error-args-good", &files);
    let dir = good.join("port");
    bridge::bridge(&bridge::Options {
        root: &good,
        unit: "pick/",
        kind: None,
        out: Some(dir.clone()),
        name: Some("pick-error-args-blood".into()),
        force: false,
        keep: Vec::new(),
        lang: None,
        batch: vec!["pick:n".into()],
        as_json: Vec::new(),
        allocator: Default::default(),
    })
    .unwrap();
    let path = dir.join("src/port.rs");
    let mut code = std::fs::read_to_string(&path).unwrap();
    code.push_str(
        r#"
pub struct PickIndex(Vec<i64>);
impl PickIndex {
    pub fn new(items: Vec<i64>) -> Self { Self(items) }
    pub fn run(&self) -> Result<Vec<String>, String> {
        if self.0 == [-4] {
            return Err(serde_json::json!({"$error":{"type":"TypeError","message":{},"args":["bad",-4]}}).to_string());
        }
        if self.0 == [4] {
            return Err(serde_json::json!({"$error":{"type":"ValueError","message":"bad","args":["bad",4]}}).to_string());
        }
        self.0.iter().copied().map(pick).collect()
    }
}
"#,
    );
    std::fs::write(path, code).unwrap();
    bridge::refresh(&dir).unwrap();
    port_with(
        &dir,
        r#"if n == -3 {return Err(serde_json::json!({"$error":{"type":"TypeError","message":"bad","args":["bad"]}}).to_string());}
    if n == -4 {return Err(serde_json::json!({"$error":{"type":"TypeError","message":"bad","args":["bad",n]}}).to_string());}
    if n < 0 {return Err(serde_json::json!({"$error":{"type":"ValueError","message":"negative","args":["negative",n]}}).to_string());}
    Ok(n.to_string())"#,
    );
    let input = "{\"fn\": \"pick\", \"args\": [-2]}\n{\"fn\": \"pick\", \"args\": [2]}\n";
    let report = record_and_diff(&dir, input);
    assert_eq!(report["batches"][0]["passed"], 2, "{report:#}");
    assert_eq!(report["batches"][0]["failed"], 0, "{report:#}");
    assert_eq!(
        (report["passed"].as_u64(), report["failed"].as_u64()),
        (Some(2), Some(0)),
        "{report:#}"
    );
    let cases = std::fs::read_to_string(dir.join("cases.jsonl")).unwrap();
    let case = cases
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .find(|case| case["args"] == serde_json::json!([-2]))
        .expect(&cases);
    assert_eq!(
        case["error"]["$error"]["args"],
        serde_json::json!(["negative", -2]),
        "{cases}"
    );
    // The raised exception carries the two arguments, not one string.
    let script = format!(
        "import sys\nsys.path[:0] = [{:?}, {:?}]\nimport pick_error_args_blood as m\n\
         try:\n    m.pick(-2)\nexcept BaseException as error:\n    print(repr(error.args))\n",
        dir.join("python"),
        good.0
    );
    let out = Command::new(python).arg("-c").arg(script).output().unwrap();
    succeeded(&out);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "('negative', -2)"
    );

    // Without --messages the batch still has to raise the correct class.
    // A malformed message marker on -4 changes the class to ValueError.
    // -3 produces a text recording from a valid structured port payload.
    // Exactly the reviewed structured error is permitted for 4.
    let inputs = dir.join("inputs.jsonl");
    std::fs::write(
        &inputs,
        r#"{"fn":"pick","args":[-3]}
{"fn":"pick","args":[-4]}
{"fn":"pick","args":[4]}
"#,
    )
    .unwrap();
    succeeded(
        &common::cli()
            .arg("record")
            .arg(&dir)
            .args(["--count", "0", "--inputs"])
            .arg(&inputs)
            .output()
            .unwrap(),
    );
    std::fs::write(dir.join("known-diffs.jsonl"), r#"{"fn":"pick","args":[4],"actual":{"error":{"$error":{"type":"ValueError","message":"('bad', 4)","args":["bad",4]}}},"reason":"reviewed fixture"}"#).unwrap();
    let diff = harness::diff(&harness::DiffOptions {
        crate_dir: &dir,
        module: None,
        node_args: &[],
        ignore_key_order: false,
        float_tolerance: None,
    })
    .unwrap();
    assert_eq!(diff.failed, 0, "{diff:?}");
    let batch = &diff.batches[0];
    assert_eq!((batch.passed, batch.failed), (2, 1), "{batch:?}");
    assert_eq!(batch.mismatches[0]["item"], "-4", "{batch:?}");
    assert_eq!(batch.used_known_diffs, [0]);

    // Simulate an older wrapper without the replay helper. A missing binding
    // is a setup error, even when a recorded exception is plain text.
    let wrapper = dir.join("python/pick_error_args_blood/__init__.py");
    let source = std::fs::read_to_string(&wrapper).unwrap();
    std::fs::write(
        wrapper,
        format!("{source}\nfrom . import _native\ndel _native._replay_error\n"),
    )
    .unwrap();
    let reports = blood_anything::batch_check::run_or_report(&dir, None, false);
    let failed = &reports[0];
    assert_eq!(failed.failed, 0, "{failed:?}");
    assert!(failed.mismatches.is_empty(), "{failed:?}");
    let detail = failed.error.as_deref().unwrap();
    assert!(
        detail.contains("refresh") && detail.contains("rebuild"),
        "{detail}"
    );

    // A port that returns one string is not exact: the arguments differ.
    let bad = project("py-error-args-bad", &files);
    let dir = bridged(&bad, "pick/", None, "pick-error-drops-blood", false);
    port_with(
        &dir,
        "if n < 0 {\n        return Err(\"ValueError: negative\".into());\n    }\n    Ok(n.to_string())",
    );
    let report = record_and_diff(&dir, input);
    assert_eq!(
        (report["passed"].as_u64(), report["failed"].as_u64()),
        (Some(1), Some(1)),
        "{report:#}"
    );
}

#[test]
fn python_submodule_errors_round_trip_markers_and_imported_key_error() {
    let Some(python) = common::python() else {
        return;
    };
    let root = project(
        "py-submodule-errors",
        &[
            (
                "pyproject.toml",
                "[project]\nname = \"parser\"\nversion = \"0.1.0\"\n",
            ),
            ("pkg/__init__.py", ""),
            (
                "pkg/parser.py",
                r#"from builtins import KeyError
import datetime, decimal, fractions, uuid

class ParseError(ValueError):
    pass

class FrozenError(OSError):
    def __setattr__(self, name, value):
        raise AttributeError("read-only")

class PathError(FrozenError):
    @property
    def filename(self):
        return self.path

    @filename.setter
    def filename(self, value):
        object.__setattr__(self, "path", value)

class RewrittenError(Exception):
    def __init__(self, n):
        super().__init__("bad", n)

class Bad(Exception):
    def __init__(self, x):
        self.x = x
        super().__init__(x, 42)
    def __str__(self):
        return self.x

def parse(n: int) -> int:
    if n == 5:
        raise Bad("problem")
    if n == 6:
        raise FileNotFoundError(2, "missing", "file.txt")
    if n == 1:
        raise KeyError("x")
    if n == 3:
        raise RewrittenError(n)
    if n == 4:
        raise ValueError("bad", datetime.date(2020, 1, 1), datetime.time(1, 2),
                         datetime.datetime(2020, 1, 1, 3, 4), datetime.timedelta(1, 2, 3),
                         decimal.Decimal("1.250"), fractions.Fraction(1, 3), 1+2j, range(1, 6, 2),
                         uuid.UUID(int=0), {"$date": "2020-01-01"})
    raise ParseError("bad", {"x"}, {"$set": ["x"]}, "\ud800", "\ud800\udc00")
"#,
            ),
        ],
    );
    let dir = bridged(&root, "pkg/", None, "pkg-errors-blood", false);
    port_with(
        &dir,
        r#"if n == 1 {return Err("KeyError: 'x'".into());}
    if n == 5 {return Err(serde_json::json!({"$error":{"type":"pkg.parser.Bad","message":"problem","args":["problem",42]}}).to_string());}
    if n == 6 {return Err(serde_json::json!({"$error":{"type":"FileNotFoundError","message":"missing","args":[2,"missing"],"filename":"file.txt"}}).to_string());}
    if n == 3 {return Err(serde_json::json!({"$error":{"type":"pkg.parser.RewrittenError","message":"bad","args":["bad", n]}}).to_string());}
    if n == 4 {return Err(serde_json::json!({"$error":{"type":"ValueError","message":"bad","args":[
       "bad",{"$date":"2020-01-01"},{"$time":"01:02:00"},{"$datetime":"2020-01-01T03:04:00"},
       {"$timedelta":[1,2,3]},{"$decimal":"1.250"},{"$fraction":["1","3"]},{"$complex":[{"$float":"1.0"},{"$float":"2.0"}]},
       {"$range":["1","6","2"]},{"$uuid":"00000000-0000-0000-0000-000000000000"},{"$object":{"$date":"2020-01-01"}}]}}).to_string());}
    Err(serde_json::json!({"$error":{"type":"pkg.parser.ParseError","message":"bad","args":[
      "bad",{"$set":["x"]},{"$object":{"$set":["x"]}},{"$utf16":[55296]},{"$codepoints":[55296,56320]}]}}).to_string())"#,
    );
    let report = record_and_diff(
        &dir,
        "{\"fn\":\"parse\",\"args\":[1]}\n{\"fn\":\"parse\",\"args\":[2]}\n{\"fn\":\"parse\",\"args\":[3]}\n{\"fn\":\"parse\",\"args\":[4]}\n{\"fn\":\"parse\",\"args\":[5]}\n{\"fn\":\"parse\",\"args\":[6]}\n",
    );
    assert_eq!(report["passed"], 6, "{report:#}");
    let script = r#"
import sys, pickle
sys.path[:0] = sys.argv[1:]
import pkg_errors_blood as m
from pkg.parser import ParseError, Bad, FrozenError, PathError
import json
from pkg_errors_blood import _native
frozen = _native._replay_error(json.dumps({"$error": {"type": "pkg.parser.FrozenError",
    "message": "missing", "args": [2, "missing"], "filename": "first", "filename2": "second",
    "winerror": 5}}))
assert type(frozen) is FrozenError
assert (frozen.filename, frozen.filename2, frozen.winerror) == ("first", "second", 5)
path = _native._replay_error(json.dumps({"$error": {"type": "pkg.parser.PathError",
    "message": "missing", "args": [2, "missing"], "filename": "first"}}))
assert type(path) is PathError
assert path.filename == path.path == "first"
assert str(path) == str(PathError(2, "missing"))
try:
    m.parse(2)
except ParseError as e:
    assert e.args == ('bad', {'x'}, {'$set':['x']}, '\ud800','\ud800\udc00')
else:
    assert False
try:
    m.parse(5)
except Bad as e:
    for err in (e, pickle.loads(pickle.dumps(e))):
        assert isinstance(err, Bad) and str(err) == 'problem' and err.args == ('problem', 42)
else:
    assert False
try:
    m.parse(6)
except FileNotFoundError as e:
    assert type(e) is FileNotFoundError and e.filename == 'file.txt'
else:
    assert False
"#;
    succeeded(
        &Command::new(python)
            .arg("-c")
            .arg(script)
            .arg(dir.join("python"))
            .arg(&root.0)
            .output()
            .unwrap(),
    );
}

#[test]
fn php_diff_stops_a_port_that_never_returns_on_a_case() {
    if !common::have("php") {
        return;
    }
    let root = project(
        "php-diff-timeout",
        &[(
            "unit.php",
            "<?php\nfunction spin(int $n): int { return $n; }\n",
        )],
    );
    let dir = bridged(&root, "unit.php", None, "php-diff-timeout-blood", false);
    port_with(&dir, "loop { std::hint::spin_loop(); }");

    let inputs = dir.join("inputs.jsonl");
    std::fs::write(&inputs, "{\"fn\":\"spin\",\"args\":[1]}\n").unwrap();
    let recorded = common::cli()
        .arg("record")
        .arg(&dir)
        .args(["--count", "0", "--inputs"])
        .arg(&inputs)
        .output()
        .unwrap();
    succeeded(&recorded);

    let diff = blood_anything::process::output(
        common::cli()
            .arg("diff")
            .arg(&dir)
            .env("BLOOD_ANYTHING_CASE_TIMEOUT", "1"),
        std::time::Duration::from_secs(60),
    )
    .expect("PHP diff did not complete under the test's outer deadline");
    let message = format!(
        "{}\n{}",
        String::from_utf8_lossy(&diff.stdout),
        String::from_utf8_lossy(&diff.stderr)
    );
    let _ = std::fs::remove_dir_all(&root);

    assert!(!diff.status.success(), "diff unexpectedly passed");
    assert!(
        message.contains("case 1 of cases.jsonl") && message.contains("spin"),
        "timeout did not identify the stuck PHP case:\n{message}"
    );
    assert!(
        message.contains("BLOOD_ANYTHING_CASE_TIMEOUT"),
        "timeout did not explain how to change the limit:\n{message}"
    );
}

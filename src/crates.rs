//! The libraries each source language imports and the Rust crates that replace them, from the
//! data table `crates.toml`: adding a mapping is a few lines there, not code.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use crate::ts::deps::{CrateMatch, Fit};

const TABLE: &str = include_str!("crates.toml");

struct Entry {
    names: Vec<String>,
    prefixes: Vec<String>,
    crates: String,
    fit: Fit,
    note: String,
    tooling: bool,
}

fn table() -> &'static BTreeMap<String, Vec<Entry>> {
    static PARSED: OnceLock<BTreeMap<String, Vec<Entry>>> = OnceLock::new();
    PARSED.get_or_init(|| parse(TABLE).expect("src/crates.toml is embedded and must parse"))
}

fn parse(text: &str) -> Result<BTreeMap<String, Vec<Entry>>, String> {
    let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("crates.toml: {e}"))?;
    let mut out = BTreeMap::new();
    for (lang, item) in doc.iter() {
        let tables = item
            .as_array_of_tables()
            .ok_or_else(|| format!("crates.toml: `{lang}` must be a list of [[{lang}]] entries"))?;
        let mut entries = Vec::new();
        for (index, t) in tables.iter().enumerate() {
            let entry = index + 1;
            let field_error = |field: &str, expected: &str| {
                format!("crates.toml: [[{lang}]] entry {entry}: `{field}` must be {expected}")
            };
            let strings = |key: &str| -> Result<Vec<String>, String> {
                let Some(value) = t.get(key) else {
                    return Ok(Vec::new());
                };
                let array = value
                    .as_array()
                    .ok_or_else(|| field_error(key, "an array of strings"))?;
                array
                    .iter()
                    .map(|value| {
                        value
                            .as_str()
                            .map(String::from)
                            .ok_or_else(|| field_error(key, "an array of strings"))
                    })
                    .collect()
            };
            let required_text = |key: &str| -> Result<&str, String> {
                t.get(key)
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| field_error(key, "a string"))
            };
            let optional_text = |key: &str| -> Result<&str, String> {
                t.get(key).map_or(Ok(""), |value| {
                    value.as_str().ok_or_else(|| field_error(key, "a string"))
                })
            };
            let fit = match required_text("fit")? {
                "good" => Fit::Good,
                "partial" => Fit::Partial,
                "none" => Fit::None,
                other => {
                    return Err(format!(
                        "{}; got `{other}`",
                        field_error("fit", "`good`, `partial`, or `none`")
                    ));
                }
            };
            entries.push(Entry {
                names: strings("names")?,
                prefixes: strings("prefixes")?,
                crates: required_text("crates")?.to_string(),
                fit,
                note: optional_text("note")?.to_string(),
                tooling: t.get("tooling").map_or(Ok(false), |value| {
                    value
                        .as_bool()
                        .ok_or_else(|| field_error("tooling", "a boolean"))
                })?,
            });
        }
        out.insert(lang.to_string(), entries);
    }
    Ok(out)
}

/// The first entry for `lang` whose names hold `name` or whose prefixes start it.
pub fn find(lang: &str, name: &str) -> Option<CrateMatch> {
    table()
        .get(lang)?
        .iter()
        .enumerate()
        .find(|(_, e)| {
            e.names.iter().any(|n| n == name)
                || e.prefixes.iter().any(|p| name.starts_with(p.as_str()))
        })
        .map(|(row, e)| CrateMatch {
            crates: &e.crates,
            fit: e.fit,
            note: &e.note,
            row,
            tooling: e.tooling,
        })
}

/// The longest configured prefix of `lang` that starts `name`, if any. A prefix ending in `.`
/// covers a whole namespace (`androidx.`), not one module, so it is never returned.
pub fn longest_prefix(lang: &str, name: &str) -> Option<&'static str> {
    table()
        .get(lang)?
        .iter()
        .flat_map(|e| e.prefixes.iter().map(String::as_str))
        .filter(|p| !p.ends_with('.') && name.starts_with(p))
        .max_by_key(|p| p.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_field_error(text: &str, lang: &str, entry: usize, field: &str) {
        let error = parse(text).err().expect("malformed table must fail");
        let context = format!("crates.toml: [[{lang}]] entry {entry}: `{field}`");
        assert!(
            error.contains(&context),
            "{error:?} does not contain {context:?}"
        );
    }

    /// A row that says "a maintained crate does the same job" must not hedge in its own note, and
    /// no row may name a crate that is deprecated.
    #[test]
    fn a_good_fit_does_not_hedge_and_no_row_names_a_deprecated_crate() {
        for (lang, entries) in table() {
            for e in entries {
                let note = e.note.to_ascii_lowercase();
                if e.fit == Fit::Good {
                    assert!(
                        !note.starts_with("check"),
                        "{lang}: {:?} is `good` but its note hedges: {}",
                        e.names,
                        e.note
                    );
                }
                assert!(
                    !e.crates.split(',').any(|c| c.trim() == "serde_yaml"),
                    "{lang}: {:?} names serde_yaml, which is deprecated: use serde_yaml_ng",
                    e.names
                );
            }
        }
    }

    #[test]
    fn the_table_parses_and_every_entry_names_something() {
        let parsed = parse(TABLE).unwrap();
        assert_eq!(parsed.len(), 10);
        for (lang, entries) in &parsed {
            for e in entries {
                assert!(
                    !e.names.is_empty() || !e.prefixes.is_empty(),
                    "{lang}: {}",
                    e.crates
                );
                assert!(
                    !e.crates.is_empty() || e.fit == Fit::None,
                    "{lang}: {:?}",
                    e.names
                );
            }
        }
    }

    #[test]
    fn rejects_non_string_names() {
        assert_field_error(
            "[[test_lang]]\nnames = [\"valid\", 1]\ncrates = \"crate\"\nfit = \"good\"\n",
            "test_lang",
            1,
            "names",
        );
    }

    #[test]
    fn rejects_non_string_prefixes() {
        assert_field_error(
            "[[test_lang]]\nprefixes = [\"valid.\", false]\ncrates = \"crate\"\nfit = \"good\"\n",
            "test_lang",
            1,
            "prefixes",
        );
    }

    #[test]
    fn rejects_missing_crates() {
        assert_field_error(
            "[[test_lang]]\nnames = [\"name\"]\nfit = \"good\"\n",
            "test_lang",
            1,
            "crates",
        );
    }

    #[test]
    fn rejects_non_string_crates() {
        assert_field_error(
            "[[test_lang]]\nnames = [\"name\"]\ncrates = 1\nfit = \"good\"\n",
            "test_lang",
            1,
            "crates",
        );
    }

    #[test]
    fn rejects_non_boolean_tooling() {
        assert_field_error(
            "[[test_lang]]\nnames = [\"name\"]\ncrates = \"crate\"\nfit = \"good\"\ntooling = \"yes\"\n",
            "test_lang",
            1,
            "tooling",
        );
    }

    #[test]
    fn rejects_non_string_note() {
        assert_field_error(
            "[[test_lang]]\nnames = [\"name\"]\ncrates = \"crate\"\nfit = \"good\"\nnote = false\n",
            "test_lang",
            1,
            "note",
        );
    }

    #[test]
    fn rejects_an_unknown_fit_with_entry_context() {
        assert_field_error(
            "[[test_lang]]\nnames = [\"name\"]\ncrates = \"crate\"\nfit = \"close\"\n",
            "test_lang",
            1,
            "fit",
        );
    }

    #[test]
    fn a_minimal_entry_keeps_absent_optional_field_defaults() {
        let parsed = parse("[[test_lang]]\ncrates = \"crate\"\nfit = \"partial\"\n").unwrap();
        let entry = &parsed["test_lang"][0];
        assert!(entry.names.is_empty());
        assert!(entry.prefixes.is_empty());
        assert_eq!(entry.crates, "crate");
        assert_eq!(entry.fit, Fit::Partial);
        assert!(entry.note.is_empty());
        assert!(!entry.tooling);
    }

    #[test]
    fn a_row_with_a_measured_difference_shows_an_input() {
        for (lang, name, input) in [
            ("ts", "ignore", "`Foo.TXT`"),
            ("c", "<stdio.h>", "`printf(\"%g\", 1e20)`"),
        ] {
            let m = find(lang, name).unwrap_or_else(|| panic!("{lang}: {name}"));
            assert!(m.note.contains(input), "{lang}: {name}: {:?}", m.note);
        }
    }

    #[test]
    fn the_first_match_wins() {
        assert_eq!(find("ts", "json5").map(|m| m.crates), Some("-"));
        assert_eq!(
            find("java", "org.slf4j.Logger").map(|m| m.crates),
            Some("std.log")
        );
        assert!(find("ts", "left-pad-but-new").is_none());
        assert!(find("nope", "json5").is_none());
    }

    #[test]
    fn ffmpeg_bindings_map_in_every_language() {
        for (lang, name) in [
            ("ts", "fluent-ffmpeg"),
            ("python", "av"),
            ("c", "<libavcodec/avcodec.h>"),
            ("go", "github.com/asticode/go-astiav"),
            ("java", "org.bytedeco.ffmpeg.global.avcodec"),
        ] {
            let m = find(lang, name).unwrap_or_else(|| panic!("{lang}: {name}"));
            assert_eq!((m.crates, m.fit), ("-", Fit::None), "{lang}: {name}");
        }
        assert!(find("c", "<libavcodecx.h>").is_none());
    }

    #[test]
    fn ruby_require_names_map_to_the_gem_that_serves_them() {
        // `require "active_support/core_ext/..."` names `active_support`; the gem is
        // `activesupport`, and the Rails components are separate gems again.
        for (required, crates, fit) in [
            ("active_support", "-", Fit::None),
            ("active_record", "-", Fit::None),
            ("action_controller", "http", Fit::None),
            ("action_view", "http", Fit::None),
            ("action_mailer", "http", Fit::None),
            ("active_job", "http", Fit::None),
            ("active_storage", "http", Fit::None),
            ("railties", "http", Fit::None),
        ] {
            let m = find("ruby", required).unwrap_or_else(|| panic!("ruby: {required}"));
            assert_eq!((m.crates, m.fit), (crates, fit), "ruby: {required}");
        }
        // The gem names themselves keep answering the same way.
        assert_eq!(find("ruby", "activesupport").map(|m| m.crates), Some("-"));
        assert_eq!(find("ruby", "sequel").map(|m| m.crates), Some("-"));
        assert!(find("ruby", "railsx").is_none());
    }

    #[test]
    fn csharp_libraries_a_project_references_map_or_are_kept() {
        for (name, crates, fit) in [
            ("StackExchange.Redis", "redis", Fit::Partial),
            ("MongoDB.Driver", "-", Fit::None),
            ("RabbitMQ.Client", "-", Fit::None),
            ("Grpc.Net.Client", "grpc", Fit::Partial),
            ("Google.Protobuf", "proto", Fit::Partial),
            ("Microsoft.Data.SqlClient", "-", Fit::None),
            ("FluentValidation", "-", Fit::None),
        ] {
            let m = find("csharp", name).unwrap_or_else(|| panic!("csharp: {name}"));
            assert_eq!((m.crates, m.fit), (crates, fit), "csharp: {name}");
        }
        // Neighbours that were already mapped keep answering the same way.
        assert_eq!(
            find("csharp", "Newtonsoft.Json").map(|m| m.crates),
            Some("std.json")
        );
        assert_eq!(
            find("csharp", "Microsoft.Extensions.Logging").map(|m| m.crates),
            Some("std.log")
        );
        // `AutoMapper` and the DI container were already answered; a second row for either would
        // never be reached, since `find` takes the first match.
        assert!(find("csharp", "AutoMapper").is_some_and(|m| m.fit == Fit::Good));
        assert!(
            find("csharp", "Microsoft.Extensions.DependencyInjection")
                .is_some_and(|m| m.fit == Fit::None)
        );
    }

    #[test]
    fn a_go_subpackage_import_maps_to_the_module_row() {
        // A Go import names a package, and one module holds many: the module path is a prefix.
        for (name, crates, fit) in [
            ("golang.org/x/text/cases", "-", Fit::None),
            ("golang.org/x/text/language", "-", Fit::None),
            ("github.com/spf13/cobra/doc", "std.cli", Fit::Partial),
            ("github.com/jackc/pgx/v5/pgxpool", "pg, sql", Fit::Partial),
            ("github.com/pkg/errors", "-", Fit::None),
        ] {
            let m = find("go", name).unwrap_or_else(|| panic!("go: {name}"));
            assert_eq!((m.crates, m.fit), (crates, fit), "go: {name}");
        }
        // The module roots keep answering the same way.
        assert_eq!(find("go", "golang.org/x/text").map(|m| m.crates), Some("-"));
        assert_eq!(
            find("go", "github.com/google/uuid").map(|m| m.crates),
            Some("std.uuid")
        );
        assert!(find("go", "github.com/not-a-module/x").is_none());
    }

    #[test]
    fn go_and_java_libraries_a_module_imports_map_or_are_kept() {
        for (lang, name, crates, fit) in [
            ("go", "gorm.io/gorm/clause", "-", Fit::None),
            ("go", "github.com/redis/go-redis/v9", "redis", Fit::Partial),
            ("go", "github.com/golang-jwt/jwt/v5", "jwt", Fit::Partial),
            (
                "go",
                "github.com/go-playground/validator/v10",
                "-",
                Fit::None,
            ),
            ("go", "github.com/go-chi/chi/v5", "http", Fit::Partial),
            ("java", "io.grpc.ManagedChannel", "grpc", Fit::Partial),
            ("java", "com.google.protobuf.Message", "proto", Fit::Partial),
            (
                "java",
                "org.apache.kafka.clients.producer.KafkaProducer",
                "-",
                Fit::None,
            ),
            ("java", "redis.clients.jedis.Jedis", "redis", Fit::Partial),
        ] {
            let m = find(lang, name).unwrap_or_else(|| panic!("{lang}: {name}"));
            assert_eq!((m.crates, m.fit), (crates, fit), "{lang}: {name}");
        }
        // The tables that were already right keep answering the same way.
        assert_eq!(
            find("go", "github.com/spf13/cobra").map(|m| m.crates),
            Some("std.cli")
        );
        assert_eq!(
            find("java", "com.squareup.okhttp3:okhttp").map(|m| m.crates),
            Some("http")
        );
    }

    #[test]
    fn ts_libraries_a_node_service_imports_map_or_are_kept() {
        for (name, crates, fit) in [
            ("joi", "-", Fit::None),
            ("graphql", "-", Fit::None),
            ("mongoose", "-", Fit::None),
            ("ioredis", "redis", Fit::Partial),
            ("rxjs", "-", Fit::None),
            ("socket.io", "-", Fit::None),
            ("playwright", "-", Fit::None),
            ("sharp", "image", Fit::Partial),
            ("bcrypt", "std.crypto", Fit::Partial),
            ("jsonwebtoken", "jwt", Fit::Partial),
            ("execa", "std.sys", Fit::Partial),
            ("pg", "pg, sql", Fit::Partial),
            ("mysql2", "-", Fit::None),
            ("better-sqlite3", "sql, bsqlite", Fit::Partial),
            ("papaparse", "csv", Fit::Good),
            ("cheerio", "-", Fit::None),
            ("marked", "md", Fit::Partial),
            ("helmet", "-", Fit::None),
            ("multer", "-", Fit::None),
            ("inquirer", "-", Fit::None),
            ("@prisma/client", "-", Fit::None),
        ] {
            let m = find("ts", name).unwrap_or_else(|| panic!("ts: {name}"));
            assert_eq!((m.crates, m.fit), (crates, fit), "ts: {name}");
        }
        // Neighbours that already answered keep answering.
        assert_eq!(find("ts", "zod").map(|m| m.crates), Some("-"));
        assert_eq!(find("ts", "express").map(|m| m.crates), Some("http"));
        assert_eq!(find("ts", "ws").map(|m| m.crates), Some("std.ws, http"));
        assert!(find("ts", "left-pad-but-new").is_none());
    }

    #[test]
    fn c_headers_map_by_library_not_by_the_one_header_a_file_includes() {
        for (header, crates, fit) in [
            ("<openssl/sha.h>", "tls, std.crypto", Fit::Partial),
            ("<openssl/hmac.h>", "tls, std.crypto", Fit::Partial),
            ("<json-c/json.h>", "std.json", Fit::Good),
            ("<libxml/parser.h>", "xml", Fit::Partial),
            ("<png.h>", "image", Fit::Partial),
            ("<libpq-fe.h>", "pg, sql", Fit::Partial),
            ("<hiredis/hiredis.h>", "redis", Fit::Partial),
            ("<uuid/uuid.h>", "std.uuid", Fit::Good),
        ] {
            let m = find("c", header).unwrap_or_else(|| panic!("c: {header}"));
            assert_eq!((m.crates, m.fit), (crates, fit), "c: {header}");
        }
        // The headers that were already mapped keep answering the same way.
        assert_eq!(
            find("c", "<zlib.h>").map(|m| m.crates),
            Some("std.compress")
        );
        assert_eq!(
            find("c", "<openssl/ssl.h>").map(|m| m.crates),
            Some("tls, std.crypto")
        );
        assert!(find("c", "<not-a-header.h>").is_none());
    }

    #[test]
    fn kotlin_libraries_a_gradle_module_imports_map_or_are_kept() {
        for (name, crates, fit) in [
            ("kotlinx.datetime.Clock", "std.time", Fit::Partial),
            ("com.squareup.moshi.JsonAdapter", "std.json", Fit::Good),
            ("retrofit2.Retrofit", "http", Fit::Partial),
            ("androidx.room.RoomDatabase", "sql, bsqlite", Fit::Partial),
            ("org.jetbrains.exposed.sql.Database", "-", Fit::None),
            (
                "com.google.dagger.hilt.android.HiltAndroidApp",
                "-",
                Fit::None,
            ),
            ("androidx.compose.runtime.Composable", "-", Fit::None),
            ("android.telephony.TelephonyManager", "-", Fit::None),
        ] {
            let m = find("kotlin", name).unwrap_or_else(|| panic!("kotlin: {name}"));
            assert_eq!((m.crates, m.fit), (crates, fit), "kotlin: {name}");
        }
        // The broad `androidx.` entry is a fallback: the specific ones above it win.
        assert_eq!(
            find("kotlin", "androidx.room.Room").map(|m| m.crates),
            Some("sql, bsqlite")
        );
        // A Kotlin module that predates the entry still maps the way it did.
        assert_eq!(
            find("kotlin", "kotlinx.coroutines.flow.Flow").map(|m| m.crates),
            Some("std.sync")
        );
        assert_eq!(
            longest_prefix("kotlin", "androidx.room.Room"),
            Some("androidx.room")
        );
        assert_eq!(
            longest_prefix("kotlin", "androidx.core.content.ContextCompat"),
            None
        );
    }

    #[test]
    fn php_frameworks_stay_rewrites() {
        assert_eq!(
            find("php", "laravel/framework").map(|m| m.fit),
            Some(Fit::None)
        );
        for name in [
            "slim/slim",
            "symfony/framework-bundle",
            "laminas/laminas-mvc",
            "cakephp/cakephp",
            "yiisoft/yii2",
        ] {
            let m = find("php", name).unwrap_or_else(|| panic!("php: {name}"));
            assert_eq!((m.crates, m.fit), ("http", Fit::None), "php: {name}");
        }
    }

    #[test]
    fn python_service_libraries_map_or_are_kept() {
        for (name, crates, fit) in [
            ("redis", "redis", Fit::Partial),
            ("websockets", "std.ws, http", Fit::Partial),
            ("websocket", "std.ws, http", Fit::Partial),
            ("pyjwt", "jwt", Fit::Partial),
            ("jwt", "jwt", Fit::Partial),
            ("jose", "jwt", Fit::Partial),
            ("authlib", "-", Fit::None),
            ("bcrypt", "std.crypto", Fit::Partial),
            ("grpcio", "grpc", Fit::Partial),
            ("grpc", "grpc", Fit::Partial),
            ("protobuf", "proto", Fit::Partial),
            ("google.protobuf", "proto", Fit::Partial),
            ("tenacity", "schedule", Fit::Partial),
            ("structlog", "std.log", Fit::Partial),
            ("aiofiles", "std.sys", Fit::Partial),
            ("motor", "-", Fit::None),
            ("boto3", "-", Fit::None),
            ("celery", "-", Fit::None),
            ("paramiko", "-", Fit::None),
            ("scipy", "-", Fit::None),
            ("scikit-learn", "-", Fit::None),
            ("matplotlib", "-", Fit::None),
            ("uvicorn", "http", Fit::None),
        ] {
            let m = find("python", name).unwrap_or_else(|| panic!("python: {name}"));
            assert_eq!((m.crates, m.fit), (crates, fit), "python: {name}");
        }
        // Rows that already answered keep answering.
        assert_eq!(find("python", "requests").map(|m| m.crates), Some("http"));
        assert_eq!(find("python", "pillow").map(|m| m.crates), Some("image"));
        assert!(find("python", "left-pad").is_none());
    }

    #[test]
    fn psycopg2_binary_is_psycopg2() {
        let row = |name| find("python", name).map(|m| m.row);
        assert!(row("psycopg2").is_some());
        assert_eq!(row("psycopg2-binary"), row("psycopg2"));
    }

    #[test]
    fn mysql_drivers_are_mapped_in_every_language_that_has_one() {
        for (lang, name) in [
            ("ts", "mysql2"),
            ("python", "pymysql"),
            ("python", "mysqlclient"),
            ("go", "github.com/go-sql-driver/mysql"),
            ("java", "com.mysql:mysql-connector-j"),
            ("java", "com.mysql.cj.jdbc.Driver"),
            ("java", "mysql:mysql-connector-java"),
            ("ruby", "mysql2"),
            ("python", "mysql-connector-python"),
            ("python", "aiomysql"),
        ] {
            let found = find(lang, name).map(|m| m.crates);
            assert_eq!(found, Some("-"), "{lang}: {name}");
        }
        for name in ["mysql:mysql-connector-java", "com.mysql:mysql-connector-j"] {
            let found = crate::lang::java::lookup(name).map(|m| m.crates);
            assert_eq!(found, Some("-"), "{name}");
        }
        assert!(find("java", "com.mysqltools").is_none());
    }
}

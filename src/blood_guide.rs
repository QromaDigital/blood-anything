//! What to check on the original when the Blood compiler refuses a port, by its diagnostic or by
//! topic. We only emit known names.

use std::fmt::Write as _;

struct Route {
    topic: &'static str,
    codes: &'static [&'static str],
    /// The `blood guide` page on the subject.
    page: &'static str,
    probe: &'static str,
}

// A diagnostic suggests a question. It cannot decide the caller's contract.
const ROUTES: &[Route] = &[
    Route {
        topic: "ownership",
        codes: &[
            "use_after_move",
            "convention_mismatch",
            "moved_read_param",
            "not_copyable",
            "call_aliases",
            "loop_move_capture",
        ],
        page: "ownership",
        probe: "Should two handles share writes or hold snapshots? Before adding .clone(), write through one handle and read through the other. Repeat in reverse and keep an independent equal value as a control. Check intermediate reads even when the final values match.",
    },
    Route {
        topic: "lifetime",
        codes: &[
            "region_escape_return",
            "region_escape_assign",
            "view_escapes",
            "live_view",
        ],
        page: "ownership",
        probe: "Who owns the result after the call? Keep a result, reuse or drop the input buffer, then read the result again where the original API allows it. Check whether the caller expects a view or an owned snapshot.",
    },
    Route {
        topic: "mutability",
        codes: &[
            "cannot_mutate_immutable_borrow",
            "invalid_inout_argument",
            "aliased_call_arguments",
            "mut_place_empty",
        ],
        page: "ownership",
        probe: "Which writes escape the call? Pass `mut` only where the caller sees the change. Check returned values and caller-visible arguments after success, an early error and a second call on the same object.",
    },
    Route {
        topic: "traits",
        codes: &["trait_impl", "dot_call", "type_argument"],
        page: "language",
        probe: "Read the required bound and the concrete receiver. Before substituting a type, compare the same calls through the public interface, including a rejected input.",
    },
    Route {
        topic: "types",
        codes: &[
            "type_mismatch",
            "untyped_literal",
            "literal_out_of_range",
            "invalid_index_type",
        ],
        page: "language",
        probe: "Which distinctions survive the conversion? Test the smallest and largest valid values and one invalid value. Compare missing, null and zero separately when callers can distinguish them.",
    },
    Route {
        topic: "errors",
        codes: &[
            "unhandled_failure",
            "undeclared_failure",
            "unreachable_catch_arm",
            "non_exhaustive_match",
        ],
        page: "language",
        probe: "Which failures do callers distinguish? Trigger each one and compare error type, observable message and side effects. Test recovery with a valid call on the same instance. Avoid silent defaults.",
    },
    Route {
        topic: "concurrency",
        codes: &["worker_violation"],
        page: "concurrency",
        probe: "Which operation wins? Pause the first call, finish a second, then release the first. Repeat with cancellation and check intermediate events, final state and duplicate effects.",
    },
    Route {
        topic: "performance",
        codes: &[],
        page: "perf",
        probe: "Confirm which backend ran. Compare the same outputs first, then time the caller and the Blood work separately with bench --explain. Include small and batched inputs and report fallback.",
    },
    Route {
        topic: "effects",
        codes: &["missing_provider", "service_wiring", "ambiguous_provider"],
        page: "effects",
        probe: "Does the original really do I/O here? A computing port needs no `needs` clause. Keep the file, clock, network or process call on the caller's side and pass its result in; then compare what the original does when that call fails.",
    },
    Route {
        topic: "dependencies",
        codes: &["unbound_name", "manifest_refused"],
        page: "packages",
        probe: "Check the imported path, package version in package.blood and target. Compare one success and one failure on each supported target, including a clean checkout.",
    },
    Route {
        topic: "lifecycle",
        codes: &["linear_not_consumed", "linear_copy"],
        page: "ownership",
        probe: "Who closes the resource? Trace open, failed use, retry and close. Check that the next caller can acquire it and that cleanup ran exactly once on each exit path.",
    },
    Route {
        topic: "ffi",
        codes: &["extern_signature", "invalid_repr"],
        page: "ffi",
        probe: "Document ownership, length, encoding and release at the boundary. Prefer a safe wrapper. Test empty and non-ASCII data and repeated calls with valid buffers. Passing examples cannot establish memory safety.",
    },
];

const DOMAINS: &[(&str, &str)] = &[
    (
        "cli",
        "Compare exit status, stdout and stderr separately, including empty input and a malformed flag.",
    ),
    (
        "web",
        "Compare status, headers and body for a successful request, a redirect and a rejected request.",
    ),
    (
        "fintech",
        "Compare exact totals, currency units and rounding at ties. Replay a repeated operation and count durable entries.",
    ),
    (
        "cloud-native",
        "Interrupt a request after commit but before acknowledgment. Retry it and count downstream effects.",
    ),
    (
        "embedded",
        "Check target limits with an empty buffer, a full buffer and a rejected over-capacity write.",
    ),
    (
        "iot",
        "Replay duplicate and out-of-order messages across a simulated reconnect. Compare device state and emitted events.",
    ),
    (
        "ml",
        "Keep the fixture, preprocessing and seed fixed. Compare output shape, ordering and values within an agreed tolerance.",
    ),
];

fn route(issue: &str) -> Option<&'static Route> {
    ROUTES.iter().find(|r| {
        r.topic.eq_ignore_ascii_case(issue)
            || r.codes.iter().any(|code| code.eq_ignore_ascii_case(issue))
    })
}

/// Index for both the CLI and MCP prompt descriptions.
pub fn topics() -> String {
    ROUTES
        .iter()
        .map(|r| r.topic)
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn domains() -> String {
    DOMAINS
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The same guidance is available with or without a skill-aware client.
pub fn explain(issue: Option<&str>, domain: Option<&str>) -> Result<String, String> {
    let Some(issue) = issue else {
        if domain.is_some() {
            return Err("choose an issue before specifying a domain".into());
        }
        let mut text =
            String::from("blood-anything explain blood <code-or-topic> [--domain <domain>]\n\n");
        for r in ROUTES {
            let _ = writeln!(text, "{:<13} {}", r.topic, r.codes.join(" "));
        }
        let _ = writeln!(
            text,
            "\nDomains: {}\nExample: blood-anything explain blood use_after_move --domain web",
            domains()
        );
        return Ok(text);
    };
    let r = route(issue).ok_or_else(|| {
        format!(
            "unknown Blood issue. Run `blood-anything explain blood` for supported codes or choose {}",
            topics()
        )
    })?;
    let mut text = format!("Blood migration check ({})\n{}\n", r.topic, r.probe);
    if let Some(domain) = domain {
        let (name, probe) = DOMAINS
            .iter()
            .find(|(name, _)| *name == domain)
            .ok_or_else(|| format!("choose a domain from {}", domains()))?;
        let _ = writeln!(text, "\nFor {name}, also check the caller. {probe}");
    }
    let _ = writeln!(text, "\nHow Blood sees it: run `blood guide {}`.", r.page);
    text.push_str("\nCapture the behavior on the original first. Keep any checks the bridge cannot express in a caller test. Rebuild the port and rerun diff and gate. A clean build alone cannot verify behavior.\n");
    Ok(text)
}

/// The code of a line that starts a compiler error: cargo's `error[E0382]:`, which it may color.
fn rust_error(line: &str) -> Option<String> {
    static SGR: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;]*m").unwrap());
    if !line.starts_with("error[") && !line.starts_with('\x1b') {
        return None;
    }
    let plain = SGR.replace_all(line, "");
    let (code, _) = plain.strip_prefix("error[")?.split_once("]:")?;
    let digits = code.strip_prefix('E')?;
    (digits.len() == 4 && digits.bytes().all(|b| b.is_ascii_digit())).then(|| code.to_string())
}

/// Save a bounded header before the process drain discards old output. Each trim
/// sees the saved header first, so even a very long build keeps just one copy.
pub(crate) fn trim_cargo_stderr(bytes: &mut Vec<u8>, cap: usize) {
    if bytes.len() <= cap {
        return;
    }
    let cut = bytes.len() - cap;
    let mut start = 0;
    let mut prefix = 0;
    for line in bytes.split_inclusive(|&b| b == b'\n') {
        if start >= cut {
            break;
        }
        let sample = &line[..line.len().min(1024)];
        if (sample.starts_with(b"error[") || sample.starts_with(b"\x1b"))
            && let Some(code) = rust_error(&String::from_utf8_lossy(sample))
        {
            if sample.len() < cap && sample.ends_with(b"\n") {
                prefix = sample.len();
                bytes.copy_within(start..start + prefix, 0);
            } else {
                let short = format!("error[{code}]: ...\n");
                if short.len() < cap {
                    prefix = short.len();
                    bytes[..prefix].copy_from_slice(short.as_bytes());
                }
            }
            break;
        }
        start += line.len();
    }
    // A partial line must not turn an embedded example into a column-zero error.
    let tail = cut + prefix;
    if bytes[tail - 1] != b'\n' && matches!(bytes.get(tail), Some(b'e' | b'\x1b')) {
        bytes[tail] = b' ';
    }
    bytes.drain(prefix..tail);
}

/// Keep the first error even if Cargo prints many warnings after it.
pub(crate) fn cargo_tail(stderr: &str) -> String {
    let mut lines = stderr.lines().rev();
    let mut tail: Vec<_> = lines.by_ref().take(25).collect();
    if let Some(header) = lines.rev().find(|line| rust_error(line).is_some()) {
        tail.push("...");
        tail.push(header);
    }
    tail.reverse();
    tail.join("\n")
}

/// The command that says what to check, for a `blood build` that failed on a known diagnostic
/// (`[check] rejected use_after_move: ...`).
pub fn build_hint(message: &str) -> Option<String> {
    let mut lines = message.lines();
    lines.find(|line| line.contains("blood build failed"))?;
    let code = lines.find_map(|line| {
        let (code, _) = line
            .strip_prefix('[')?
            .split_once("] rejected ")?
            .1
            .split_once(':')?;
        ROUTES
            .iter()
            .find_map(|r| r.codes.iter().find(|c| **c == code))
    })?;
    Some(format!(
        "For a behavior check, run `blood-anything explain blood {code}`."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topics_and_diagnostics_have_one_route_and_a_local_probe() {
        let mut seen = std::collections::HashSet::new();
        for r in ROUTES {
            let guide = explain(Some(r.topic), None).unwrap();
            assert!(seen.insert(r.topic));
            assert!(guide.contains(r.probe) && guide.contains(&format!("blood guide {}", r.page)));
            for code in r.codes {
                assert!(seen.insert(*code), "duplicate {code}");
                assert_eq!(explain(Some(code), None).unwrap(), guide);
                let err = format!("blood build failed:\n[check] rejected {code}: example");
                assert!(build_hint(&err).unwrap().contains(code));
            }
        }
        for (domain, probe) in DOMAINS {
            let guide = explain(Some("use_after_move"), Some(domain)).unwrap();
            assert!(guide.contains(probe));
        }
    }

    #[test]
    fn preserve_a_colored_header_once_even_when_warnings_fill_the_tail() {
        let header = "\x1b[1m\x1b[91merror[E0382]\x1b[0m\x1b[1m: borrow of moved value\x1b[0m";
        for extra in [0, 24, 25, 50] {
            let stderr = format!("{header}\n{}", "warning: unused variable\n".repeat(extra));
            assert_eq!(cargo_tail(&stderr).matches(header).count(), 1);
        }
    }

    #[test]
    fn cargo_trimming_does_not_keep_an_unbounded_header() {
        let mut log = format!("error[E0382]: {}\nlast line\n", "x".repeat(4096)).into_bytes();
        trim_cargo_stderr(&mut log, 128);
        assert!(log.len() <= 128);
        assert!(log.starts_with(b"error[E0382]: ...\n"));
        assert!(log.ends_with(b"last line\n"));
    }

    #[test]
    fn never_echo_unrecognized_input_as_instructions() {
        for input in [
            "",
            "E0382",
            "use_after_move x",
            "../ownership",
            "types\nexample",
        ] {
            let err = explain(Some(input), None).unwrap_err();
            assert!(!err.contains("example"));
            assert!(explain(Some("types"), Some(input)).is_err());
        }
        assert!(explain(None, Some("cli")).is_err());
    }

    #[test]
    fn only_a_known_diagnostic_from_a_failed_build_suggests_a_command() {
        for msg in [
            "[check] rejected use_after_move: unrelated",
            "blood build failed:\n[check] rejected something_new: unknown",
            "blood build failed:\n  | [check] rejected use_after_move: quoted",
        ] {
            assert!(build_hint(msg).is_none(), "{msg}");
        }
        let msg = "blood build failed:\n[load] rejected unbound_name: x\n[check] rejected type_mismatch: y";
        assert!(
            build_hint(msg)
                .unwrap()
                .contains("explain blood unbound_name")
        );
    }
}

use super::*;
use crate::ts::exports::{ExportedFn, Param};
use serde_json::json;

fn function(name: &str, names: &[&str]) -> ExportedFn {
    ExportedFn {
        name: name.into(),
        params: names
            .iter()
            .map(|&s| Param {
                name: s.into(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn manifest() -> Manifest {
    serde_json::from_value(json!({
        "schema": crate::bridge::SCHEMA,
        "root": ".",
        "unit": "example",
        "kind": "napi",
        "crate_name": "example",
        "exports": [function("score", &["ratio", "scale"])],
    }))
    .unwrap()
}

fn report(m: &Manifest, rows: &[Value], intervals: &[&str]) -> Report {
    let input = rows
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let selections = intervals
        .iter()
        .map(|s| s.parse().unwrap())
        .collect::<Vec<_>>();
    scan(m, input.as_bytes(), &selections).unwrap()
}

fn has(report: &Report, code: &str) -> bool {
    report.findings.iter().any(|f| f.code == code)
}

#[test]
fn separates_input_lists_numbers_shapes_and_returns() {
    let rows = [
        json!({"fn":"score","args":[0.25,1],"ok":2}),
        json!({"fn":"score","args":[0.25,1],"ok":1,"from":"PRIVATE"}),
        json!({"fn":"score","args":[0.25,2],"ok":{"$num":"-0"}}),
        json!({"fn":"score","args":[0.5,2],"ok":{"$num":"Infinity"}}),
        json!({"fn":"score","args":[0.75,2],"error":"PRIVATE"}),
        json!({"fn":"score","args":[{"$num":"-0"}],"ok":1}),
        json!({"fn":"score","args":[1],"ok":2}),
        json!({"fn":"score","args":[2],"ok":2}),
        json!({"fn":"score","args":[-1],"ok":0}),
        json!({"fn":"score","args":[{"$num":"NaN"}],"ok":2}),
        json!({"fn":"score","args":["PRIVATE"],"panic":"PRIVATE"}),
        json!({"fn":"score","args":[{"$PRIVATE":0}],"ok":"PRIVATE"}),
        json!({"fn":"score","args":[],"ok":0}),
        json!({"fn":"PRIVATE","args":[],"ok":0}),
    ];
    let report = report(&manifest(), &rows, &["score:0:0:1"]);
    assert_eq!((report.cases, report.unrecognized_cases), (14, 1));
    assert!(has(&report, "unrecognized_cases"));
    let f = &report.functions[0];
    assert_eq!((f.cases, f.threw, f.distinct_inputs), (13, 2, 12));
    assert_eq!(f.parameters[0].shapes["negative_zero"], 1);
    assert_eq!(f.parameters[1].omitted, 8);
    let r = &f.intervals[0];
    assert_eq!(
        (
            r.interior,
            r.distinct_interior_values,
            r.distinct_interior_inputs
        ),
        (5, 3, 4)
    );
    assert_eq!((r.threw_inside, r.finite_returns_inside), (1, 3));
    assert_eq!((r.below, r.above, r.at_lower, r.at_upper), (1, 1, 1, 1));
    assert_eq!((r.omitted, r.non_numeric, r.non_finite), (1, 2, 1));
    assert_eq!(r.quarters, [0, 3, 1, 1]);
    assert!(has(&report, "thin_interior"));
    assert!(!has(&report, "missing_boundary"));
    assert!(!render(&report).contains("PRIVATE"));
    assert!(!serde_json::to_string(&report).unwrap().contains("PRIVATE"));
}

#[test]
fn measures_joint_coverage_and_both_orders_including_ties() {
    let rows = [
        (0.2, 0.0),
        (0.4, 0.8),
        (0.3, 0.6),
        (0.6, 0.3),
        (0.7, 1.0),
        (0.4, -1.0),
        (0.5, 2.0),
        (0.5, 2.0),
        (0.5, 2.0),
        (0.5, 2.0),
        (0.5, 2.0),
    ];
    let mut rows: Vec<_> = rows
        .into_iter()
        .map(|(a, b)| json!({"fn":"score","args":[a,b],"ok":1}))
        .collect();
    let intervals = ["score:1:0:1", "score:0:0:1"];
    let before = report(&manifest(), &rows, &intervals);
    let f = &before.functions[0];
    assert_eq!(f.intervals[0].interior, 11);
    assert_eq!(f.intervals[0].interior_with_others_in_range, 5);
    assert_eq!(f.intervals[1].interior_with_others_in_range, 3);
    let pair = &f.pairs[0];
    assert_eq!(
        (pair.left, pair.right, pair.less, pair.equal, pair.greater),
        (0, 1, 3, 0, 2)
    );
    assert!(has(&before, "thin_joint"));
    assert!(has(&before, "missing_equality"));
    rows.push(json!({"fn":"score","args":[0.5,0.5],"ok":1}));
    let after = report(&manifest(), &rows, &intervals);
    assert_eq!(after.functions[0].pairs[0].equal, 1);
    assert!(!has(&after, "missing_equality"));
    assert!(!has(&after, "thin_joint"));
}

#[test]
fn counts_keyword_arguments_missing_exports_and_constructor_failures() {
    let mut m = manifest();
    m.exports[0].params[1].keyword_only = true;
    m.exports.push(function("absent", &[]));
    m.classes = serde_json::from_value(json!([{
        "name":"Box","file":"example","line":1,"constructor":[],
        "methods":[function("read", &[]),function("write", &[])],
    }]))
    .unwrap();
    let rows = [
        json!({"fn":"score","args":[1],"kwargs":{"scale":0.5},"ok":1}),
        json!({"fn":"score","args":[1],"kwargs":{"scale":1.0},"ok":1}),
        json!({"class":"Box","ctor":[],"calls":[{"method":"write","args":[]}],"results":[{"error":"PRIVATE"}]}),
        json!({"class":"Box","ctor":[],"calls":[{"method":"read","args":[]}],"results":[{"ok":true},{"ok":0}]}),
    ];
    let r = report(&m, &rows, &["score:1:0:1"]);
    assert_eq!(r.functions[0].distinct_inputs, 2);
    assert_eq!(r.functions[0].parameters[1].distinct, 2);
    assert_eq!(r.functions[0].intervals[0].interior, 1);
    assert_eq!(r.classes[0].constructor_errors, 1);
    assert_eq!(r.classes[0].methods["read"], 1);
    assert_eq!(r.classes[0].methods["write"], 0);
    assert!(has(&r, "missing_export"));
    assert!(has(&r, "missing_method"));
}

#[test]
fn diagnoses_errors_no_interior_and_skipped_c_outcomes() {
    let mut m = manifest();
    let rows = [json!({"fn":"score","args":[0,0],"error":"crash: PRIVATE"})];
    let r = report(&m, &rows, &["score:0:0:1"]);
    for code in [
        "no_interior",
        "missing_boundary",
        "thin_inputs",
        "errors_only",
    ] {
        assert!(has(&r, code));
    }
    m.kind = Kind::CAbi;
    let skipped = report(&m, &rows, &[]);
    assert_eq!(skipped.functions[0].not_rerun, 1);
    assert!(has(&skipped, "no_replayable_cases"));
}

#[test]
fn does_not_ask_for_varied_arguments_on_a_function_without_parameters() {
    let mut m = manifest();
    m.exports.push(function("ping", &[]));
    let mut rows = vec![json!({"fn":"ping","args":[],"ok":true}); 20];
    rows.extend(vec![json!({"fn":"score","args":[1,2],"ok":true}); 19]);
    rows.push(json!({"fn":"score","args":[3,4],"ok":true}));
    let report = report(&m, &rows, &[]);
    let flagged: Vec<_> = report
        .findings
        .iter()
        .filter(|f| f.code == "thin_inputs")
        .map(|f| f.export.as_str())
        .collect();
    assert_eq!(flagged, ["score"]);
}

#[test]
fn highlights_single_shapes_and_constant_arguments_without_a_domain_guess() {
    let rows = (0..6)
        .map(|i| json!({"fn":"score","args":[[i],3],"ok":true}))
        .collect::<Vec<_>>();
    let r = report(&manifest(), &rows, &[]);
    assert!(has(&r, "constant_argument"));
    assert!(has(&r, "uniform_shape"));
    assert!(r.functions[0].intervals.is_empty());
    assert!(!has(&r, "missing_boundary"));
}

#[test]
fn rejects_invalid_or_misspelled_intervals() {
    assert_eq!(
        "pkg::score:0:-1:1e3".parse::<Interval>().unwrap().function,
        "pkg::score"
    );
    for invalid in [
        "",
        ":0:1:2",
        "score:-1:0:1",
        "score:0:0:0",
        "score:0:NaN:1",
        "score:0:0:inf",
        "score:0:3:1",
    ] {
        assert!(invalid.parse::<Interval>().is_err());
    }
    for bad in ["absent:0:0:1", "score:2:0:1"] {
        assert!(scan(&manifest(), &b""[..], &[bad.parse().unwrap()]).is_err());
    }
    let valid = "score:1:0:1".parse::<Interval>().unwrap();
    assert!(scan(&manifest(), &b""[..], &[valid.clone(), valid]).is_err());
}

#[test]
fn rejects_malformed_records_without_leaking_fields() {
    for bad in [
        r#"{"fn":"score","args":[],"ok":1,"PRIVATE":true}"#,
        r#"{"fn":"score","args":[],"ok":1,"error":"PRIVATE"}"#,
        r#"{"fn":"PRIVATE","args":[]"#,
    ] {
        let error = scan(&manifest(), bad.as_bytes(), &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("line 1"));
        assert!(!error.contains("PRIVATE"));
    }
}

#[test]
fn counts_only_to_budget_and_deduplicates_at_the_limit() {
    let mut counts = Counts {
        seen: HashSet::new(),
        capped: false,
        limit: 1,
    };
    let mut n = 0;
    counts.add(0, Metric::Inputs, [1; 32], &mut n);
    counts.add(0, Metric::Inputs, [1; 32], &mut n);
    assert!(!counts.capped);
    counts.add(0, Metric::Inputs, [2; 32], &mut n);
    assert!(counts.capped);
    assert_eq!(n, 1);
    assert_eq!(counts.seen.len(), 1);
}

#[test]
fn treats_rest_arguments_as_one_sequence() {
    let mut m = manifest();
    m.exports[0].params[1].rest = true;
    let rows = [
        json!({"fn":"score","args":[0],"ok":0}),
        json!({"fn":"score","args":[0,2],"ok":0}),
        json!({"fn":"score","args":[0,2,3],"ok":0}),
    ];
    let r = report(&m, &rows, &[]);
    let p = &r.functions[0].parameters[1];
    assert_eq!((p.distinct, p.omitted, p.shapes.len()), (3, 0, 3));
    assert!(scan(&m, &b""[..], &["score:1:0:1".parse().unwrap()]).is_err());
}

#[test]
fn preserves_selected_bounds_in_suggested_commands() {
    let interval: Interval = "pkg::score:2:-2.5:1e18".parse().unwrap();
    assert_eq!(interval, interval.to_string().parse().unwrap());
}

fn scratch() -> crate::harness::Scratch {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "blood-anything-coverage-{}-{nonce}",
        std::process::id()
    ));
    std::fs::create_dir(&dir).unwrap();
    crate::harness::Scratch(dir)
}

#[test]
fn audits_the_original_after_an_interrupted_round() {
    use crate::fuzz::{RecordingLock, RestorePoint};
    use std::fs;
    let scratch = scratch();
    let dir = scratch.path();
    manifest().save(dir).unwrap();
    let original = r#"{"fn":"score","args":[0.5,1],"ok":1}"#;
    let path = dir.join(CASES);
    fs::write(&path, original).unwrap();
    let _interrupted = RestorePoint::save(dir).unwrap();
    fs::write(&path, "temporary held-out data").unwrap();
    let r = audit(dir, &[]).unwrap();
    assert_eq!(r.cases, 1);
    assert_eq!(fs::read_to_string(path).unwrap(), original);
    {
        let _outer = RecordingLock::take_recovered(dir).unwrap();
        assert_eq!(audit(dir, &[]).unwrap().cases, 1);
    }
}

#[test]
fn c_derived_lengths_do_not_take_recorded_argument_positions() {
    let mut m = manifest();
    m.language = Lang::C;
    m.kind = Kind::CAbi;
    let mut f = function("encode", &["out", "out_size", "input", "in_size", "mode"]);
    for (param, ty) in f
        .params
        .iter_mut()
        .zip(["buffer", "len:0", "bytes", "len:2", "int"])
    {
        param.ts_type = ty.into();
    }
    f.native_return = Some("int".into());
    m.exports = vec![f];
    let rows = [json!({"fn":"encode", "args":["0000","05",7], "ok":{"return":0,"out":"0005"}})];
    let audit = report(&m, &rows, &["encode:2:0:10"]);
    let f = &audit.functions[0];
    assert_eq!(f.parameters.len(), 3);
    assert_eq!(f.parameters[1].name, "input");
    assert_eq!(f.parameters[1].shapes["string"], 1);
    assert_eq!(f.parameters[2].index, 2);
    assert_eq!(f.parameters[2].name, "mode");
    assert_eq!(f.intervals[0].interior, 1);
    assert_eq!(f.intervals[0].finite_returns_inside, 1);
    assert_eq!(f.intervals[0].finite_returns_with_others_in_range, 1);
    assert!(!f.parameters.iter().any(|p| p.omitted != 0));
    assert!(scan(&m, &b""[..], &["encode:3:0:10".parse().unwrap()]).is_err());
}

#[test]
fn c_output_slots_do_not_count_as_finite_returns() {
    let mut m = manifest();
    m.language = Lang::C;
    m.kind = Kind::CAbi;
    m.exports[0].params[1].ts_type = "out".into();
    m.exports[0].native_return = Some("void".into());
    let rows = [json!({"fn":"score","args":[0.5,0],"ok":{"scale":3}})];
    let r = report(&m, &rows, &["score:0:0:1"]);
    assert_eq!(r.functions[0].intervals[0].finite_returns_inside, 0);
    m.exports[0].params[1].ts_type = "int".into();
    m.exports[0].native_return = Some("int".into());
    let rows = [json!({"fn":"score","args":[0.5,0],"ok":0})];
    let r = report(&m, &rows, &["score:0:0:1"]);
    assert_eq!(r.functions[0].intervals[0].finite_returns_inside, 1);
}

#[test]
fn cancelled_audit_stops_before_reading_the_next_row() {
    struct CancelOnRead<F>(Option<F>);
    impl<F: FnOnce()> Read for CancelOnRead<F> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.0.take().expect("read after cancellation")();
            b"{\"fn\":\"score\",\"args\":[0,1],\"ok\":0}\n"
                .as_slice()
                .read(buf)
        }
    }
    let call = crate::mcp::as_call();
    let input = BufReader::new(CancelOnRead(Some(call.canceller())));
    let err = scan(&manifest(), input, &[]).unwrap_err();
    assert!(err.to_string().contains("cancelled"));
    assert!(!err.is::<AuditLimit>());
}

#[test]
fn confidence_checks_both_readers_before_parsing_deep_cases() {
    let scratch = scratch();
    let dir = scratch.path();
    let mut m = manifest();
    m.root = dir.into();
    m.unit = "input.ts".into();
    std::fs::write(dir.join(&m.unit), "export const score = () => 0;").unwrap();
    m.save(dir).unwrap();
    for depth in [MAX_DEPTH, MAX_VERIFY_DEPTH, 30_000] {
        let nested = format!("{}0{}", r#"{"v":"#.repeat(depth - 2), "}".repeat(depth - 2));
        let row = format!(r#"{{"fn":"score","args":[0.5,{nested}],"error":"failed"}}"#);
        std::fs::write(dir.join(CASES), row).unwrap();
        recording::save_fingerprint(dir, &m, None).unwrap();
        let r = crate::confidence::inspect(dir, &[]).unwrap();
        if depth <= MAX_VERIFY_DEPTH {
            assert_eq!(r.recording, "verified");
            assert_eq!(r.cases, 1);
            assert_eq!(r.comparison.unchecked_messages, 1);
            assert_eq!(r.coverage.is_some(), depth <= MAX_DEPTH);
            assert_eq!(r.coverage_unavailable.is_some(), depth > MAX_DEPTH);
        } else {
            assert_eq!(r.recording, "unverified");
            assert_eq!(
                crate::confidence::next(dir, &[]).unwrap().code,
                "verify_recording"
            );
        }
    }
}

#[test]
fn audit_only_accepts_a_bom_at_the_start_of_the_recording() {
    let row = r#"{"fn":"score","args":[0.5,1],"ok":1}"#;
    for prefix in ["\u{feff}", "\u{feff}\r\n"] {
        let text = format!("{prefix}{row}");
        let audit = scan(&manifest(), text.as_bytes(), &[]).unwrap();
        assert_eq!(audit.functions[0].cases, 1);
    }
    let invalid = format!("{row}\n\u{feff}{row}");
    let error = scan(&manifest(), invalid.as_bytes(), &[]).unwrap_err();
    assert!(
        error.to_string().contains("line 2: invalid JSON"),
        "{error}"
    );
}

#[test]
fn deep_arguments_count_in_full_and_malformed_rows_still_fail() {
    let nested =
        |depth: usize, value: usize| format!("{}{value}{}", "[".repeat(depth), "]".repeat(depth));
    let row = |value: String| format!(r#"{{"fn":"score","args":[0.5,{value}],"ok":1}}"#);
    let a = row(nested(200, 1));
    let b = row(nested(200, 2));
    let edge = row(nested(MAX_DEPTH - 2, 1));
    let quoted = row(serde_json::to_string(&format!("\\\"{}", "[".repeat(MAX_DEPTH * 2))).unwrap());
    let input = format!("{a}\n{a}\n{b}\n{edge}\n{quoted}\n");
    let r = scan(
        &manifest(),
        input.as_bytes(),
        &["score:0:0:1".parse().unwrap()],
    )
    .unwrap();
    let f = &r.functions[0];
    assert_eq!(
        (f.cases, f.distinct_inputs, f.intervals[0].interior),
        (5, 4, 5)
    );
    let malformed = format!("{a}\n{b} trailing");
    let e = scan(&manifest(), malformed.as_bytes(), &[]).unwrap_err();
    assert!(!e.is::<AuditLimit>());
    assert!(e.to_string().contains("line 2"));
    let too_deep = format!("{a}\n{}", row(nested(MAX_DEPTH, 3)));
    let e = scan(&manifest(), too_deep.as_bytes(), &[]).unwrap_err();
    assert!(e.is::<AuditLimit>());
    assert!(e.to_string().contains("line 2"));
}

#[test]
fn a_python_int_marker_counts_only_when_binary64_holds_it_exactly() {
    let row = |n: &str| json!({"fn":"score","args":[{"$int": n}, 1],"ok":{"$int": n}});
    let rows = [
        row("18014398509481984"),                       // 2^54
        row("18014398509481985"),                       // 2^54 + 1
        row("340282366920938463463374607431768211456"), // 2^128, past i128
        row("340282366920938463463374607431768211457"), // 2^128 + 1
        row("nope"),
    ];
    let mut m = manifest();
    m.language = Lang::Python;
    let py = report(&m, &rows, &["score:0:0:1e40"]);
    let r = &py.functions[0].intervals[0];
    assert_eq!(
        (r.non_numeric, r.interior, r.finite_returns_inside),
        (3, 2, 2)
    );
    assert!(!has(&py, "no_interior"));
    m.language = Lang::Ts;
    let js = report(&m, &rows, &["score:0:0:1e40"]);
    assert_eq!(js.functions[0].intervals[0].non_numeric, 5);
}

#[test]
fn identifies_an_uncovered_region_without_echoing_inputs() {
    let rows =
        [0.0, 0.125, 0.25, 0.55, 0.71875, 1.0].map(|n| json!({"fn":"score","args":[n,1],"ok":0}));
    let r = report(&manifest(), &rows, &["score:0:0:1"]);
    let message = render(&r);
    assert!(message.contains("[0.75, 1)"));
    assert!(!message.contains("0.71875"));
}

#[test]
fn interprets_integral_float_markers_only_in_python_recordings() {
    let rows = [
        json!({"fn":"score","args":[{"$float":"1.0"}],"ok":{"$float":"2.0"}}),
        json!({"fn":"score","args":[1],"ok":2}),
    ];
    let mut m = manifest();
    let js = report(&m, &rows, &["score:0:0:2"]);
    assert_eq!(js.functions[0].intervals[0].non_numeric, 1);
    m.language = Lang::Python;
    let py = report(&m, &rows, &["score:0:0:2"]);
    let r = &py.functions[0].intervals[0];
    assert_eq!(
        (
            r.distinct_interior_values,
            r.distinct_interior_inputs,
            r.finite_returns_inside
        ),
        (1, 2, 2)
    );
}

#[test]
fn fractional_float_markers_are_not_python_numbers() {
    let rows = [
        json!({"fn":"score","args":[{"$float":"2.5"}],"ok":1}),
        json!({"fn":"score","args":[{"$float":"-0.5"}],"ok":{"$float":"2.0"}}),
    ];
    let mut m = manifest();
    m.language = Lang::Python;
    let r = report(&m, &rows, &["score:0:0:3"]);
    let range = &r.functions[0].intervals[0];
    assert_eq!(range.non_numeric, rows.len());
    assert_eq!(range.finite_returns_inside, 0);
    assert_eq!(shape(&json!({"$float":"2.5"}), Lang::Python), "marker");
}

#[test]
fn interprets_int_markers_only_in_python_recordings() {
    let rows = [
        json!({"fn":"score","args":[{"$int":"18014398509481984"}],"ok":{"$int":"18014398509481984"}}),
    ];
    let mut m = manifest();
    let js = report(&m, &rows, &["score:0:0:36028797018963968"]);
    assert_eq!(js.functions[0].intervals[0].non_numeric, 1);

    m.language = Lang::Python;
    let py = report(&m, &rows, &["score:0:0:36028797018963968"]);
    let r = &py.functions[0].intervals[0];
    assert_eq!(
        (r.non_numeric, r.interior, r.finite_returns_inside),
        (0, 1, 1)
    );
    assert!(!has(&py, "no_interior"));

    let malformed = [
        json!({"fn":"score","args":[{"$int":"1.5"}],"ok":1}),
        json!({"fn":"score","args":[{"$int":"NaN"}],"ok":1}),
        json!({"fn":"score","args":[{"$int":"abc"}],"ok":1}),
        json!({"fn":"score","args":[{"$int":"+2"}],"ok":1}),
        json!({"fn":"score","args":[{"$int":"-0"}],"ok":{"$int":"-0"}}),
        json!({"fn":"score","args":[{"$int":"1e2"}],"ok":1}),
    ];
    let bad = report(&m, &malformed, &["score:0:0:36028797018963968"]);
    assert_eq!(bad.functions[0].intervals[0].non_numeric, malformed.len());
    assert_eq!(shape(&json!({"$num":"-0"}), Lang::Python), "negative_zero");
}

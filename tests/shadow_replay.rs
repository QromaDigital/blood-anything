mod common;
use serde_json::Value;

#[test]
fn replay_distinguishes_matching_inputs_with_different_replies() {
    if !common::have("python3") {
        return;
    }
    let base = "python3 -I docs/examples/shadow-replay/adapter.py";
    for (suffix, expected, pass) in [("", "2", true), (" drift", "2", false), ("", "3", false)] {
        let out = common::cli()
            .args([
                "app",
                "shadow-replay",
                "--inputs",
                "docs/examples/shadow-replay/sample.jsonl",
                "--build",
                &format!("{base}{suffix}"),
                "--expected",
                expected,
                "--timeout",
                "30",
                "--externally-isolated",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.success(), pass, "{out:?}");
        assert!(!String::from_utf8_lossy(&out.stdout).contains("Hello"));
        if expected == "2" {
            let report: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(report["replies_sent"], if pass { 2 } else { 0 });
            if !pass {
                assert_eq!(report["failures"][0]["reason"], "request");
            }
        }
    }
}

#[test]
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn native_transport_checks_only_its_actual_platform() {
    let out = common::cli()
        .args(["app", "client-check", "transport", "--local"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let rows: Vec<Value> = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .all(|row| row["input"]["os"] == std::env::consts::OS)
    );
    assert_eq!(rows[1]["observed"]["error"], "incomplete");
}

#[test]
#[cfg(unix)]
fn hung_or_unsuccessful_adapter_cannot_pass() {
    if !common::have("python3") {
        return;
    }
    for (code, reason) in [
        ("import time;time.sleep(4)", "timeout"),
        (
            "import runpy;runpy.run_path(\"docs/examples/shadow-replay/adapter.py\",run_name=\"__main__\");raise SystemExit(1)",
            "exit",
        ),
    ] {
        let report = blood_anything::shadow_replay::replay(
            include_bytes!("../docs/examples/shadow-replay/sample.jsonl").as_slice(),
            &format!("python3 -I -c '{code}'"),
            std::time::Duration::from_secs(2),
            true,
            None,
        )
        .unwrap();
        assert_eq!(
            serde_json::to_value(report).unwrap()["failures"][0]["reason"],
            reason
        );
    }
}

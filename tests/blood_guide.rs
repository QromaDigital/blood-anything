//! The terminal and both MCP prompts offer the same offline behavior check.
mod common;

use blood_anything::mcp_prompts;
use serde_json::json;

#[test]
fn a_compiler_code_and_a_caller_domain_work_across_clients() {
    let output = common::cli()
        .args(["explain", "blood", "use_after_move", "--domain", "web"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("blood guide ownership"));
    assert!(text.contains("intermediate reads") && text.contains("diff and gate"));

    let dir = common::Scratch::new(
        std::env::temp_dir().join(format!("ba-blood-guide-{}", std::process::id())),
    );
    blood_anything::rules::add(dir.as_ref(), &["Preserve the status code.".into()]).unwrap();
    for prompt in mcp_prompts::list()["prompts"].as_array().unwrap() {
        let name = prompt["name"].as_str().unwrap();
        for key in ["blood_issue", "domain"] {
            assert!(
                prompt["arguments"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|arg| arg["name"] == key && arg["required"] == false)
            );
        }
        let get = |args| mcp_prompts::get(name, &args);
        let result =
            get(json!({"path":dir.as_ref(), "blood_issue":"use_after_move", "domain":"web"}))
                .unwrap();
        let prompt = result["messages"][0]["content"]["text"].as_str().unwrap();
        assert!(prompt.contains(text.trim()));
        assert!(prompt.ends_with("- Preserve the status code."));
        for args in [
            json!({"path":dir.as_ref(), "domain":"web"}),
            json!({"path":dir.as_ref(), "blood_issue": 123}),
            json!({"path":dir.as_ref(), "blood_issue":"  "}),
            json!({"path":dir.as_ref(), "blood_issue":"use_after_move", "domain":false}),
            json!({"path":dir.as_ref(), "blood_issue":"../untrusted"}),
        ] {
            assert!(get(args).is_err());
        }
    }
}

#[test]
fn language_topics_still_reject_unknown_languages_and_blood_only_arguments() {
    for args in [
        &["types", "use_after_move"][..],
        &["status", "swift", "--domain", "cli"],
        &["inputs", "ts"],
        &["blood", "--domain", "cli"],
        &["blood", "E0000"],
        &["blood", "use_after_move", "--domain", "other"],
    ] {
        let output = common::cli().arg("explain").args(args).output().unwrap();
        assert!(!output.status.success(), "{args:?}");
        assert!(output.stdout.is_empty());
    }
}

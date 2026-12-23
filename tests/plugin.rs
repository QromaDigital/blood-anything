use std::path::Path;

fn read(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

#[test]
fn the_plugin_ships_the_same_skill_and_mcp_server() {
    let mut files = vec![
        "SKILL.md".to_string(),
        "whole-app.md".to_string(),
        "new-app.md".to_string(),
    ];
    for entry in std::fs::read_dir(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("skills/blood-anything/languages"),
    )
    .unwrap()
    {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        files.push(format!("languages/{name}"));
    }
    for file in &files {
        assert_eq!(
            read(&format!("plugin/skills/blood-anything/{file}")),
            read(&format!("skills/blood-anything/{file}")),
            "plugin/skills/blood-anything/{file} differs from skills/blood-anything/{file}"
        );
    }
    assert_eq!(read("plugin/.mcp.json"), read(".mcp.json"));
}

fn help(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_blood-anything"))
        .args(args)
        .arg("--help")
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `--option` written as a whole word in the help: `--repo` is not found in `--repository`.
fn has_option(help: &str, option: &str) -> bool {
    let pattern = format!(
        r"(^|[^A-Za-z0-9-]){}([^A-Za-z0-9-]|$)",
        regex::escape(option)
    );
    regex::Regex::new(&pattern).unwrap().is_match(help)
}

/// Each `blood-anything ...` command written between backticks in a text of the skill (even when
/// split by a line break; code blocks, which carry comments and commands of the ported project,
/// are left out).
fn cited_commands(text: &str) -> Vec<Vec<String>> {
    let spans = regex::Regex::new(r"`([^`]+)`").unwrap();
    text.split("```")
        .step_by(2)
        .flat_map(|prose| {
            spans
                .captures_iter(prose)
                .map(|c| c[1].split_whitespace().map(str::to_string).collect())
                .collect::<Vec<Vec<String>>>()
        })
        .filter(|words| words.first().map(String::as_str) == Some("blood-anything"))
        .collect()
}

#[test]
fn every_command_and_option_the_skill_cites_exists_as_a_whole_word_in_the_binarys_help() {
    let mut checked = 0;
    let name = regex::Regex::new(r"^[a-z][a-z-]*$").unwrap();
    for file in ["SKILL.md", "whole-app.md"] {
        for words in cited_commands(&read(&format!("skills/blood-anything/{file}"))) {
            let shown = words.join(" ");
            // The subcommand, and the sub-subcommand when there is one (`app lift`).
            let mut path: Vec<&str> = Vec::new();
            let mut rest = words[1..].iter().map(String::as_str).peekable();
            while let Some(word) = rest.peek().copied() {
                if !name.is_match(word) {
                    break;
                }
                let mut tried = path.clone();
                tried.push(word);
                if help(&tried).is_some() {
                    path = tried;
                    rest.next();
                } else {
                    break;
                }
            }
            if words.len() > 1 {
                assert!(
                    !path.is_empty(),
                    "{file}: `{shown}` does not start with a subcommand of the binary"
                );
            }
            let Some(text) = help(&path) else { continue };
            for word in rest.take_while(|w| *w != "--") {
                if word.starts_with("--") {
                    let option = word.trim_end_matches([',', '.', ';', ')']);
                    assert!(
                        has_option(&text, option),
                        "{file}: `{shown}` cites {option}, which `blood-anything {} --help` does not list",
                        path.join(" ")
                    );
                    checked += 1;
                }
            }
        }
    }
    assert!(
        checked >= 8,
        "only {checked} options checked: the extraction found too little"
    );
}

#[test]
fn an_option_renamed_to_a_longer_one_is_not_found_by_the_whole_word_check() {
    assert!(has_option("  --repo <REPO>  where", "--repo"));
    assert!(!has_option("  --repository <REPO>  where", "--repo"));
    assert!(!has_option("  --no-repo  where", "--repo"));
}

#[test]
fn the_skill_names_the_registry_commands_files_variable_and_tools_of_the_binary() {
    let guide = read("skills/blood-anything/whole-app.md");
    let one_line = guide.split_whitespace().collect::<Vec<_>>().join(" ");
    for sub in ["waive", "attest", "fallbacks"] {
        assert!(
            one_line.contains(&format!("obligations {sub}")),
            "the guide does not cite `obligations {sub}`"
        );
    }
    // The journal variable and the files are those of the code, not copies.
    assert!(guide.contains(blood_anything::app::JOURNAL_ENV));
    assert!(guide.contains(blood_anything::obligations::evidence::BINDINGS_FILE));
    for file in [
        "blood/obligations-decisions.toml",
        "blood/obligations-fallbacks.jsonl",
    ] {
        assert!(guide.contains(file), "the guide no longer cites {file}");
    }
    // The three MCP tools of the registry, as `tools/list` names them.
    let skill = read("skills/blood-anything/SKILL.md");
    for tool in ["obligations", "obligations_check", "obligations_fallbacks"] {
        assert!(
            skill.contains(&format!("`{tool}`")),
            "SKILL.md omits {tool}"
        );
    }
    // What a binding is: the three keys that the file's reader requires.
    for key in ["`obligation`", "`cases`", "`reason`", "[[bind]]"] {
        assert!(guide.contains(key), "the guide does not describe {key}");
    }
}

#[test]
fn each_of_the_four_rules_is_pinned_on_the_sentence_that_forbids() {
    let guide = read("skills/blood-anything/whole-app.md");
    let rules = guide
        .split("\n## Rules\n")
        .nth(1)
        .expect("the guide has a Rules section");
    let numbered = regex::Regex::new(r"(?m)^\d\. ").unwrap();
    let items: Vec<String> = numbered
        .split(rules)
        .skip(1)
        .map(|r| r.split_whitespace().collect::<Vec<_>>().join(" "))
        .collect();
    assert_eq!(items.len(), 4, "{items:#?}");
    let pins: [&[&str]; 4] = [
        &[
            "Never declare the port finished",
            "lists a blocker or fails",
            "the items waived, the families attested and the obligations bound by hand",
        ],
        &[
            "Never run `blood-anything obligations waive` or `obligations attest` on your own initiative",
            "never write a binding on your own either",
        ],
        &[
            "Never delete or hand-edit `blood/obligations-decisions.toml`, `blood/obligations-fallbacks.jsonl`",
            "never to a case that fails or does not reach the obligation",
        ],
        &["Never change a recorded case to make a port match"],
    ];
    for (n, (item, phrases)) in items.iter().zip(pins).enumerate() {
        for phrase in phrases {
            assert!(item.contains(phrase), "rule {}: `{phrase}` is gone", n + 1);
        }
    }
}

#[test]
fn the_skill_description_names_every_language_the_crate_does() {
    let skill = read("skills/blood-anything/SKILL.md");
    let missing: Vec<&str> = env!("CARGO_PKG_DESCRIPTION")
        .split_once("Move code from ")
        .and_then(|(_, rest)| rest.split_once(" to Blood"))
        .unwrap()
        .0
        .split([',', ' '])
        .filter(|w| !w.is_empty() && *w != "or")
        .filter(|w| !skill.contains(w))
        .collect();
    assert!(
        missing.is_empty(),
        "the skill description is missing {missing:?}"
    );
}

#[test]
fn the_plugin_version_is_the_crate_version() {
    let plugin: serde_json::Value =
        serde_json::from_str(&read("plugin/.claude-plugin/plugin.json")).unwrap();
    assert_eq!(plugin["version"], env!("CARGO_PKG_VERSION"));
}

#[cfg(unix)]
fn gate_step() -> String {
    let action = read("action.yml");
    let (_, step) = action
        .split_once("- name: Gate every crate")
        .expect("action.yml has a step that gates every crate");
    let (settings, script) = step.split_once("run: |\n").expect("the step runs a script");
    assert!(settings.contains("shell: bash"), "{settings}");
    assert!(
        !script.contains("${{"),
        "an expression in the script is pasted into the shell: pass it through env"
    );
    script
        .lines()
        .map(|line| line.strip_prefix("        ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(unix)]
struct Ran {
    passed: bool,
    log: String,
    calls: String,
    summary: String,
}

#[cfg(unix)]
fn run_gate_step(name: &str, cli: &str, env: &[(&str, &str)]) -> Ran {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = std::env::temp_dir().join(format!("ra-action-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    let bin = dir.join("bin/blood-anything");
    std::fs::write(
        &bin,
        format!(
            "#!/bin/sh\nif [ \"$2\" = --help ]; then echo \"${{HELP---summary-file}}\"; exit 0; fi\n\
             printf '%s|' \"$@\" >> \"$CALLS\"; echo >> \"$CALLS\"\n{cli}\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let script = dir.join("step.sh");
    std::fs::write(&script, gate_step()).unwrap();
    let summary = dir.join("summary.md");
    std::fs::write(&summary, "").unwrap();
    let path = format!(
        "{}:{}",
        dir.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = std::process::Command::new("bash")
        .args(["--noprofile", "--norc", "-eo", "pipefail"])
        .arg(&script)
        .current_dir(&dir)
        .env("PATH", path)
        .env("CALLS", dir.join("calls"))
        .env("GITHUB_STEP_SUMMARY", &summary)
        .env("GITHUB_ENV", dir.join("env"))
        .env("GITHUB_PATH", dir.join("path"))
        .env("GITHUB_OUTPUT", dir.join("output"))
        .env("GITHUB_STATE", dir.join("state"))
        .env("BASE", "")
        .env("ACCEPT", "")
        .envs(env.iter().copied())
        .output()
        .unwrap();
    let text = |path: &str| std::fs::read_to_string(dir.join(path)).unwrap_or_default();
    let ran = Ran {
        passed: out.status.success(),
        log: String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr),
        calls: text("calls").replace(&dir.display().to_string(), "DIR"),
        summary: text("summary.md"),
    };
    let _ = std::fs::remove_dir_all(&dir);
    ran
}

#[cfg(unix)]
#[test]
fn the_action_writes_each_gate_answer_to_the_job_summary() {
    let cli = r#"while [ $# -gt 0 ]; do
  [ "$1" = --summary-file ] && printf 'answer\n' >> "$2"
  crate=$1
  shift
done
[ "$crate" != blood/b ]"#;
    let ran = run_gate_step("summary", cli, &[("CRATES", "blood/a\n blood/b")]);
    assert_eq!(
        ran.calls,
        "gate|--summary-file|DIR/summary.md|--|blood/a|\ngate|--summary-file|DIR/summary.md|--|blood/b|\n",
        "{}",
        ran.log
    );
    assert_eq!(ran.summary, "answer\nanswer\n");
    assert!(!ran.passed, "a failed gate fails the step: {}", ran.log);

    let fine = run_gate_step("summary-ok", cli, &[("CRATES", "blood/a")]);
    assert!(fine.passed, "{}", fine.log);
}

#[cfg(unix)]
#[test]
fn the_action_still_gates_when_there_is_no_summary_to_write() {
    for (name, env) in [
        ("old-cli", ("HELP", "--held-out-cases")),
        ("no-summary", ("GITHUB_STEP_SUMMARY", "")),
    ] {
        let ran = run_gate_step(name, "exit 0", &[("CRATES", "blood/a"), env]);
        assert!(ran.passed, "{name}: {}", ran.log);
        assert_eq!(ran.calls, "gate|--|blood/a|\n", "{name}");
        assert_eq!(ran.summary, "", "{name}");
    }
}

#[cfg(unix)]
fn obeyed(log: &str) -> Vec<&str> {
    let mut stopped: Option<String> = None;
    let mut out = Vec::new();
    for line in log.split(['\n', '\r']).map(str::trim_start) {
        match &stopped {
            Some(token) if line == format!("::{token}::") => stopped = None,
            Some(_) => {}
            None => {
                if let Some(token) = line.strip_prefix("::stop-commands::") {
                    stopped = Some(token.to_string());
                } else if line.starts_with("::") {
                    out.push(line);
                }
            }
        }
    }
    assert!(stopped.is_none(), "commands stay stopped: {log}");
    out
}

#[cfg(unix)]
#[test]
fn what_a_port_prints_is_neither_a_workflow_command_nor_the_summary() {
    let cli = r#"printf '::error::planted\n::add-mask::a\n'
echo '::error::planted on stderr' >&2
echo forged >> "${GITHUB_STEP_SUMMARY:-/dev/null}"
echo BASH_ENV=forged >> "${GITHUB_ENV:-/dev/null}"
[ -z "$GITHUB_ENV$GITHUB_PATH$GITHUB_OUTPUT$GITHUB_STATE$GITHUB_STEP_SUMMARY" ] || echo LEAKED
printf '::notice::no newline at the end'"#;
    let ran = run_gate_step("untrusted", cli, &[("CRATES", "blood/a")]);
    assert!(ran.passed, "{}", ran.log);
    assert!(
        ran.log.contains("::error::planted on stderr"),
        "{}",
        ran.log
    );
    assert_eq!(
        obeyed(&ran.log),
        ["::group::blood-anything gate blood/a", "::endgroup::"],
        "{}",
        ran.log
    );
    assert!(!ran.log.contains("LEAKED"), "{}", ran.log);
    assert_eq!(ran.summary, "");
}

#[cfg(unix)]
#[test]
fn the_inputs_of_the_action_stay_text() {
    let ran = run_gate_step(
        "inputs",
        "exit 0",
        &[(
            "CRATES",
            "blood/$(touch${IFS}made) `touch` * --help a\r::error::planted",
        )],
    );
    assert!(ran.passed, "{}", ran.log);
    assert!(
        ran.calls
            .starts_with("gate|--summary-file|DIR/summary.md|--|blood/$(touch${IFS}made)|\n"),
        "{}",
        ran.calls
    );
    assert!(ran.calls.contains("|--|*|\n"), "{}", ran.calls);
    assert!(ran.calls.contains("|--|--help|\n"), "{}", ran.calls);
    assert!(
        obeyed(&ran.log)
            .iter()
            .all(|c| c.starts_with("::group::") || *c == "::endgroup::"),
        "{}",
        ran.log
    );

    let base = run_gate_step(
        "base",
        "exit 0",
        &[("CRATES", "blood/a"), ("BASE", "-x\n::error::planted")],
    );
    assert!(!base.passed, "{}", base.log);
    assert_eq!(base.calls, "");
    let obeyed = obeyed(&base.log);
    assert_eq!(obeyed.len(), 1, "{}", base.log);
    assert!(
        obeyed[0].starts_with("::error::the base input"),
        "{}",
        base.log
    );
}

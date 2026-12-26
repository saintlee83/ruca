use super::*;

fn parts(text: &str, folder: &Path) -> Vec<String> {
    links(text, folder)
        .iter()
        .map(|block| match block["type"].as_str().unwrap() {
            "text" => block["text"].as_str().unwrap().to_owned(),
            _ => format!("<{}>", block["uri"].as_str().unwrap()),
        })
        .collect()
}

#[test]
fn a_named_file_is_a_link_and_all_else_stays_as_it_was_typed() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().canonicalize().unwrap().join("work");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("a b.txt"), "").unwrap();
    fs::write(root.path().join("secret.txt"), "").unwrap();
    let parts = |text| parts(text, &folder);
    assert_eq!(
        parts("Read @src/main.rs, then @docs/a.md."),
        [
            "Read ",
            "<file://src/main.rs>",
            ", then ",
            "<file://docs/a.md>",
            "."
        ]
    );
    assert_eq!(parts("@\"a b.txt\"!"), ["<file://a b.txt>", "!"]);
    #[cfg(unix)]
    assert_eq!(parts(r"@a\ b.txt é"), ["<file://a b.txt>", " é"]);
    // It would ask before it reads a file elsewhere, and the rest is no name.
    let outside = format!(
        "@{}",
        root.path()
            .canonicalize()
            .unwrap()
            .join("secret.txt")
            .display()
    );
    for text in [
        "",
        "no name",
        "@",
        "a @ b",
        r"\@a.txt",
        "@\"open",
        "@\"\"",
        "@../secret.txt",
        "@/no/such/file",
        "@**/x",
        &outside,
    ] {
        assert_eq!(parts(text), [text], "{text}");
    }
}

#[test]
fn a_command_does_not_go_over_the_protocol() {
    let stdin = |text: &str| Message::Stdin(text.to_owned());
    assert!(is_command(&stdin("/deploy")) && is_command(&stdin("\n $memory show")));
    assert!(!is_command(&stdin("Run /deploy")));
    assert!(!is_command(&Message::Gemini(vec![words("/deploy")])));
}

#[test]
fn a_sandbox_is_found_where_gemini_looks_for_it() {
    let root = tempfile::tempdir().unwrap();
    let (home, folder) = (root.path().join("home"), root.path().join("up/work"));
    for at in [&home, &folder] {
        fs::create_dir_all(at.join(".gemini")).unwrap();
    }
    let found = |more: &[(&str, &str)]| {
        let mut cmd = Command::new("gemini");
        cmd.env("GEMINI_CLI_HOME", &home)
            .env("SANDBOX", "")
            .env("GEMINI_SANDBOX", "");
        for name in [
            "GEMINI_CLI_SYSTEM_SETTINGS_PATH",
            "GEMINI_CLI_SYSTEM_DEFAULTS_PATH",
        ] {
            cmd.env(name, root.path().join("none"));
        }
        cmd.envs(more.iter().copied());
        sandboxed(&cmd, &folder)
    };
    assert!(!found(&[]));
    for (value, on) in [
        ("docker", true),
        ("true", true),
        ("false", false),
        ("0", false),
    ] {
        assert_eq!(found(&[("GEMINI_SANDBOX", value)]), on);
    }
    let on = r#"{"tools": { "sandbox" : true }, // mine
        "ui": {}}"#;
    for file in [
        home.join(".gemini/settings.json"),
        folder.join(".gemini/settings.json"),
        root.path().join("none"),
    ] {
        fs::write(&file, on).unwrap();
        assert!(found(&[]), "{file:?}");
        assert!(!found(&[("GEMINI_SANDBOX", "false")]) && !found(&[("SANDBOX", "docker")]));
        fs::write(&file, on.replace("true", "false")).unwrap();
        assert!(!found(&[]), "{file:?}");
    }
    fs::write(root.path().join("up/.env"), "GEMINI_SANDBOX=docker\n").unwrap();
    assert!(found(&[]));
}

#[test]
fn hooks_for_tools_are_found_where_gemini_looks_for_them() {
    let root = tempfile::tempdir().unwrap();
    let (home, folder) = (root.path().join("home"), root.path().join("work"));
    let extension = home.join(".gemini/extensions/guard");
    let linked = root.path().join("linked");
    for at in [
        &folder.join(".gemini"),
        &extension.join("hooks"),
        &linked.join("hooks"),
    ] {
        fs::create_dir_all(at).unwrap();
    }
    let install = format!(
        r#"{{"type":"link","source":{:?}}}"#,
        linked.to_str().unwrap()
    );
    fs::write(extension.join(".gemini-extension-install.json"), install).unwrap();
    let mut cmd = Command::new("gemini");
    cmd.env("GEMINI_CLI_HOME", &home);
    for name in [
        "GEMINI_CLI_SYSTEM_SETTINGS_PATH",
        "GEMINI_CLI_SYSTEM_DEFAULTS_PATH",
    ] {
        cmd.env(name, root.path().join("system"));
    }
    assert!(!hooked(&cmd, &folder));
    for file in [
        home.join(".gemini/settings.json"),
        folder.join(".gemini/settings.json"),
        root.path().join("system"),
        extension.join("hooks/hooks.json"),
        linked.join("hooks/hooks.json"),
    ] {
        for event in ["BeforeTool", "AfterTool"] {
            fs::write(&file, hook(event, "guard")).unwrap();
            assert!(hooked(&cmd, &folder), "{file:?}");
        }
        fs::write(&file, " ".repeat((1 << 20) + 1)).unwrap();
        assert!(hooked(&cmd, &folder), "{file:?}");
        // These run over the protocol too.
        fs::write(
            &file,
            r#"{"hooks":{"BeforeToolSelection":[],"BeforeAgent":[]}}"#,
        )
        .unwrap();
        assert!(!hooked(&cmd, &folder), "{file:?}");
    }
}

fn hook(event: &str, command: &str) -> String {
    json!({"hooks":{event:[{"matcher":"*","hooks":[{"type":"command","command":command}]}]}})
        .to_string()
}

#[test]
fn a_hook_that_only_tells_the_state_of_a_terminal_guards_nothing() {
    let ruca = agent_report::command("gemini", agent_report::State::Working);
    let script = "'/h/.orca/agent-hooks/gemini-hook.sh'";
    let before = format!(
        r"if [ -f {script} ] && [ -r {script} ]; then /bin/sh {script}; else printf '%s\n' '{{}}'; cat >/dev/null 2>&1 || :; fi"
    );
    let orca = before.replace("if [", r#"if [ -n "${ORCA_PANE_KEY-}${X-}" ] && ["#);
    for guard in [" && guard; then", "; guard; then"] {
        assert!(holds_hooks(&hook(
            "AfterTool",
            &orca.replace("; then", guard)
        )));
    }
    for command in [&ruca, &before, &orca] {
        let settings = hook("BeforeTool", command);
        assert!(!holds_hooks(&settings), "{settings}");
        // The user's own beside it, or made out of it.
        let both = settings.replace("[{\"command\"", "[{\"command\":\"guard\"},{\"command\"");
        assert_ne!(both, settings);
        assert!(holds_hooks(&both), "{both}");
        assert!(holds_hooks(&hook(
            "BeforeTool",
            &format!("{command}; guard")
        )));
    }
    for none in [
        "",
        "{}",
        r#"{"hooks":{"BeforeTool":[]}}"#,
        r#"{"hooks":7}"#,
        "// none",
    ] {
        assert!(!holds_hooks(none), "{none}");
    }
    for some in [
        r#"{"hooks":{"BeforeTool":7}}"#,
        r#"{"hooks":{"AfterTool":[{"hooks":[{"type":"other"}]}]}}"#,
        r#"{"hooks":{"BeforeTool":[]}} // mine"#,
    ] {
        assert!(holds_hooks(some), "{some}");
    }
}

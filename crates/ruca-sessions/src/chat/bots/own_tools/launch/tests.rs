use super::*;
#[cfg(unix)]
use crate::chat::bots::own_tools::tests::program;
use crate::chat::bots::own_tools::tests::web;

const VALUE: &str = "s3cr\"et\\{env:HOME}";

fn launch(tools: Vec<Tool>) -> Launch {
    Launch::new(tools, |name| (name != "UNSET").then(|| VALUE.to_owned()))
}

#[cfg(unix)]
fn words(cmd: &Command) -> Vec<String> {
    cmd.get_args()
        .map(|arg| arg.to_str().unwrap().to_owned())
        .collect()
}

#[test]
fn a_tool_without_its_variable_is_left_out_and_named() {
    let tools = launch(vec![web("a", &[("X-Key", "UNSET")]), web("b", &[])]);
    assert_eq!(tools.ready.len(), 1);
    assert_eq!(tools.left_out[0].name, "a");
    assert_eq!(tools.left_out[0].error.as_deref(), Some("UNSET is not set"));
    let two_lines = Launch::new(vec![web("a", &[("X-Key", "KEY")])], |_| Some("a\nb".into()));
    assert!(two_lines.ready.is_empty());
}

#[test]
fn a_bare_token_becomes_a_bearer_and_a_scheme_stays() {
    let header = |key: &str, value: &str| given(true, key, "KEY", Some(value.into())).unwrap();
    assert_eq!(header("authorization", "abc\n"), "Bearer abc");
    assert_eq!(header("Authorization", "Basic abc"), "Basic abc");
    assert_eq!(header("X-Api-Key", "abc"), "abc");
}

#[cfg(unix)]
#[test]
fn claude_gets_references_and_no_text_is_expanded() -> io::Result<()> {
    let mut cmd = Command::new("claude");
    launch(vec![]).claude(&mut cmd)?;
    assert_eq!(cmd.get_args().count(), 0);
    let args = ["-x", "${HOME}\n\"q\"", "$HOME"];
    let tools = vec![
        program("files", &args, &[("TOKEN", "KEY")]),
        web("web", &[("X-Key", "KEY")]),
    ];
    launch(tools).claude(&mut cmd)?;
    let given = words(&cmd);
    assert_eq!(given[0], "--mcp-config");
    assert!(!given[1].contains("s3cr"));
    let env: std::collections::HashMap<_, _> = cmd.get_envs().collect();
    let read = |value: &Value| {
        let name = value.as_str().unwrap();
        let name = name.strip_prefix("${").unwrap().strip_suffix('}').unwrap();
        env[OsStr::new(name)].unwrap().to_str().unwrap().to_owned()
    };
    let config: Value = serde_json::from_str(&given[1])?;
    let files = &config["mcpServers"]["files"];
    assert_eq!(files["command"], "npx");
    assert_eq!(files["args"][0], "-x");
    assert_eq!(read(&files["args"][1]), args[1]);
    assert_eq!(files["args"][2], "$HOME");
    assert_eq!(read(&files["env"]["TOKEN"]), VALUE);
    let web = &config["mcpServers"]["web"];
    assert_eq!(web["type"], "http");
    assert_eq!(read(&web["headers"]["X-Key"]), VALUE);
    Ok(())
}

#[cfg(unix)]
#[test]
fn codex_gets_toml_and_the_names_of_the_variables() -> io::Result<()> {
    let tools = vec![
        program("files", &["-x", "a\"b\\ = .\n\u{7f}"], &[]),
        web("web", &[("X-Key.a", "KEY")]),
        program("both", &["-y"], &[("TOKEN", "KEY")]),
    ];
    let (args, held) = launch(tools).codex()?;
    let own = env::current_exe()?;
    let expected = [
        r#"mcp_servers.files.command="npx""#.to_owned(),
        r#"mcp_servers.files.args=["-x","a\"b\\ = .\n\u007f"]"#.to_owned(),
        r#"mcp_servers.web.url="https://mcp.example.com/mcp""#.to_owned(),
        r#"mcp_servers.web.env_http_headers={"X-Key.a"="RUCA_BOT_TOOL_0"}"#.to_owned(),
        format!("mcp_servers.both.command={:?}", own.to_str().unwrap()),
        format!(r#"mcp_servers.both.args=["{WORKER}","TOKEN=RUCA_BOT_TOOL_1","--","npx","-y"]"#),
        r#"mcp_servers.both.env_vars=["RUCA_BOT_TOOL_1"]"#.to_owned(),
        r#"shell_environment_policy.set.RUCA_BOT_TOOL_0="""#.to_owned(),
        r#"shell_environment_policy.set.RUCA_BOT_TOOL_1="""#.to_owned(),
    ];
    assert!(args.iter().step_by(2).all(|arg| arg == "--config"));
    let given: Vec<_> = args.iter().skip(1).step_by(2).collect();
    assert_eq!(given, expected.iter().collect::<Vec<_>>());
    assert!(held.0.iter().all(|(_, value)| value == VALUE));
    Ok(())
}

#[cfg(unix)]
#[test]
fn open_code_keeps_the_config_the_user_gave_it() -> io::Result<()> {
    let tools = launch(vec![
        program("files", &["{file:/etc/hosts}"], &[("TOKEN", "KEY")]),
        web("web", &[("X-Key", "KEY")]),
    ]);
    let own = r#"{"model":"a/{env:MODEL}","mcp":{"mine":{"type":"local","command":["x"]}}}"#;
    let text = tools.open_code_config(own, true, &[])?;
    // Only the user's own text is still replaced.
    assert_eq!(text.matches("{env:").count(), 1);
    assert!(!text.contains("{file:"));
    let config: Value = serde_json::from_str(&text)?;
    assert_eq!(config["model"], "a/{env:MODEL}");
    assert_eq!(config["mcp"]["mine"]["command"][0], "x");
    let files = &config["mcp"]["files"];
    assert_eq!(files["command"], json!(["npx", "{file:/etc/hosts}"]));
    assert_eq!(files["environment"]["TOKEN"], VALUE);
    assert_eq!(files["enabled"], true);
    assert_eq!(config["mcp"]["web"]["headers"]["X-Key"], VALUE);

    let second: Value = serde_json::from_str(&tools.open_code_config("", false, &[])?)?;
    assert_eq!(second["mcp"]["servers"]["web"]["type"], "remote");
    // OpenCode 2 joins the lists of its files itself, and has one here already.
    let folder = ["/a/{b}".to_owned()];
    let second = launch(vec![]).open_code_config(r#"{"skills":["./x"]}"#, false, &folder)?;
    assert!(!second.contains("{b}"));
    let second: Value = serde_json::from_str(&second)?;
    assert_eq!(second["skills"], json!(["./x", "/a/{b}"]));
    assert!(tools.open_code_config("{ // mine\n}", true, &[]).is_err());
    assert!(tools.open_code_config(r#"{"mcp":[]}"#, true, &[]).is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_protocol_session_gets_the_values_over_its_input() -> io::Result<()> {
    let tools = vec![
        program("files", &["-x"], &[("TOKEN", "KEY")]),
        web("web", &[("X-Key", "KEY")]),
    ];
    let expected = json!([
        {"name":"files","command":"npx","args":["-x"],"env":[{"name":"TOKEN","value":VALUE}]},
        {"type":"http","name":"web","url":"https://mcp.example.com/mcp",
            "headers":[{"name":"X-Key","value":VALUE}]}
    ]);
    assert_eq!(Value::from(launch(tools).acp()?), expected);
    Ok(())
}

#[test]
fn the_server_codex_refuses_is_found_in_what_it_says() {
    let said =
        "Error loading config.toml: url is not supported for stdio\nin `mcp_servers.my-web`\n";
    assert_eq!(refused(said), Some("my-web"));
    let said = "command is not supported for streamable_http in `mcp_servers.a.b`";
    assert_eq!(refused(said), Some("a"));
    assert_eq!(refused("unknown variant in `mcp_servers.a`"), None);
}

#[cfg(unix)]
#[test]
fn a_chat_with_its_own_account_keeps_only_the_tools_values() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let chats = crate::Store::at(&root.path().join("profile"))?.chats()?;
    chats.add_account(Provider::Codex, "other", None)?;
    let chat = chats.create_with_account(root.path(), Provider::Codex, Some("other"))?;
    let mut cmd = Command::new("/usr/bin/env");
    cmd.env(format!("{PREFIX}0"), VALUE).env("OTHER_KEY", VALUE);
    cmd.stdout(Stdio::piped());
    let child = chats.spawn_with_account(chat, Provider::Codex, &mut cmd)?;
    let said = String::from_utf8(child.wait_with_output()?.stdout).unwrap();
    assert!(said.contains(&format!("{PREFIX}0={VALUE}\n")), "{said}");
    assert!(!said.contains("OTHER_KEY"), "{said}");
    Ok(())
}

//! A bot's own MCP servers and skills, from what is saved to the agent a turn starts.
#![cfg(unix)]
use ruca_sessions::{
    Store, Uuid,
    chat::{
        Chats, Provider, Turn,
        bots::{
            Role,
            own_tools::{Secret, Server, Tool},
        },
        mcp_servers::Status,
    },
};
use serde_json::Value;
use std::{fs, io, path::Path, process::Command};

#[path = "fixtures/program.rs"]
mod program;

const VALUE: &str = "s3cret-value";

struct World {
    root: tempfile::TempDir,
    chats: Chats,
    bot: Uuid,
}

impl World {
    fn new(provider: Provider, agent: &str) -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("bin"))?;
        let exe = root.path().join("bin").join(agent);
        fs::write(&exe, include_bytes!("fixtures/tool-agent.py"))?;
        program::executable(&exe)?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let role = Role {
            name: "Planner".into(),
            purpose: "Test".into(),
            watches: None,
            does: None,
            reports: None,
        };
        let bot = chats.register_bot(root.path(), provider, role)?;
        Ok(Self { root, chats, bot })
    }

    fn add(&self, name: &str, server: Server) -> io::Result<Tool> {
        let name = name.into();
        let tool = Tool { name, server };
        self.chats.save_bot_tool(self.bot, None, &tool)?;
        Ok(tool)
    }

    /// Adds a skill and gives the folder an agent is told, the bot's plugin.
    fn add_skill(&self, name: &str) -> io::Result<String> {
        let source = self.root.path().join(name);
        fs::create_dir(&source)?;
        fs::write(source.join("SKILL.md"), "---\nname: x\n---\n")?;
        let contents = ruca_workspace::skill_copy::read(&source)?;
        self.chats.add_bot_skill(self.bot, name, &contents)?;
        let folder = self.chats.bot_skills_folder(self.bot).canonicalize()?;
        Ok(folder.parent().unwrap().to_str().unwrap().to_owned())
    }

    /// Runs one task of the bot and gives its chat, its turn and what its agent wrote down.
    fn run(&self) -> io::Result<(Uuid, Turn, Value)> {
        self.run_in(&Value::Null)
    }

    /// The same with `env` around it, as a command that an agent runs has.
    fn run_in(&self, env: &Value) -> io::Result<(Uuid, Turn, Value)> {
        let env = env.as_object().into_iter().flatten();
        let root = self.root.path();
        let path = [&root.join("bin"), Path::new("/usr/bin"), Path::new("/bin")];
        let out = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .args(["bot", "run", &self.bot.to_string()])
            .args(["--prompt", "Go", "--wait"])
            .current_dir(root)
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("HOME", root)
            .env("RUCA_HOME", root.join("profile"))
            .env("NOTES_KEY", "an older value")
            // As a window lends it from the login shell, which wins.
            .env("RUCA_BOT_TOOL_SHELL_NOTES_KEY", VALUE)
            .env_remove("NOT_SET")
            .env_remove("OPENCODE_CONFIG_CONTENT")
            .envs(env.map(|(name, value)| (name, value.as_str().unwrap())))
            .output()?;
        let said = String::from_utf8_lossy(&out.stdout);
        let task: Value = serde_json::from_str(&said).unwrap_or_else(|_| panic!("{out:?}"));
        let chat = task["chat"].as_str().unwrap().parse().unwrap();
        let turn = self.chats.history(chat, None, 1)?.pop().unwrap();
        let log = fs::read_to_string(root.join("started"))?;
        Ok((
            chat,
            turn,
            serde_json::from_str(log.lines().last().unwrap())?,
        ))
    }

    /// Whether the value is in any file of the profile.
    fn kept(&self) -> bool {
        fn holds(path: &Path) -> bool {
            if path.is_dir() {
                return fs::read_dir(path)
                    .unwrap()
                    .any(|e| holds(&e.unwrap().path()));
            }
            // A socket cannot be read.
            let bytes = fs::read(path).unwrap_or_default();
            bytes.windows(VALUE.len()).any(|at| at == VALUE.as_bytes())
        }
        holds(&self.root.path().join("profile"))
    }
}

fn key(name: &str, variable: &str) -> Vec<Secret> {
    vec![Secret {
        key: name.into(),
        variable: variable.into(),
    }]
}

fn url(headers: Vec<Secret>) -> Server {
    Server::Url {
        url: "https://mcp.example.com/mcp".into(),
        headers,
    }
}

/// A program that prints its variables and arguments.
fn program(env: Vec<Secret>) -> Server {
    let script = r#"printf '%s|' "$TOKEN" "$RUCA_BOT_TOOL_0" "$@""#;
    Server::Command {
        command: "/bin/sh".into(),
        args: ["-c", script, "sh", "-x=1", "a \"b\"\n${HOME}", ""]
            .map(str::to_owned)
            .to_vec(),
        env,
    }
}

#[test]
fn a_change_reaches_the_next_turn_and_no_value_is_shown_or_kept() -> io::Result<()> {
    let world = World::new(Provider::Claude, "claude")?;
    let (_, turn, first) = world.run()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    assert!(!first["args"].to_string().contains("--mcp-config"));

    let notes = world.add("notes", url(key("Authorization", "NOTES_KEY")))?;
    world.add("broken", url(key("X-Key", "NOT_SET")))?;
    let (chat, turn, second) = world.run()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    let args = second["args"].as_array().unwrap();
    let at = args.iter().position(|arg| arg == "--mcp-config").unwrap();
    let config: Value = serde_json::from_str(args[at + 1].as_str().unwrap())?;
    assert_eq!(config["mcpServers"].as_object().unwrap().len(), 1);
    let header = &config["mcpServers"]["notes"]["headers"]["Authorization"];
    assert_eq!(header, "${RUCA_BOT_TOOL_0}");
    let env = second["env"].as_object().unwrap();
    assert_eq!(env["RUCA_BOT_TOOL_0"], format!("Bearer {VALUE}"));
    assert_eq!(env.len(), 1, "{env:?}");

    let servers = world.chats.mcp_servers(chat)?.unwrap();
    assert_eq!(servers.len(), 2, "{servers:?}");
    assert_eq!(
        (&*servers[0].name, servers[0].status),
        ("notes", Status::Connected)
    );
    assert_eq!(
        (&*servers[1].name, servers[1].status),
        ("broken", Status::Failed)
    );
    assert_eq!(servers[1].error.as_deref(), Some("NOT_SET is not set"));

    fs::write(world.root.path().join("refuse"), "")?;
    let (_, turn, _) = world.run()?;
    let error = turn.error.unwrap();
    assert!(error.contains("unknown key [hidden]"), "{error}");
    assert!(!world.kept());

    world.chats.remove_bot_tool(world.bot, &notes)?;
    fs::remove_file(world.root.path().join("refuse"))?;
    let (_, _, last) = world.run()?;
    assert!(!last["args"].to_string().contains("--mcp-config"));
    Ok(())
}

#[test]
fn a_server_of_codex_gets_its_value_under_its_own_name_and_its_arguments_unchanged()
-> io::Result<()> {
    let world = World::new(Provider::Codex, "codex")?;
    world.add("files", program(key("TOKEN", "NOTES_KEY")))?;
    world.add("plain", program(vec![]))?;
    world.add("notes", url(vec![]))?;
    fs::write(world.root.path().join("clash"), "notes")?;
    let (chat, turn, ran) = world.run()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    let rest = "|-x=1|a \"b\"\n${HOME}||";
    assert_eq!(ran["started"]["files"], format!("{VALUE}|{rest}"));
    assert_eq!(ran["started"]["plain"], format!("|{rest}"));
    let args = ran["args"].to_string();
    assert!(
        !args.contains(VALUE) && !args.contains("mcp_servers.notes"),
        "{args}"
    );
    // Codex joins a server to its own of that name, and cannot join these two.
    let servers = world.chats.mcp_servers(chat)?.unwrap();
    assert_eq!(
        (&*servers[0].name, servers[0].status),
        ("notes", Status::Failed)
    );
    assert!(!world.kept());
    Ok(())
}

#[test]
fn open_code_gets_them_in_its_environment_for_this_run() -> io::Result<()> {
    let world = World::new(Provider::OpenCode, "opencode")?;
    world.add("files", program(key("TOKEN", "NOTES_KEY")))?;
    let (_, turn, ran) = world.run()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    let config = ran["env"]["OPENCODE_CONFIG_CONTENT"].as_str().unwrap();
    let config: Value = serde_json::from_str(config)?;
    assert_eq!(config["mcp"]["files"]["environment"]["TOKEN"], VALUE);
    assert!(!ran["args"].to_string().contains(VALUE));
    assert!(!world.kept());
    Ok(())
}

#[test]
fn copilot_gets_them_over_its_protocol() -> io::Result<()> {
    let world = World::new(Provider::Copilot, "copilot")?;
    let agent = world.root.path().join("bin/copilot");
    fs::write(agent, include_bytes!("fixtures/copilot.py"))?;
    world.add("notes", url(key("X-Key", "NOTES_KEY")))?;
    let (_, turn, opened) = world.run()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    let server = &opened["mcpServers"][0];
    assert_eq!(server["name"], "notes");
    assert_eq!(server["headers"][0]["value"], VALUE);
    assert!(!world.kept());
    Ok(())
}

#[test]
fn claude_loads_the_skills_as_a_plugin_it_may_read() -> io::Result<()> {
    let world = World::new(Provider::Claude, "claude")?;
    let plugin = world.add_skill("pdf")?;
    let (_, turn, ran) = world.run()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    let args: Vec<_> = ran["args"].as_array().unwrap().iter().collect();
    // Beside the one for the files of the chat.
    let rule = format!("Read(/{plugin}/**)");
    let wanted = ["--allowedTools", &rule, "--plugin-dir", &plugin];
    assert!(args.windows(4).any(|args| args == wanted), "{args:?}");
    let about = fs::read_to_string(Path::new(&plugin).join(".claude-plugin/plugin.json"))?;
    assert_eq!(serde_json::from_str::<Value>(&about)?["name"], "ruca-bot");

    world.chats.remove_bot_skill(world.bot, "pdf")?;
    let (_, _, ran) = world.run()?;
    let args = ran["args"].to_string();
    assert!(
        !args.contains("--plugin-dir") && !args.contains("bot-skills"),
        "{args}"
    );
    Ok(())
}

#[test]
fn open_code_gets_the_skills_beside_the_folders_of_the_user_s_settings() -> io::Result<()> {
    let world = World::new(Provider::OpenCode, "opencode")?;
    let config = r#"{"model":"a/b","skills":{"paths":["./mine"]}}"#;
    fs::write(world.root.path().join("config"), config)?;
    let plugin = world.add_skill("pdf")?;
    let (_, turn, ran) = world.run()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    let given = ran["env"]["OPENCODE_CONFIG_CONTENT"].as_str().unwrap();
    let given: Value = serde_json::from_str(given)?;
    let paths = serde_json::json!(["./mine", format!("{plugin}/skills")]);
    assert_eq!(given["skills"]["paths"], paths);
    assert!(given["model"].is_null());

    // Without the user's folders they would be missing from the turn.
    fs::write(world.root.path().join("config"), "no JSON")?;
    let (_, turn, _) = world.run()?;
    let error = turn.error.unwrap();
    assert!(error.contains("opencode debug config"), "{error}");
    Ok(())
}

#[test]
fn a_turn_that_an_open_code_bot_starts_does_not_get_what_that_bot_has() -> io::Result<()> {
    let mut world = World::new(Provider::OpenCode, "opencode")?;
    fs::write(world.root.path().join("config"), "{}")?;
    world.add("files", program(key("TOKEN", "NOTES_KEY")))?;
    world.add_skill("pdf")?;
    let first = world.bot;
    let role = world.chats.bot(first)?.role;
    let folder = world.root.path().to_owned();
    let other = world
        .chats
        .register_bot(&folder, Provider::OpenCode, role)?;
    let name = "OPENCODE_CONFIG_CONTENT";
    for own in [None, Some(r#"{"model":"a/b"}"#)] {
        world.bot = first;
        let around = own.map_or(Value::Null, |own| serde_json::json!({ name: own }));
        let (_, turn, ran) = world.run_in(&around)?;
        assert_eq!(turn.state, "completed", "{turn:?}");
        assert!(ran["env"][name].as_str().unwrap().contains("bot-skills"));
        world.bot = other;
        let (_, turn, nested) = world.run_in(&ran["env"])?;
        assert_eq!(turn.state, "completed", "{turn:?}");
        assert_eq!(nested["env"].get(name).and_then(Value::as_str), own);
        assert!(!nested["env"].to_string().contains(VALUE));
    }
    Ok(())
}

#[test]
fn copilot_loads_the_skills_as_a_plugin() -> io::Result<()> {
    let world = World::new(Provider::Copilot, "copilot")?;
    let agent = world.root.path().join("bin/copilot");
    fs::write(agent, include_bytes!("fixtures/copilot.py"))?;
    let plugin = world.add_skill("pdf")?;
    let (_, turn, opened) = world.run()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    let args = serde_json::json!(["--acp", "--plugin-dir", plugin]);
    assert_eq!(opened["args"], args);
    Ok(())
}

#[test]
fn codex_loads_skills_for_this_process_without_asking_or_extending_access() -> io::Result<()> {
    let world = World::new(Provider::Codex, "codex")?;
    let root = world.root.path();
    fs::write(
        root.join("bin/codex"),
        include_bytes!("fixtures/codex-provider.py"),
    )?;
    let plugin = world.add_skill("pdf")?;
    let (_, turn, ran) = world.run()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    assert_eq!(
        ran["extraRoots"],
        serde_json::json!([format!("{plugin}/skills")])
    );
    let opened: Value = serde_json::from_str(&fs::read_to_string(root.join("opened"))?)?;
    assert_eq!(opened["params"]["approvalPolicy"], "never");
    assert!(opened["params"].get("sandbox").is_none());
    let sent = fs::read_to_string(root.join("ran"))?;
    for marker in ["policy", "no-roots"] {
        let file = root.join(marker);
        fs::write(&file, "on-request")?;
        let (_, turn, _) = world.run()?;
        assert_eq!(turn.state, "failed", "{turn:?}");
        assert_eq!(fs::read_to_string(root.join("ran"))?, sent);
        fs::remove_file(file)?;
    }
    Ok(())
}

#[test]
fn gemini_gets_bot_servers_over_acp_but_never_injects_skills_into_a_task() -> io::Result<()> {
    let world = World::new(Provider::Gemini, "gemini")?;
    let root = world.root.path();
    fs::write(
        root.join("bin/gemini"),
        include_bytes!("fixtures/gemini.py"),
    )?;
    fs::write(root.join("how.json"), r#"{"bot_tools":true}"#)?;
    world.add("files", program(key("AUTH", "NOTES_KEY")))?;
    world.add("notes", url(vec![]))?;
    world.add_skill("pdf")?;
    let (_, turn, ran) = world.run()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    let servers = ran["servers"].as_array().unwrap();
    assert!(
        servers
            .iter()
            .any(|s| s["name"] == "files" && s["env"][0]["value"] == VALUE)
    );
    assert!(
        servers
            .iter()
            .any(|s| s["name"] == "notes" && s["type"] == "http")
    );
    assert!(!world.kept());
    let sent = fs::read_to_string(root.join("reached"))?;
    assert!(!sent.contains("pdf") && !sent.contains("SKILL.md") && !sent.contains("name: x"));
    fs::write(
        root.join("how.json"),
        r#"{"bot_tools":true,"version":"0.67.0"}"#,
    )?;
    let (_, turn, _) = world.run()?;
    assert_eq!(turn.state, "failed", "{turn:?}");
    assert_eq!(fs::read_to_string(root.join("reached"))?, sent);
    Ok(())
}

#[test]
fn a_linked_project_plugin_is_private_to_one_turn() -> io::Result<()> {
    let world = World::new(Provider::Claude, "claude")?;
    let root = world.root.path().canonicalize()?;
    let project = root.join("project");
    let source = project.join(".claude/skills/team");
    fs::create_dir_all(&source)?;
    fs::write(
        source.join("SKILL.md"),
        "---\nname: team\ndescription: Test\n---\n",
    )?;
    ruca_workspace::Store::new(root.join("profile"))
        .add_as(&project, ruca_workspace::ProjectKind::Folder)?;
    world.add_skill("own")?;
    let review = world.chats.review_bot_project(world.bot, &project)?;
    world.chats.link_bot_project(&review)?;
    let (_, turn, ran) = world.run()?;
    assert_eq!(turn.state, "completed", "{turn:?}");
    assert_eq!(ran["skills"], serde_json::json!(["own", "team"]));
    let args = ran["args"].as_array().unwrap();
    let at = args.iter().position(|a| a == "--plugin-dir").unwrap();
    assert!(!Path::new(args[at + 1].as_str().unwrap()).exists());
    world.chats.unlink_bot_project(world.bot, &project)?;
    let (_, _, ran) = world.run()?;
    assert_eq!(ran["skills"], serde_json::json!(["own"]));
    assert!(source.join("SKILL.md").is_file());
    Ok(())
}

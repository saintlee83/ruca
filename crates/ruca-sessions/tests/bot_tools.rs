//! A bot's own MCP servers, from the saved tool to the agent a turn starts and its servers.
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
use std::{fs, io, os::unix::fs::PermissionsExt, path::Path, process::Command};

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
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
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

    /// Runs one task of the bot and gives its chat, its turn and what its agent wrote down.
    fn run(&self) -> io::Result<(Uuid, Turn, Value)> {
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

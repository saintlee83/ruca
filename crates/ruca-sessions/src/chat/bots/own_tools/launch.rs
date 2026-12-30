//! How a turn's agent gets the bot's servers and skills: for this one process, never through a
//! settings file.
//!
//! A value travels in a variable of the agent's environment. The command line names only that
//! variable, because every program on the computer can read it.
use super::{super::own_skills, Server, Tool};
use crate::chat::{
    Chats, Conversation, Provider, Stdio, Uuid,
    delegation::Agent,
    invalid,
    mcp_servers::{self, Status},
    opencode,
};
use serde_json::{Map, Value, json};
use std::{
    env,
    ffi::OsStr,
    io::{self, Read},
    path::PathBuf,
    process::Command,
    sync::OnceLock,
};

/// What this is the start of never reaches an agent unless this turn sets it.
pub(in crate::chat) const PREFIX: &str = "RUCA_BOT_TOOL_";
/// Before a variable that the worker gets from the user's login shell.
const SHELL: &str = "RUCA_BOT_TOOL_SHELL_";
/// Where OpenCode reads a config from its environment.
const INLINE: &str = "OPENCODE_CONFIG_CONTENT";
/// What `INLINE` was before this turn put the bot's tools and skills in it.
const OWN: &str = "RUCA_BOT_TOOL_OWN_CONFIG";
/// Starts a server with its own names for the values: `KEY=VARIABLE … -- program argument …`.
const WORKER: &str = "__ruca_bot_tool_v1";

/// The values this worker's turn has, for `scrub`.
static VALUES: OnceLock<Vec<String>> = OnceLock::new();

/// `text` without the values of this turn's tools, which a server's error can repeat.
pub(in crate::chat) fn scrub(text: &str) -> String {
    let values = VALUES.get().into_iter().flatten();
    // A shorter one is hardly a secret, and would take words apart.
    values
        .filter(|value| value.len() >= 6)
        .fold(text.to_owned(), |text, value| {
            text.replace(value, "[hidden]")
        })
}

/// A turn that the agent of an OpenCode bot starts, in its shell, inherits that bot's config. The
/// tools and skills in it are not for this turn's agent.
pub(in crate::chat) fn without_another_bots(cmd: &mut Command) {
    match env::var_os(OWN) {
        Some(own) if own.is_empty() => cmd.env_remove(INLINE),
        Some(own) => cmd.env(INLINE, own),
        None => cmd,
    };
}

fn value(variable: &str) -> Option<String> {
    let value = env::var_os(format!("{SHELL}{variable}")).or_else(|| env::var_os(variable))?;
    value.into_string().ok().filter(|value| !value.is_empty())
}

struct Ready {
    tool: Tool,
    /// Each header or variable of the server with its value.
    values: Vec<(String, String)>,
}

#[derive(Default)]
pub(in crate::chat) struct Launch {
    ready: Vec<Ready>,
    pub left_out: Vec<mcp_servers::Server>,
    /// The folder of the bot's skills, if it has any.
    pub skills: Option<PathBuf>,
    /// A private copy of the bot's and linked projects' skills, until the
    /// agent has closed its input and finished this turn.
    _projects: Option<tempfile::TempDir>,
}

fn left_out(name: &str, why: String) -> mcp_servers::Server {
    mcp_servers::Server {
        name: name.to_owned(),
        status: Status::Failed,
        source: None,
        tools: None,
        error: Some(why),
    }
}

/// A server's value for `key`, or why it has none.
fn given(remote: bool, key: &str, variable: &str, value: Option<String>) -> Result<String, String> {
    let value = value.ok_or_else(|| format!("{variable} is not set"))?;
    if !remote {
        return Ok(value);
    }
    let value = value.trim();
    if value.contains(char::is_control) {
        return Err(format!("{variable} does not fit in a header"));
    }
    // Such a variable mostly holds the bare token.
    if key.eq_ignore_ascii_case("authorization") && !value.contains(' ') {
        return Ok(format!("Bearer {value}"));
    }
    Ok(value.to_owned())
}

impl Launch {
    fn new(tools: Vec<Tool>, value: impl Fn(&str) -> Option<String>) -> Self {
        let mut launch = Self::default();
        for tool in tools {
            let (remote, rows) = match &tool.server {
                Server::Url { headers, .. } => (true, headers),
                Server::Command { env, .. } => (false, env),
            };
            let values = rows.iter().map(|row| {
                let value = given(remote, &row.key, &row.variable, value(&row.variable))?;
                Ok((row.key.clone(), value))
            });
            match values.collect() {
                Ok(values) => launch.ready.push(Ready { tool, values }),
                Err(why) => launch.left_out.push(left_out(&tool.name, why)),
            }
        }
        launch
    }

    /// Claude replaces `${NAME}` in every text of its config, so an argument that has one goes
    /// through a variable too.
    pub fn claude(&self, cmd: &mut Command) -> io::Result<()> {
        if let Some(skills) = &self.skills {
            own_skills::claude(cmd, skills)?;
        }
        if self.ready.is_empty() {
            return Ok(());
        }
        let mut held = Held::default();
        let mut servers = Map::new();
        for Ready { tool, values } in &self.ready {
            let values = values.iter();
            let values: Map<_, _> = values
                .map(|(key, value)| (key.clone(), held.reference(value)))
                .collect();
            let mut text = |text: &str| match text.contains("${") {
                true => held.reference(text),
                false => text.into(),
            };
            let server = match &tool.server {
                Server::Url { url, .. } => {
                    json!({"type":"http","url":text(url),"headers":values})
                }
                Server::Command { command, args, .. } => {
                    let argv = start(command, args)?;
                    let argv: Vec<_> = argv.iter().map(|arg| text(arg)).collect();
                    json!({"type":"stdio","command":argv[0],"args":argv[1..],"env":values})
                }
            };
            servers.insert(tool.name.clone(), server);
        }
        cmd.envs(held.0);
        // It takes every word up to the next option.
        cmd.arg("--mcp-config")
            .arg(json!({"mcpServers":servers}).to_string());
        Ok(())
    }

    /// The options for `codex exec` and `codex app-server`. Codex gives a server only the
    /// variables named to it, under their own names, which `WORKER` turns into the server's.
    fn codex(&self) -> io::Result<(Vec<String>, Held)> {
        let mut held = Held::default();
        let mut args = Vec::new();
        for Ready { tool, values } in &self.ready {
            let key = |key: &str| format!("mcp_servers.{}.{key}", tool.name);
            let named: Vec<_> = values
                .iter()
                .map(|(key, value)| (key.as_str(), held.hold(value)))
                .collect();
            match &tool.server {
                Server::Url { url, .. } => {
                    args.push(format!("{}={}", key("url"), toml(url)));
                    if !named.is_empty() {
                        let headers = named.iter();
                        let headers: Vec<_> = headers
                            .map(|(header, variable)| {
                                format!("{}={}", toml(header), toml(variable))
                            })
                            .collect();
                        args.push(format!(
                            "{}={{{}}}",
                            key("env_http_headers"),
                            headers.join(",")
                        ));
                    }
                }
                Server::Command {
                    command, args: own, ..
                } => {
                    let argv = if named.is_empty() {
                        start(command, own)?
                    } else {
                        wrapped(&named, command, own)?
                    };
                    let list = |texts: &mut dyn Iterator<Item = &str>| {
                        format!("[{}]", texts.map(toml).collect::<Vec<_>>().join(","))
                    };
                    args.push(format!("{}={}", key("command"), toml(&argv[0])));
                    let rest = &mut argv[1..].iter().map(String::as_str);
                    args.push(format!("{}={}", key("args"), list(rest)));
                    if !named.is_empty() {
                        let names = &mut named.iter().map(|(_, variable)| variable.as_str());
                        args.push(format!("{}={}", key("env_vars"), list(names)));
                    }
                }
            }
        }
        // Codex writes its variables to a file for the shell commands it runs.
        for (variable, _) in &held.0 {
            args.push(format!("shell_environment_policy.set.{variable}=\"\""));
        }
        let args = args
            .into_iter()
            .flat_map(|arg| ["--config".to_owned(), arg]);
        Ok((args.collect(), held))
    }

    /// Server names given to the agent for this turn. Keep the configuration private.
    pub fn server_names(&self) -> Vec<String> {
        self.ready
            .iter()
            .map(|ready| ready.tool.name.clone())
            .collect()
    }

    /// OpenCode takes a config from its environment and puts it over its files.
    pub fn open_code(&self, agent: &Agent, cmd: &mut Command, first: bool) -> io::Result<()> {
        if self.ready.is_empty() && self.skills.is_none() {
            return Ok(());
        }
        let mut folders = vec![];
        if let Some(skills) = &self.skills {
            // OpenCode 1 takes only the list in this config, OpenCode 2 also those in its files.
            if first {
                folders = opencode::skill_folders(agent)?;
            }
            folders.push(own_skills::text(&skills.join(own_skills::SKILLS))?.to_owned());
        }
        let own = cmd.get_envs().find(|(name, _)| *name == INLINE);
        let own = match own {
            Some((_, own)) => own.map(OsStr::to_owned),
            None => env::var_os(INLINE),
        };
        let config = own.unwrap_or_default().into_string().unwrap_or_default();
        cmd.env(INLINE, self.open_code_config(&config, first, &folders)?);
        cmd.env(OWN, config);
        Ok(())
    }

    fn open_code_config(&self, own: &str, first: bool, skills: &[String]) -> io::Result<String> {
        // OpenCode replaces `{env:NAME}` and `{file:PATH}` in the text before it reads the JSON.
        // This stands for the brace of ours, and no text can have it.
        const BRACE: char = '\u{fdd0}';
        let plain = |text: &str| Value::from(text.replace('{', &BRACE.to_string()));
        let refused = || {
            invalid(
                "This bot's tools and skills cannot be added: OPENCODE_CONFIG_CONTENT is not a plain JSON object. Correct or unset it, then send the message again.",
            )
        };
        let mut config: Value = match own.trim() {
            "" => json!({}),
            own => serde_json::from_str(own).map_err(|_| refused())?,
        };
        let mut place = config.as_object_mut().ok_or_else(refused)?;
        if !skills.is_empty() {
            let skills = skills.iter().map(|folder| plain(folder));
            if first {
                let own = place.entry("skills").or_insert_with(|| json!({}));
                let own = own.as_object_mut().ok_or_else(refused)?;
                own.insert("paths".into(), skills.collect());
            } else {
                let own = place.entry("skills").or_insert_with(|| json!([]));
                own.as_array_mut().ok_or_else(refused)?.extend(skills);
            }
        }
        let path: &[&str] = if first { &["mcp"] } else { &["mcp", "servers"] };
        for part in path {
            let next = place.entry(*part).or_insert_with(|| json!({}));
            place = next.as_object_mut().ok_or_else(refused)?;
        }
        for Ready { tool, values } in &self.ready {
            let values = values.iter();
            let values: Map<_, _> = values
                .map(|(key, value)| (key.clone(), plain(value)))
                .collect();
            let mut server = match &tool.server {
                Server::Url { url, .. } => {
                    json!({"type":"remote","url":plain(url),"headers":values})
                }
                Server::Command { command, args, .. } => {
                    let argv = start(command, args)?;
                    let argv: Vec<_> = argv.iter().map(|arg| plain(arg)).collect();
                    json!({"type":"local","command":argv,"environment":values})
                }
            };
            if first {
                server["enabled"] = true.into();
            }
            place.insert(tool.name.clone(), server);
        }
        Ok(config.to_string().replace(BRACE, "\\u007b"))
    }

    /// For an agent client protocol session, which is opened over the agent's input.
    pub fn acp(&self) -> io::Result<Vec<Value>> {
        let server = |Ready { tool, values }: &Ready| {
            let values = values.iter();
            let values: Vec<_> = values
                .map(|(name, value)| json!({"name":name,"value":value}))
                .collect();
            let name = &tool.name;
            Ok(match &tool.server {
                Server::Url { url, .. } => {
                    json!({"type":"http","name":name,"url":url,"headers":values})
                }
                Server::Command { command, args, .. } => {
                    let argv = start(command, args)?;
                    json!({"name":name,"command":argv[0],"args":argv[1..],"env":values})
                }
            })
        };
        self.ready.iter().map(server).collect()
    }
}

/// The variables this turn's agent gets, with their values.
#[derive(Default)]
struct Held(Vec<(String, String)>);

impl Held {
    fn hold(&mut self, value: &str) -> String {
        let name = format!("{PREFIX}{}", self.0.len());
        self.0.push((name.clone(), value.to_owned()));
        name
    }

    fn reference(&mut self, value: &str) -> Value {
        format!("${{{}}}", self.hold(value)).into()
    }
}

/// A TOML string. JSON writes one the same way, except for the one control character it leaves.
fn toml(text: &str) -> String {
    Value::from(text).to_string().replace('\u{7f}', "\\u007f")
}

/// The program and its arguments. On Windows npm's programs are scripts, which not every agent
/// can start, so `WORKER` does.
fn start(command: &str, args: &[String]) -> io::Result<Vec<String>> {
    if cfg!(windows) {
        return wrapped(&[], command, args);
    }
    Ok([&[command.to_owned()], args].concat())
}

fn wrapped(named: &[(&str, String)], command: &str, args: &[String]) -> io::Result<Vec<String>> {
    let own = ruca_workspace::program::path()?
        .into_os_string()
        .into_string();
    let own = own.map_err(|_| invalid("Ruca's own path cannot be given to an agent"))?;
    let mut argv = vec![own, WORKER.to_owned()];
    argv.extend(named.iter().map(|(key, from)| format!("{key}={from}")));
    argv.extend(["--".to_owned(), command.to_owned()]);
    argv.extend_from_slice(args);
    Ok(argv)
}

/// Whether this process was started as `WORKER`. It then becomes the server.
pub(crate) fn run_if_requested() -> bool {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(WORKER)) {
        return false;
    }
    let mut set = Vec::new();
    for arg in args.by_ref().take_while(|arg| arg != "--") {
        if let Some((key, from)) = arg.to_str().and_then(|arg| arg.split_once('=')) {
            set.push((key.to_owned(), from.to_owned()));
        }
    }
    let Some(program) = args.next() else {
        std::process::exit(2)
    };
    #[cfg(windows)]
    let program = ruca_terminal::agents::find_program(&program).unwrap_or(program.into());
    let mut server = Command::new(&program);
    server.args(args);
    for (key, from) in set {
        server.env_remove(&from);
        if let Some(value) = env::var_os(&from) {
            server.env(key, value);
        }
    }
    let error = become_server(server);
    eprintln!("ruca: {} could not be started: {error}", program.display());
    std::process::exit(1)
}

#[cfg(unix)]
fn become_server(mut server: Command) -> io::Error {
    std::os::unix::process::CommandExt::exec(&mut server)
}

#[cfg(windows)]
fn become_server(mut server: Command) -> io::Error {
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    std::os::windows::process::CommandExt::creation_flags(&mut server, CREATE_NO_WINDOW);
    // Whatever the server started ends with this process.
    match crate::bind_process_tree().and_then(|()| server.status()) {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    }
}

/// The server Codex refuses to add to its own config: it joins a server to the one it has under
/// that name, and a URL and a command do not go together.
fn refused(said: &str) -> Option<&str> {
    let (_, rest) = said.split_once("is not supported for ")?;
    let (_, name) = rest.split_once("`mcp_servers.")?;
    name.split(['`', '.']).next()
}

impl Chats {
    /// The variables of `turn`'s tools as the login shell has them, for its worker.
    pub(in crate::chat) fn lent_to_tools<V: Clone>(
        &self,
        turn: Uuid,
        shell: impl Fn(&str) -> Option<V>,
    ) -> io::Result<Vec<(String, V)>> {
        let tools = self.turn_tools(turn)?;
        let names = tools.iter().flat_map(Tool::variables);
        Ok(names
            .filter_map(|name| Some((format!("{SHELL}{name}"), shell(name)?)))
            .collect())
    }

    pub(in crate::chat) fn tools_of_turn(&self, turn: Uuid) -> io::Result<Launch> {
        let mut launch = Launch::new(self.turn_tools(turn)?, value);
        launch.skills = self.skills_of_turn(turn)?;
        if let Some(plugin) = self.project_skills_for_turn(turn, launch.skills.as_deref())? {
            launch.skills = Some(plugin.path().to_owned());
            launch._projects = Some(plugin);
        }
        let secrets = launch.ready.iter().flat_map(|ready| &ready.values);
        // Without the scheme too: a server repeats either.
        let secrets =
            secrets.flat_map(|(_, value)| [Some(value.as_str()), value.strip_prefix("Bearer ")]);
        let secrets = secrets.flatten().map(str::to_owned).collect();
        let _ = VALUES.set(secrets);
        Ok(launch)
    }

    /// `launch` as options for Codex, whose variables `cmd` gets. As in Orca, a server that Codex
    /// cannot join to its own of the same name is left out, and Codex's own runs.
    pub(in crate::chat) fn codex_tools(
        &self,
        chat: &Conversation,
        agent: &Agent,
        cmd: &mut Command,
        launch: &mut Launch,
    ) -> io::Result<Vec<String>> {
        while !launch.ready.is_empty() {
            let (args, held) = launch.codex()?;
            // Any command reads the config. This one does nothing else, and asks nobody.
            let mut check = agent.command();
            check.args(["features", "list"]).args(&args);
            check
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            let mut check = match chat.account {
                Some(_) => self.spawn_with_account(chat.id, Provider::Codex, &mut check)?,
                None => check.spawn()?,
            };
            let mut said = String::new();
            let read = check
                .stderr
                .take()
                .expect("it is piped")
                .read_to_string(&mut said);
            check.wait()?;
            let clash = read.ok().and_then(|_| refused(&said));
            let clash =
                clash.and_then(|name| launch.ready.iter().position(|r| r.tool.name == name));
            let Some(clash) = clash else {
                cmd.envs(held.0);
                return Ok(args);
            };
            let name = launch.ready.remove(clash).tool.name;
            let why = "Codex has a server of this name that starts another way. Rename this tool";
            launch.left_out.push(left_out(&name, why.into()));
        }
        Ok(vec![])
    }
}

#[cfg(test)]
mod tests;

//! The models an installed agent offers, asked as Orca asks: by a request that starts no
//! conversation. Copilot lists its own only inside a session, so it opens one that is removed again.
use super::{
    Chats, Command, Provider, Stdio, Uuid, claude as claude_code, copilot, invalid, opencode,
    options::validate_model, schedule::precheck::ended, shell_env,
};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

mod session;
use session::Session;

const LIMIT: Duration = Duration::from_secs(15);
/// Copilot connects its servers before a session is open.
const COPILOT_LIMIT: Duration = Duration::from_secs(45);
/// How long an agent that has answered gets to end by itself: Codex saves its model cache then.
const GRACE: Duration = Duration::from_millis(1500);
const OUTPUT: usize = 32 * 1024 * 1024;
const MODELS: usize = 1000;
const LABEL_CHARS: usize = 80;

/// The name the agent's `--model` takes, and the label shown.
pub type Listed = (String, String);

/// Claude's own name for its default model.
pub const CLAUDE_DEFAULT: &str = "default";

/// An agent's program with the variables the owner set for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Program {
    pub executable: PathBuf,
    pub env: Vec<(String, String)>,
}

/// Whether `provider` can say its models without a conversation.
pub fn lists_models(provider: Provider) -> bool {
    matches!(
        provider,
        Provider::Claude
            | Provider::Codex
            | Provider::OpenCode
            | Provider::Copilot
            | Provider::Gemini
    )
}

impl Chats {
    /// Asks `program`, or else the one chats run, for its models. With `bound`, a conversation
    /// that has a provider account, that account is asked.
    pub fn agent_models(
        &self,
        provider: Provider,
        program: Option<&Program>,
        bound: Option<Uuid>,
    ) -> io::Result<Vec<Listed>> {
        let limit = match provider {
            Provider::Copilot => COPILOT_LIMIT,
            _ => LIMIT,
        };
        self.models_within(provider, program, bound, None, limit)
    }

    /// The reasoning efforts Copilot offers for `model`.
    pub fn copilot_efforts(
        &self,
        program: Option<&Program>,
        model: &str,
    ) -> io::Result<Vec<Listed>> {
        self.models_within(Provider::Copilot, program, None, Some(model), COPILOT_LIMIT)
    }

    /// The reasoning efforts Claude names for `model`, which can be [`CLAUDE_DEFAULT`], and
    /// [`claude_code::FAST`] last where the model has the fast mode.
    pub fn claude_efforts(
        &self,
        program: Option<&Program>,
        bound: Option<Uuid>,
        model: &str,
    ) -> io::Result<Vec<Listed>> {
        self.models_within(Provider::Claude, program, bound, Some(model), LIMIT)
    }

    fn models_within(
        &self,
        provider: Provider,
        program: Option<&Program>,
        bound: Option<Uuid>,
        effort_of: Option<&str>,
        limit: Duration,
    ) -> io::Result<Vec<Listed>> {
        let exe = match program {
            Some(program) => program.executable.clone(),
            None => provider.executable()?,
        };
        let until = Instant::now() + limit;
        let mut session = match provider {
            Provider::Copilot => Some(Session::new()?),
            _ => None,
        };
        let mut start = |args: &[&str]| {
            let mut cmd = Command::new(&exe);
            shell_env::lend(&mut cmd, bound.is_none());
            // Never in a workspace: OpenCode runs the plugins of the project it starts in, and a
            // look at a picker must not run a project's code. So the project's own models are not
            // listed.
            cmd.current_dir(&self.store.root)
                .args(args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            if let Some(program) = program {
                cmd.envs(program.env.iter().map(|(name, value)| (name, value)));
            }
            // It lists what it knows then, instead of opening a sign-in.
            if provider == Provider::Gemini {
                cmd.env("NO_BROWSER", "true");
            }
            // OpenCode 1 takes it for its folder, whatever folder it is started in.
            cmd.env_remove("PWD");
            if let Some(session) = &mut session {
                session.prepare(&mut cmd);
            }
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(
                &mut cmd,
                windows_sys::Win32::System::Threading::CREATE_NO_WINDOW,
            );
            let child = match bound {
                Some(chat) => self.spawn_with_account(chat, provider, &mut cmd)?,
                None => cmd.spawn()?,
            };
            Asked::new(child, until)
        };
        let mut version_2 = false;
        let mut agent = match provider {
            // Hooks, servers and the project's own settings stay out: nobody chose to run them.
            Provider::Claude => {
                let mut args = vec![
                    "--print",
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--no-session-persistence",
                    "--strict-mcp-config",
                    "--setting-sources",
                    "user",
                    "--settings",
                    r#"{"disableAllHooks":true}"#,
                ];
                // It lists one that its picker does not have only when it is to run it.
                if let Some(model) = effort_of.filter(|model| *model != CLAUDE_DEFAULT) {
                    args.extend(["--model", model]);
                }
                start(&args)
            }
            Provider::Codex => start(&[
                "-c",
                "approval_policy=never",
                "-c",
                "features.plugins=false",
                "app-server",
            ]),
            Provider::OpenCode => {
                let said = start(&["--version"])?.line()?;
                version_2 = match said.as_deref().and_then(copilot::read_version) {
                    Some(version) => version.0 >= 2,
                    None => exe.file_stem().is_some_and(|name| name == "opencode2"),
                };
                start(if version_2 {
                    &["api", "--standalone", "model.list"]
                } else {
                    &["models"]
                })
            }
            Provider::Copilot => {
                let asked = start(&["--version"])?;
                let mut version = None;
                while version.is_none()
                    && let Some(line) = asked.line()?
                {
                    version = copilot::read_version(&line);
                }
                copilot::old_enough(version.ok_or_else(|| {
                    invalid("Could not read the version of the installed Copilot CLI")
                })?)?;
                start(&["--acp"])
            }
            // Its own list since 0.67.0, the one its sessions name too. It opens none for that,
            // loads no extension and, without a sign-in, tells what it knows by itself. An older
            // one refuses the flag.
            Provider::Gemini => start(&["--list-models", "--output-format", "json"]),
            Provider::Unsupported => return Err(invalid("This agent cannot list its models")),
        }?;
        agent.session = session;
        let rows = match provider {
            Provider::Claude => claude(&mut agent, effort_of)?,
            Provider::Codex => codex(&mut agent)?,
            Provider::Copilot => session::list(&mut agent, effort_of)?,
            Provider::Gemini => gemini(&mut agent)?,
            _ => open_code(&mut agent, version_2)?,
        };
        // Claude may be renewing its sign-in in the background, and one that ends before it has
        // saved the new token is signed out. It keeps the rest of its time.
        let stay = if provider == Provider::Claude {
            until
        } else {
            Instant::now()
        };
        thread::Builder::new().spawn(move || agent.dismiss(stay))?;
        Ok(offered(provider, rows))
    }
}

/// What the agent said is text from outside: only names it could be given, and short labels.
fn offered(provider: Provider, rows: Vec<Listed>) -> Vec<Listed> {
    let mut kept: Vec<Listed> = Vec::new();
    for (id, label) in rows {
        if kept.len() == MODELS {
            break;
        }
        if validate_model(provider, &id).is_err() || kept.iter().any(|(known, _)| *known == id) {
            continue;
        }
        let label: String = label
            .chars()
            .filter(|c| {
                // Marks that hide or reorder text pass as printable.
                !c.is_control()
                    && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                        | '\u{2060}'..='\u{2069}' | '\u{feff}')
            })
            .take(LABEL_CHARS)
            .collect();
        let label = match label.trim() {
            "" => id.clone(),
            label if kept.iter().any(|(_, taken)| taken == label) => format!("{label} ({id})"),
            label => label.to_owned(),
        };
        kept.push((id, label));
    }
    kept
}

fn row(id: &Value, label: &Value) -> Option<Listed> {
    let id = id.as_str()?.to_owned();
    Some((id, label.as_str().unwrap_or_default().to_owned()))
}

/// The list behind Claude's own picker, or what the model `effort_of` in it can be given. A
/// version without the request answers with an error.
fn claude(agent: &mut Asked, effort_of: Option<&str>) -> io::Result<Vec<Listed>> {
    const ID: &str = "ruca-models";
    agent.say(&json!({"type":"control_request","request_id":ID,
        "request":{"subtype":"list_models"}}))?;
    let answer = agent
        .answer(|v| v["type"] == "control_response" && v["response"]["request_id"] == ID)?
        ["response"]
        .take();
    let models = answer["response"]["models"]
        .as_array()
        .filter(|_| answer["subtype"] == "success")
        .ok_or_else(|| invalid("This Claude Code cannot list its models"))?;
    if let Some(model) = effort_of {
        return claude_choices(models, model)
            .ok_or_else(|| invalid("Claude Code did not list this model"));
    }
    Ok(models
        .iter()
        // Its own default is the picker's first row already.
        .filter(|m| m["value"] != "default" && m["disabled"] != true)
        .filter_map(|m| row(&m["value"], &m["displayName"]))
        .collect())
}

fn claude_choices(models: &[Value], model: &str) -> Option<Vec<Listed>> {
    let named = |name: &str| {
        let by = |key: &str| models.iter().find(|row| row[key] == name);
        by("value").or_else(|| by("resolvedModel"))
    };
    let row = named(model).or_else(|| named(model.strip_suffix("[1m]")?))?;
    let levels = row["supportedEffortLevels"].as_array();
    let efforts = claude_code::EFFORTS.iter().filter(|(level, _)| {
        row["supportsEffort"] == true
            && levels.is_none_or(|levels| levels.iter().any(|known| known == level))
    });
    let fast = (row["supportsFastMode"] == true).then_some(&(claude_code::FAST, "Fast mode"));
    let choices = efforts.chain(fast);
    Some(
        choices
            .map(|(id, label)| (id.to_string(), label.to_string()))
            .collect(),
    )
}

/// `model/list` of the app server, page by page.
fn codex(agent: &mut Asked) -> io::Result<Vec<Listed>> {
    let mut last = 0;
    let mut request = |agent: &mut Asked, method: &str, params: Value| -> io::Result<Value> {
        last += 1;
        agent.say(&json!({"id":last,"method":method,"params":params}))?;
        let mut answer = agent.answer(|v| v["id"] == last && v["method"].is_null())?;
        match answer["error"]["message"].as_str() {
            Some(said) => Err(io::Error::other(format!("Codex: {said}"))),
            None => Ok(answer["result"].take()),
        }
    };
    let client = json!({"name":"ruca","title":"Ruca","version":env!("CARGO_PKG_VERSION")});
    request(agent, "initialize", json!({"clientInfo":client}))?;
    agent.say(&json!({"method":"initialized"}))?;
    let mut rows = Vec::new();
    let mut cursor = Value::Null;
    for _ in 0..20 {
        let params = json!({"limit":100,"includeHidden":false,"cursor":cursor});
        let page = request(agent, "model/list", params)?;
        let models = page["data"]
            .as_array()
            .ok_or_else(|| invalid("Codex sent an invalid model list"))?;
        let shown = models.iter().filter(|m| m["hidden"] != true);
        rows.extend(shown.filter_map(|m| row(&m["model"], &m["displayName"])));
        cursor = page["nextCursor"].clone();
        if !cursor.is_string() {
            break;
        }
    }
    Ok(rows)
}

/// `provider/model` for each model: a line each, or the API's list in OpenCode 2, whose other
/// commands can start a server that stays.
fn open_code(agent: &mut Asked, version_2: bool) -> io::Result<Vec<Listed>> {
    let said = agent
        .said()?
        .ok_or_else(|| invalid("OpenCode could not list its models"))?;
    let names: Vec<String> = if version_2 {
        let list: Value = serde_json::from_str(&said)?;
        let models = list["data"].as_array().into_iter().flatten();
        models.filter_map(opencode::named).collect()
    } else {
        let lines = said.lines().map(str::trim);
        lines
            .filter(|l| l.contains('/'))
            .map(str::to_owned)
            .collect()
    };
    Ok(names.into_iter().map(|id| (id.clone(), id)).collect())
}

/// The models behind Gemini's own `/model`, after whatever it warns of first.
fn gemini(agent: &mut Asked) -> io::Result<Vec<Listed>> {
    let said = agent.said()?.ok_or_else(|| {
        invalid("Gemini CLI could not list its models. That needs version 0.67.0 or later")
    })?;
    let start = said.lines().position(|line| line.trim_end() == "[");
    let list: Vec<_> = said.lines().skip(start.unwrap_or_default()).collect();
    let list = list.join("\n");
    let mut list = serde_json::Deserializer::from_str(&list).into_iter::<Vec<Value>>();
    let list = list.next().transpose()?.unwrap_or_default();
    Ok(list
        .iter()
        .filter_map(|model| row(&model["modelId"], &model["name"]))
        .collect())
}

/// A running agent. Dropping it stops the agent with all it started.
struct Asked {
    child: Child,
    input: Option<ChildStdin>,
    lines: mpsc::Receiver<io::Result<String>>,
    until: Instant,
    stopped: bool,
    #[cfg(windows)]
    _tree: std::os::windows::io::OwnedHandle,
    /// Last, so that it is removed once the agent has ended.
    session: Option<Session>,
}

impl Asked {
    fn new(mut child: Child, until: Instant) -> io::Result<Self> {
        // shortcut: what the agent starts before it is in the job outlives it. Start it
        // suspended if an agent ever does that so early.
        #[cfg(windows)]
        let tree = match crate::worker::process_tree(
            std::os::windows::io::AsRawHandle::as_raw_handle(&child),
        ) {
            Ok(tree) => tree,
            Err(error) => {
                let _ = child.kill();
                return Err(error);
            }
        };
        let input = child.stdin.take();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (send, lines) = mpsc::channel();
        let agent = Self {
            child,
            input,
            lines,
            until,
            stopped: false,
            #[cfg(windows)]
            _tree: tree,
            session: None,
        };
        thread::Builder::new().spawn(move || {
            let mut left = OUTPUT;
            loop {
                let mut line = Vec::new();
                let read = output
                    .by_ref()
                    .take(left as u64 + 1)
                    .read_until(b'\n', &mut line);
                let line = match read {
                    Ok(0) => return,
                    Ok(n) if n > left => Err(invalid("The agent's model list is too long")),
                    Ok(n) => {
                        left -= n;
                        Ok(String::from_utf8_lossy(&line).into_owned())
                    }
                    Err(error) => Err(error),
                };
                let failed = line.is_err();
                if send.send(line).is_err() || failed {
                    return;
                }
            }
        })?;
        Ok(agent)
    }

    fn say(&mut self, message: &Value) -> io::Result<()> {
        let input = self.input.as_mut().unwrap();
        writeln!(input, "{message}")?;
        input.flush()
    }

    /// The next line, or none at the end of the output.
    fn line(&self) -> io::Result<Option<String>> {
        let left = self.until.saturating_duration_since(Instant::now());
        match self.lines.recv_timeout(left) {
            Ok(line) => line.map(Some),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(None),
            Err(mpsc::RecvTimeoutError::Timeout) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The agent took too long to list its models",
            )),
        }
    }

    fn answer(&self, wanted: impl Fn(&Value) -> bool) -> io::Result<Value> {
        while let Some(line) = self.line()? {
            if let Ok(value) = serde_json::from_str(&line)
                && wanted(&value)
            {
                return Ok(value);
            }
        }
        Err(invalid("The agent ended before it listed its models"))
    }

    /// All that an agent says which is not told anything, or none if it failed.
    fn said(&mut self) -> io::Result<Option<String>> {
        self.input = None;
        let mut said = String::new();
        while let Some(line) = self.line()? {
            said.push_str(&line);
        }
        self.wait(self.until);
        Ok(self.stop()?.success().then_some(said))
    }

    fn wait(&mut self, until: Instant) {
        while matches!(ended(&mut self.child), Ok(false)) && Instant::now() < until {
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn dismiss(mut self, stay: Instant) {
        self.wait(stay);
        self.input = None;
        self.wait(Instant::now() + GRACE);
    }

    fn stop(&mut self) -> io::Result<std::process::ExitStatus> {
        self.stopped = true;
        // SAFETY: the agent leads this group and is not reaped yet.
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.child.id() as i32), libc::SIGKILL);
        }
        let _ = self.child.kill();
        self.child.wait()
    }
}

impl Drop for Asked {
    fn drop(&mut self) {
        if !self.stopped {
            let _ = self.stop();
        }
    }
}

#[cfg(all(test, unix))]
mod tests;

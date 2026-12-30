//! OpenCode by `opencode run`. Version 2 has a server for each run (`--standalone`) and an `api`
//! command, version 1 neither. Both print the same events.
use super::{delegation::Agent, *};
use indexmap::IndexMap;
use serde_json::Value;

pub(super) fn session_id(id: &str) -> bool {
    id.strip_prefix("ses_").is_some_and(|s| {
        (1..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

/// Whether it says it is OpenCode 1, and whether its server speaks as `opencode_server` expects.
/// The name does not tell: both are installed as `opencode`.
pub(super) fn is_first(agent: &Agent) -> io::Result<(bool, bool)> {
    let version = copilot::ask_version(&mut agent.command())?;
    // An earlier server names the session of a message part elsewhere, and the first ones take
    // no password.
    Ok(version.map_or((false, false), |version| {
        (version.0 < 2, version.0 < 2 && version >= (1, 4, 0))
    }))
}

/// Completes the command that sends a turn, to OpenCode 1 if `first`.
pub(super) fn command(
    agent: &Agent,
    cmd: &mut Command,
    first: bool,
    cwd: &Path,
    previous: Option<&str>,
) -> io::Result<()> {
    if !first && let Some(id) = previous {
        // OpenCode 2 creates a session when --session names an unknown ID. Check the local
        // session metadata before handing the CLI a prompt meant for an existing conversation.
        let param = format!("sessionID={id}");
        let session = api(agent, cwd, &["session.get", "--param", &param], 256 * 1024)?;
        if session.is_none_or(|v| v["data"]["id"] != id) {
            return Err(invalid("saved OpenCode session is unavailable"));
        }
    }
    cmd.arg("run");
    if !first {
        cmd.arg("--standalone");
    }
    cmd.args(["--format", "json"]);
    if let Some(id) = previous {
        if first {
            // A turn over the server let the session ask questions. Here nobody would see one, and
            // the run would wait on: without a client name it knows, OpenCode leaves the tool out.
            cmd.env("OPENCODE_CLIENT", "ruca")
                .env("OPENCODE_ENABLE_QUESTION_TOOL", "0");
        }
        cmd.args(["--session", id]);
    }
    Ok(())
}

/// Why OpenCode 1 ended without an answer, when it said so only in its diagnostics.
pub(super) fn ended(diagnostics: &str) -> Option<io::Error> {
    diagnostics.lines().rev().map(str::trim).find_map(|line| {
        if line == "Error: Session not found" {
            return Some(invalid("saved OpenCode session is unavailable"));
        }
        let asked = line.strip_prefix("! permission requested: ")?;
        let asked = asked.strip_suffix("; auto-rejecting")?;
        Some(io::Error::other(format!(
            "OpenCode stopped because it needs permission for {asked}, and a chat cannot give it. \
             Allow it in OpenCode's own settings, then send the message again"
        )))
    })
}

/// What OpenCode 1 prints for `args`; none when it refuses or says more than `limit` bytes.
fn printed(agent: &Agent, args: &[&str], limit: u64) -> io::Result<Option<String>> {
    // It ends before a pipe has taken a long text, which cuts it off. A file takes it at once.
    let mut file = tempfile::tempfile()?;
    let status = agent
        .command()
        .args(args)
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(Stdio::null())
        .status()?;
    if !status.success() || file.metadata()?.len() > limit {
        return Ok(None);
    }
    file.rewind()?;
    let mut said = String::new();
    file.read_to_string(&mut said)?;
    Ok(Some(said))
}

/// All of its settings together, those of files and variables.
pub(super) fn config(agent: &Agent) -> io::Result<Option<String>> {
    printed(agent, &["debug", "config"], 4 * 1024 * 1024)
}

/// The folders of skills that the settings of OpenCode 1 name, as they apply here.
pub(super) fn skill_folders(agent: &Agent) -> io::Result<Vec<String>> {
    let config = config(agent)?;
    let config: Option<Value> = config.and_then(|config| serde_json::from_str(&config).ok());
    let config = config.ok_or_else(|| {
        invalid("OpenCode did not show its settings, so this bot's skills cannot be added to them. Check `opencode debug config`, then send the message again.")
    })?;
    let paths = config["skills"]["paths"].as_array().into_iter().flatten();
    Ok(paths.filter_map(Value::as_str).map(str::to_owned).collect())
}

/// The model of a message in an exported session.
fn wrote(exported: &str, message: &str) -> Option<String> {
    let session: Value = serde_json::from_str(exported).ok()?;
    let mut messages = session["messages"].as_array()?.iter().rev();
    let info = &messages.find(|m| m["info"]["id"] == message)?["info"];
    named(&serde_json::json!({"providerID":info["providerID"],"id":info["modelID"]}))
}

/// The context window of `model` in `models --verbose`: a line with its name, then its JSON.
fn listed_window(list: &str, model: &str) -> Option<u64> {
    let list = format!("\n{list}");
    let name = format!("\n{model}");
    let info = list.match_indices(&name).find_map(|(at, _)| {
        let info = list[at + name.len()..].trim_start();
        let info = info.starts_with('{').then_some(info)?;
        let mut values = serde_json::Deserializer::from_str(info).into_iter::<Value>();
        values.next()?.ok()
    })?;
    info["limit"]["context"].as_u64().filter(|size| *size > 0)
}

/// Asks OpenCode's own API; none when it refuses or says more than `limit` bytes.
fn api(agent: &Agent, cwd: &Path, request: &[&str], limit: usize) -> io::Result<Option<Value>> {
    // A variable of the user's can say where OpenCode keeps its sessions.
    let mut lookup = agent
        .command()
        .current_dir(cwd)
        .args(["api", "--standalone"])
        .args(request)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut bytes = Vec::new();
    let read = lookup
        .stdout
        .take()
        .unwrap()
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() > limit {
        let _ = lookup.kill();
    }
    let status = lookup.wait()?;
    read?;
    if !status.success() || bytes.len() > limit {
        return Ok(None);
    }
    Ok(serde_json::from_slice(&bytes).ok())
}

/// OpenCode 2 copies the session through its last message if no next one is
/// named. Check the returned boundary in either case before trusting the copy.
pub(super) fn fork(
    agent: &Agent,
    cwd: &Path,
    session: &str,
    last: &str,
    next: Option<&str>,
    version: copilot::Version,
) -> io::Result<String> {
    use serde_json::json;
    let expected = next.unwrap_or(last);
    if expected.len() > 512
        || !expected.starts_with("msg_")
        || !expected
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    {
        return Err(invalid("Invalid OpenCode message ID"));
    }
    let before = next.is_some();
    let kind = if before { "before" } else { "through" };
    // 2.0.4 changed the request, but kept the response's boundary.
    let body = match (version < (2, 0, 4), before) {
        (true, true) => json!({"boundary":{"type":"before","messageID":expected}}),
        (true, false) => json!({"boundary":{"type":"through"}}),
        (false, true) => json!({"before":expected}),
        (false, false) => json!({}),
    };
    let param = format!("sessionID={session}");
    let body = body.to_string();
    let request = ["session.fork", "--param", &param, "--data", &body];
    let result = api(agent, cwd, &request, 256 * 1024)?
        .ok_or_else(|| invalid("OpenCode did not return a session from session.fork"))?;
    let data = &result["data"];
    let fork = &data["fork"];
    let boundary = &fork["boundary"];
    if fork["sessionID"] != session || boundary["type"] != kind || boundary["messageID"] != expected
    {
        return Err(invalid(
            "OpenCode did not confirm the requested session and message boundary",
        ));
    }
    data["id"]
        .as_str()
        .filter(|id| session_id(id) && *id != session)
        .map(str::to_owned)
        .ok_or_else(|| invalid("OpenCode did not identify a new session"))
}

/// A model with its provider, which may offer it with another window than others do.
pub(super) fn named(model: &Value) -> Option<String> {
    let (provider, id) = (model["providerID"].as_str()?, model["id"].as_str()?);
    (!provider.is_empty() && !id.is_empty()).then(|| format!("{provider}/{id}"))
}

/// The model that wrote a message, and its context window by OpenCode's own model list unless
/// it is `known` already.
pub(super) fn window(
    agent: &Agent,
    first: bool,
    session: &str,
    message: &str,
    known: Option<(String, u64)>,
) -> Option<(String, u64)> {
    const LIMIT: usize = 32 * 1024 * 1024;
    if first {
        let model = wrote(
            &printed(agent, &["export", session], LIMIT as u64).ok()??,
            message,
        )?;
        if known.as_ref().is_some_and(|known| known.0 == model) {
            return known;
        }
        let provider = model.split_once('/')?.0;
        let list = printed(agent, &["models", provider, "--verbose"], LIMIT as u64).ok()??;
        let size = listed_window(&list, &model)?;
        return Some((model, size));
    }
    let cwd = Path::new(".");
    let (session, message) = (
        format!("sessionID={session}"),
        format!("messageID={message}"),
    );
    let request = [
        "session.message.get",
        "--param",
        &session,
        "--param",
        &message,
    ];
    let model = named(&api(agent, cwd, &request, LIMIT).ok()??["data"]["model"])?;
    if known.as_ref().is_some_and(|known| known.0 == model) {
        return known;
    }
    let list = api(agent, cwd, &["model.list"], LIMIT).ok()??;
    let mut models = list["data"].as_array()?.iter();
    let found = models.find(|info| named(info).as_ref() == Some(&model))?;
    let size = found["limit"]["context"]
        .as_u64()
        .filter(|size| *size > 0)?;
    Some((model, size))
}

#[derive(Default)]
pub(super) struct Parts(IndexMap<String, String>);

impl Parts {
    /// `None` if the answer stays as it is. Else whether steps moved, as a part before them was
    /// written anew.
    pub(super) fn update(
        &mut self,
        event: &Value,
        answer: &mut String,
        completed: &mut bool,
        steps: &mut [steps::Step],
    ) -> io::Result<Option<bool>> {
        let p = &event["part"];
        match event["type"].as_str() {
            Some("error") => {
                return Err(io::Error::other(
                    event["error"]["data"]["message"]
                        .as_str()
                        .or_else(|| event["error"]["message"].as_str())
                        .or_else(|| event["error"]["name"].as_str())
                        .unwrap_or("OpenCode turn failed"),
                ));
            }
            Some("step_start") => *completed = false,
            Some("step_finish") => *completed = p["reason"] == "stop",
            Some("text") if p["synthetic"] != true && p["ignored"] != true => {
                if p["type"] != "text" {
                    return Err(invalid("invalid OpenCode text event"));
                }
                let text = p["text"]
                    .as_str()
                    .ok_or_else(|| invalid("invalid OpenCode response text"))?;
                let id = p["id"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                    .ok_or_else(|| invalid("invalid OpenCode text part ID"))?;
                if let Some(old) = self.0.get_mut(id) {
                    if old == text {
                        return Ok(None);
                    }
                    if answer.len() - old.len() + text.len() > RESULT_LIMIT {
                        return Err(invalid("assistant response exceeds 1 MiB"));
                    }
                    *old = text.to_owned();
                    let was = std::mem::take(answer);
                    for (i, part) in self.0.values().enumerate() {
                        if i > 0 {
                            answer.push('\n');
                        }
                        answer.push_str(part);
                    }
                    return Ok(Some(steps::long::moved(steps, &was, answer)));
                } else {
                    let separator = usize::from(!self.0.is_empty());
                    if self.0.len() >= 8192 || answer.len() + separator + text.len() > RESULT_LIMIT
                    {
                        return Err(invalid("OpenCode response exceeds the part or text limit"));
                    }
                    if separator != 0 {
                        answer.push('\n');
                    }
                    answer.push_str(text);
                    self.0.insert(id.to_owned(), text.to_owned());
                }
                return Ok(Some(false));
            }
            _ => (),
        }
        Ok(None)
    }
}

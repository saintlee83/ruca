use super::*;
use indexmap::IndexMap;
use serde_json::Value;

pub(super) fn session_id(id: &str) -> bool {
    id.strip_prefix("ses_").is_some_and(|s| {
        (1..=128).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

pub(super) fn command(
    exe: &Path,
    cmd: &mut Command,
    cwd: &Path,
    previous: Option<&str>,
) -> io::Result<()> {
    if let Some(id) = previous {
        // OpenCode 2 creates a session when --session names an unknown ID. Check the local
        // session metadata before handing the CLI a prompt meant for an existing conversation.
        let param = format!("sessionID={id}");
        let session = api(exe, cwd, &["session.get", "--param", &param], 256 * 1024)?;
        if session.is_none_or(|v| v["data"]["id"] != id) {
            return Err(invalid("saved OpenCode session is unavailable"));
        }
    }
    cmd.args(["run", "--standalone", "--format", "json"]);
    if let Some(id) = previous {
        cmd.args(["--session", id]);
    }
    Ok(())
}

/// Asks OpenCode's own API; none when it refuses or says more than `limit` bytes.
fn api(exe: &Path, cwd: &Path, request: &[&str], limit: usize) -> io::Result<Option<Value>> {
    let mut lookup = Command::new(exe);
    // A variable of the user's can say where OpenCode keeps its sessions.
    shell_env::apply(&mut lookup);
    let mut lookup = lookup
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

/// A model with its provider, which may offer it with another window than others do.
pub(super) fn named(model: &Value) -> Option<String> {
    let (provider, id) = (model["providerID"].as_str()?, model["id"].as_str()?);
    (!provider.is_empty() && !id.is_empty()).then(|| format!("{provider}/{id}"))
}

/// The model that wrote a message, and its context window by OpenCode's own model list unless
/// it is `known` already.
pub(super) fn window(
    exe: &Path,
    session: &str,
    message: &str,
    known: Option<(String, u64)>,
) -> Option<(String, u64)> {
    const LIMIT: usize = 32 * 1024 * 1024;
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
    let model = named(&api(exe, cwd, &request, LIMIT).ok()??["data"]["model"])?;
    if known.as_ref().is_some_and(|known| known.0 == model) {
        return known;
    }
    let list = api(exe, cwd, &["model.list"], LIMIT).ok()??;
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
    pub(super) fn update(
        &mut self,
        event: &Value,
        answer: &mut String,
        completed: &mut bool,
    ) -> io::Result<bool> {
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
                        return Ok(false);
                    }
                    if answer.len() - old.len() + text.len() > RESULT_LIMIT {
                        return Err(invalid("assistant response exceeds 1 MiB"));
                    }
                    *old = text.to_owned();
                    answer.clear();
                    for (i, part) in self.0.values().enumerate() {
                        if i > 0 {
                            answer.push('\n');
                        }
                        answer.push_str(part);
                    }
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
                return Ok(true);
            }
            _ => (),
        }
        Ok(false)
    }
}

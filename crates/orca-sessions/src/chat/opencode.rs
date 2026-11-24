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
        let mut lookup = Command::new(exe)
            .current_dir(cwd)
            .args([
                "api",
                "--standalone",
                "session.get",
                "--param",
                &format!("sessionID={id}"),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut bytes = Vec::new();
        let read = lookup
            .stdout
            .take()
            .unwrap()
            .take(256 * 1024 + 1)
            .read_to_end(&mut bytes);
        if read.is_err() || bytes.len() > 256 * 1024 {
            let _ = lookup.kill();
        }
        let status = lookup.wait()?;
        read?;
        if !status.success()
            || bytes.len() > 256 * 1024
            || serde_json::from_slice::<Value>(&bytes)
                .ok()
                .is_none_or(|v| v["data"]["id"] != id)
        {
            return Err(invalid("saved OpenCode session is unavailable"));
        }
    }
    cmd.args(["run", "--standalone", "--format", "json"]);
    if let Some(id) = previous {
        cmd.args(["--session", id]);
    }
    Ok(())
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

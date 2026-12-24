//! Copilot names its models only in a session, and cannot delete one over the protocol. As in
//! Orca, the session is opened in a folder of its own and its files are removed after Copilot has
//! ended. Nothing is said in it.
use super::*;
use std::{env, ffi::OsString, fs};

const METADATA: u64 = 16 * 1024;

pub(super) struct Session {
    folder: tempfile::TempDir,
    /// Where the Copilot that was started keeps its files.
    home: Option<PathBuf>,
    // shortcut: a session Copilot opened without telling its ID in time stays in its history.
    // Look for the folder's name there if that happens.
    pub id: Option<String>,
}

impl Session {
    pub fn new() -> io::Result<Self> {
        let name = format!("ruca-models-{}-", Uuid::new_v4());
        Ok(Self {
            folder: tempfile::Builder::new().prefix(&name).tempdir()?,
            home: None,
            id: None,
        })
    }

    /// Has `cmd` run in the folder, and without what would approve anything.
    pub fn prepare(&mut self, cmd: &mut Command) {
        cmd.current_dir(self.folder.path());
        for name in copilot::PERMISSION_ENV {
            cmd.env_remove(name);
        }
        let variable = |name: &str| -> Option<OsString> {
            let given = cmd.get_envs().find(|(key, _)| *key == name);
            given
                .map_or_else(|| env::var_os(name), |(_, value)| value.map(Into::into))
                .filter(|value| !value.is_empty())
        };
        let user = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        self.home = variable("COPILOT_HOME").map(PathBuf::from).or_else(|| {
            let home = variable(user).map(PathBuf::from).or_else(dirs::home_dir)?;
            Some(home.join(".copilot"))
        });
    }

    /// Removes the session's files, if they name the folder nothing else ever ran in.
    fn discard(&self) -> Option<()> {
        let id = self.id.as_deref()?;
        id.parse::<Uuid>().ok()?;
        let sessions = self.home.as_ref()?.join("session-state");
        let session = sessions.join(id);
        let told = session.join("workspace.yaml");
        let kind = fs::symlink_metadata(&told).ok()?;
        if !kind.is_file() || kind.len() > METADATA {
            return None;
        }
        let folder = self.folder.path().file_name()?.to_str()?;
        if !fs::read_to_string(told).ok()?.contains(folder) {
            return None;
        }
        let _ = fs::remove_dir_all(session);
        let lock = format!(".session-operation-locks/{id}.lock");
        let _ = fs::remove_file(sessions.join(lock));
        Some(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.discard();
    }
}

/// The models of the account, or the reasoning efforts of one model.
pub(super) fn list(agent: &mut Asked, effort_of: Option<&str>) -> io::Result<Vec<Listed>> {
    let mut last = 0;
    let mut request = |agent: &mut Asked, method: &str, params: Value| -> io::Result<Value> {
        last += 1;
        agent.say(&json!({"jsonrpc":"2.0","id":last,"method":method,"params":params}))?;
        let mut answer = agent.answer(|v| v["id"] == last && v["method"].is_null())?;
        match answer.get("error") {
            Some(error) => Err(copilot::failure(error)),
            None => Ok(answer["result"].take()),
        }
    };
    let init = request(agent, "initialize", copilot::hello())?;
    copilot::check_protocol(&init)?;
    let folder = agent.session.as_ref().unwrap().folder.path().to_str();
    let folder = folder.ok_or_else(|| invalid("Copilot needs a UTF-8 folder path"))?;
    let open = json!({"cwd":folder,"mcpServers":[]});
    let opened = request(agent, "session/new", open)?;
    let id = opened["sessionId"]
        .as_str()
        .ok_or_else(|| invalid("Copilot gave an invalid session ID"))?;
    agent.session.as_mut().unwrap().id = Some(id.to_owned());
    let Some(model) = effort_of else {
        return Ok(copilot::models(&opened));
    };
    let Some(option) = copilot::model_option(&opened["configOptions"]) else {
        return Ok(vec![]);
    };
    let set = json!({"sessionId":id,"configId":option["id"],"value":model});
    let now = request(agent, "session/set_config_option", set)?;
    // Another model's levels would mislead.
    if copilot::model_option(&now["configOptions"]).is_none_or(|o| o["currentValue"] != model) {
        return Err(invalid("Copilot did not take the model"));
    }
    Ok(copilot::efforts(&now["configOptions"]))
}

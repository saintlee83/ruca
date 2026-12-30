//! OAuth remains with the selected provider. Only server names are needed
//! for conflict checks. Never surface a configuration, login URL or token.
use super::{Bot, HashSet, Job, Path, Provider, Server, Store, Tool, Ui, controls, io, theme};
use crate::{egui::Context, toast};
use std::{
    ffi::OsString,
    io::Read as _,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};

const LIMIT: u64 = 2 * 1024 * 1024;
const CHECK: &str = "Could not verify the MCP settings for sign-in. Check that each configuration is a readable, regular file up to 2 MiB with valid syntax.";
const TAKEN: &str = "This server name is already in your agent or project settings. Choose a different name and review the tool again.";
const STOPPING: &str = "Stopping sign-in. Revoke any access already granted with the provider.";

fn unreadable() -> io::Error {
    io::Error::other(CHECK)
}

fn file(path: &Path) -> io::Result<Option<String>> {
    if !path.is_absolute() {
        return Err(unreadable());
    }
    // Do not follow a project's .codex or .opencode directory elsewhere.
    if let Some(parent) = path.parent() {
        match parent.symlink_metadata() {
            Ok(m) if m.is_dir() => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            _ => return Err(unreadable()),
        }
    }
    let (input, info) = match crate::terminal::open_regular(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(unreadable()),
    };
    if info.len() > LIMIT {
        return Err(unreadable());
    }
    let mut text = String::new();
    input
        .take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|_| unreadable())?;
    if text.len() as u64 != info.len() {
        return Err(unreadable());
    }
    Ok(Some(text))
}

fn open_code_names(text: &str, names: &mut HashSet<String>) -> io::Result<()> {
    if text.len() as u64 > LIMIT {
        return Err(unreadable());
    }
    let json = ruca_workspace::jsonc(text).ok_or_else(unreadable)?;
    let data: serde_json::Value = serde_json::from_str(&json).map_err(|_| unreadable())?;
    let settings = data.as_object().ok_or_else(unreadable)?;
    if let Some(covered) = settings.get("mcp") {
        // Version 1 stores the servers directly under mcp. Version 2
        // keeps them under mcp.servers. Check both before probing either.
        let mcp = covered.as_object().ok_or_else(unreadable)?;
        names.extend(mcp.keys().cloned());
        if let Some(servers) = mcp.get("servers") {
            names.extend(servers.as_object().ok_or_else(unreadable)?.keys().cloned());
        }
    }
    Ok(())
}

fn configured(
    provider: Provider,
    cwd: &Path,
    home: Option<PathBuf>,
    variable: impl Fn(&str) -> Option<OsString>,
) -> io::Result<HashSet<String>> {
    let mut names = HashSet::new();
    let path = |key| variable(key).filter(|s| !s.is_empty()).map(PathBuf::from);
    let under_home = |folder: &str| home.as_ref().map(|root| root.join(folder));
    match provider {
        Provider::Codex => {
            let user = path("CODEX_HOME").or_else(|| under_home(".codex"));
            for folder in [user, Some(cwd.join(".codex"))].into_iter().flatten() {
                if let Some(text) = file(&folder.join("config.toml"))? {
                    let config = text
                        .parse::<toml_edit::Document>()
                        .map_err(|_| unreadable())?;
                    if let Some(value) = config.get("mcp_servers") {
                        let servers = value.as_table_like().ok_or_else(unreadable)?;
                        names.extend(servers.iter().map(|(key, _)| key.to_owned()));
                    }
                }
            }
        }
        Provider::OpenCode => {
            let user = path("XDG_CONFIG_HOME")
                .or_else(|| under_home(".config"))
                .map(|folder| folder.join("opencode"));
            if let Some(folder) = &user
                && let Some(text) = file(&folder.join("config.json"))?
            {
                open_code_names(&text, &mut names)?;
            }
            for folder in [
                user,
                under_home(".opencode"),
                path("OPENCODE_CONFIG_DIR"),
                Some(cwd.to_owned()),
                Some(cwd.join(".opencode")),
            ]
            .into_iter()
            .flatten()
            {
                for name in ["opencode.json", "opencode.jsonc"] {
                    if let Some(text) = file(&folder.join(name))? {
                        open_code_names(&text, &mut names)?;
                    }
                }
            }
            if let Some(explicit) = path("OPENCODE_CONFIG") {
                let text = file(&explicit)?.ok_or_else(unreadable)?;
                open_code_names(&text, &mut names)?;
            }
            if let Some(inline) = variable("OPENCODE_CONFIG_CONTENT").filter(|s| !s.is_empty()) {
                open_code_names(inline.to_str().ok_or_else(unreadable)?, &mut names)?;
            }
        }
        _ => return Err(unreadable()),
    }
    Ok(names)
}

pub(super) fn configured_names(provider: Provider, cwd: &Path) -> io::Result<HashSet<String>> {
    let home = super::home_folder(None, "");
    if !cfg!(test) && home.is_none() {
        return Err(unreadable());
    }
    configured(provider, cwd, home, |key| {
        // Isolated UI tests must never read the real provider configuration.
        if cfg!(test) {
            None
        } else {
            super::shell_env::lent(key).or_else(|| std::env::var_os(key))
        }
    })
}

fn verify(bot: &Bot, tool: &Tool) -> io::Result<()> {
    if !bot.cwd.is_dir() || bot.cwd.canonicalize().ok().as_ref() != Some(&bot.cwd) {
        return Err(unreadable());
    }
    if configured_names(bot.provider, &bot.cwd)?.contains(&tool.name) {
        return Err(io::Error::other(TAKEN));
    }
    Ok(())
}

fn same_bot(reviewed: &Bot, current: &Bot) -> bool {
    reviewed.id == current.id
        && reviewed.provider == current.provider
        && reviewed.cwd == current.cwd
        && reviewed.role.name == current.role.name
}

struct Attempt {
    owner: Bot,
    stop: Option<mpsc::Sender<()>>,
    job: Job<()>,
}

#[derive(Default)]
pub(super) struct State {
    asking: Option<(Bot, Tool)>,
    running: Option<Attempt>,
    error: Option<String>,
}

impl State {
    pub(super) fn busy(&self) -> bool {
        self.asking.is_some() || self.running.is_some()
    }

    pub(super) fn ask(&mut self, bot: &Bot, tool: &Tool) {
        if tool.supports_sign_in(bot.provider) && !self.busy() {
            self.error = None;
            self.asking = Some((bot.clone(), tool.clone()));
        }
    }

    fn stop(&mut self) -> bool {
        self.asking = None;
        self.running
            .as_mut()
            .is_some_and(|run| run.stop.take().is_some())
    }

    fn settle(&mut self, until: Instant) {
        self.stop();
        if let Some(run) = self.running.take() {
            run.job
                .settle(until.saturating_duration_since(Instant::now()));
        }
    }

    fn poll(&mut self, ctx: &Context) {
        let Some(run) = &self.running else { return };
        let Some(result) = run.job.poll() else { return };
        let stopping = run.stop.is_none();
        self.running = None;
        match result {
            Ok(()) if stopping => toast::info(
                ctx,
                "The provider finished signing in before cancellation. Manage access with the provider.",
            ),
            Ok(()) => toast::info(
                ctx,
                "The sign-in command finished. The bot uses the server on its next turn.",
            ),
            Err(e) => self.error = Some(e.to_string()),
        }
    }

    fn hide(&mut self, ctx: &Context) {
        self.poll(ctx);
        if self.stop() {
            toast::info(ctx, STOPPING);
        }
    }

    pub(super) fn follow(&mut self, ui: &mut Ui, sessions: &Store, bot: &Bot) {
        if self
            .running
            .as_ref()
            .is_some_and(|run| !same_bot(&run.owner, bot))
        {
            self.hide(ui.ctx());
        } else {
            self.poll(ui.ctx());
        }
        if let Some(run) = &self.running {
            crate::motion::spinner(ui);
            if run.stop.is_some() {
                ui.weak("Finish sign-in in your browser. Hiding Tools or leaving this page stops the command. The provider manages any access already granted.");
                if controls::ghost_button(ui, true, "Cancel sign-in").clicked() {
                    self.stop();
                }
            } else {
                ui.weak(STOPPING);
            }
        }
        if let Some(error) = &self.error {
            ui.colored_label(theme::palette(ui.ctx()).destructive, error);
        }
        let Some((reviewed, tool)) = &self.asking else {
            return;
        };
        if !same_bot(reviewed, bot) {
            self.asking = None;
            self.error = Some("The bot changed. Review sign-in again.".into());
            return;
        }
        let Server::Url { url, .. } = &tool.server else {
            return;
        };
        let provider = reviewed.provider;
        let cmd = match provider {
            Provider::Codex => "codex mcp login",
            _ => "opencode mcp auth",
        };
        let title = format!("Sign in to {}?", tool.name);
        let detail = format!(
            "{} will use {url}\n\nRuca starts {cmd} {} for this server. {provider:?} may open a browser and save the grant in its own account store. Other conversations using the same server may reuse it. Review the site and requested permissions before granting access. Removing this tool does not revoke a grant.",
            crate::chat::hidden::reveal(&bot.role.name),
            tool.name
        );
        let answer = controls::confirm_always(
            ui.ctx(),
            "bot-tool-sign-in",
            &title,
            &detail,
            "Start sign-in",
        );
        if let Some(answer) = answer {
            let (reviewed, tool) = self.asking.take().unwrap();
            if matches!(answer, controls::Answer::Confirm { .. }) {
                let sessions = sessions.clone();
                let (stop, rx) = mpsc::channel();
                self.running = Some(Attempt {
                    owner: reviewed.clone(),
                    stop: Some(stop),
                    job: Job::start(ui.ctx(), move || {
                        sessions
                            .chats()?
                            .sign_in_bot_tool(&reviewed, &tool, &rx, || {
                                verify(&reviewed, &tool)?;
                                if cfg!(test) {
                                    return Err(io::Error::other(
                                        "Provider sign-in is disabled in desktop tests.",
                                    ));
                                }
                                Ok(())
                            })
                    }),
                });
            }
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // Covers a bot removed from the list while an operation is pending.
        self.settle(Instant::now() + Duration::from_millis(800));
    }
}

impl super::Tools {
    pub(in crate::bots) fn sign_in_active(&self) -> bool {
        self.sign_in.busy()
    }

    pub(in crate::bots) fn hide_sign_in(&mut self, ctx: &Context) {
        self.sign_in.hide(ctx);
    }

    pub(in crate::bots) fn stop_sign_in(&mut self) {
        self.sign_in.stop();
    }

    pub(in crate::bots) fn settle_sign_in(&mut self, until: Instant) {
        self.sign_in.settle(until);
    }
}

#[cfg(test)]
pub(super) fn pending(ctx: &Context, bot: &Bot) -> (State, mpsc::Receiver<()>) {
    let (stop, cancel) = mpsc::channel();
    let (tell, done) = mpsc::channel();
    let job = Job::start(ctx, move || {
        if matches!(
            cancel.recv_timeout(Duration::from_secs(10)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ) {
            let _ = tell.send(());
        }
        Err(io::Error::other("Test sign-in stopped."))
    });
    (
        State {
            asking: None,
            running: Some(Attempt {
                owner: bot.clone(),
                stop: Some(stop),
                job,
            }),
            error: None,
        },
        done,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn both_clients_recheck_project_and_user_names_including_overrides() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let home = scratch.path().join("owner");
        let root = scratch.path().join("project");
        let own = home.join(".codex");
        let project = root.join(".codex");
        fs::create_dir_all(&own)?;
        fs::create_dir_all(&project)?;
        let codex = || configured(Provider::Codex, &root, Some(home.clone()), |_| None);
        assert!(codex()?.is_empty());
        fs::write(own.join("config.toml"), "[mcp_servers.mine]\n")?;
        fs::write(project.join("config.toml"), "[mcp_servers.team]\n")?;
        assert_eq!(codex()?, HashSet::from(["mine".into(), "team".into()]));
        fs::write(
            project.join("config.toml"),
            "[mcp_servers.team]\n[mcp_servers.late]\n",
        )?;
        assert!(codex()?.contains("late"));

        let standard = home.join(".config/opencode");
        fs::create_dir_all(&standard)?;
        fs::write(standard.join("config.json"), r#"{"mcp":{"personal":{}}}"#)?;
        fs::write(
            root.join("opencode.jsonc"),
            "{/*note*/\"mcp\":{\"project\":{},},}",
        )?;
        fs::create_dir(root.join(".opencode"))?;
        fs::write(
            root.join(".opencode/opencode.json"),
            r#"{"mcp":{"servers":{"hidden":{}}}}"#,
        )?;
        let extra = home.join("alternate.json");
        fs::write(&extra, r#"{"mcp":{"other":{}}}"#)?;
        let listed = configured(Provider::OpenCode, &root, Some(home), |key| match key {
            "OPENCODE_CONFIG" => Some(extra.clone().into()),
            "OPENCODE_CONFIG_CONTENT" => Some(r#"{"mcp":{"servers":{"inline":{}}}}"#.into()),
            _ => None,
        })?;
        for name in ["personal", "project", "hidden", "other", "inline"] {
            assert!(listed.contains(name), "{name}");
        }
        Ok(())
    }

    #[test]
    fn unreadable_or_unusable_settings_never_look_like_free_names() -> io::Result<()> {
        let scratch = tempfile::tempdir()?;
        let cwd = scratch.path();
        let file = cwd.join("opencode.json");
        let read = || configured(Provider::OpenCode, cwd, None, |_| None);
        for data in ["{private fixture", "[]", r#"{"mcp":{"servers":false}}"#] {
            fs::write(&file, data)?;
            assert_eq!(read().unwrap_err().to_string(), CHECK);
        }
        fs::File::create(&file)?.set_len(LIMIT + 1)?;
        assert!(read().is_err());
        fs::remove_file(&file)?;
        fs::create_dir(&file)?;
        assert!(read().is_err());
        let codex = cwd.join(".codex");
        fs::create_dir(&codex)?;
        fs::write(codex.join("config.toml"), "[invalid private fixture")?;
        assert_eq!(
            configured(Provider::Codex, cwd, None, |_| None)
                .unwrap_err()
                .to_string(),
            CHECK
        );
        Ok(())
    }
}

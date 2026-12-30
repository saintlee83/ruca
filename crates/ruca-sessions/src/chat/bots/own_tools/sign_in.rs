//! Delegate OAuth to the selected provider for one reviewed HTTPS server.
//! The provider controls the browser, scopes and credential store. No login
//! URL, response, refresh token or diagnostic stream goes into the profile.
use super::{Chats, Provider, Server, Tool, invalid};
use crate::chat::{
    bots::Bot,
    copilot,
    delegation::Agent,
    schedule::precheck::{self, Stopped},
};
use serde_json::json;
use std::{
    io,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(180);
const CANCELED: &str = "Sign-in canceled. Revoke any existing grant with the provider.";
const LATE: &str = "Sign-in timed out. Try again.";
const REFUSED: &str = "The tool or bot changed. Review the sign-in again.";
const FAILED: &str = "The agent could not complete this OAuth sign-in. Check that this version and server support browser sign-in.";

impl Tool {
    pub fn supports_sign_in(&self, provider: Provider) -> bool {
        let Server::Url { url, headers } = &self.server else {
            return false;
        };
        if self.problem().is_some()
            || !headers.is_empty()
            || !matches!(provider, Provider::Codex | Provider::OpenCode)
            || !url.starts_with("https://")
            || url.contains(['?', '#', '{', '}', '\\', '"', '\'', '`', '$'])
            || ruca_workspace::redact::shown(url) != *url
        {
            return false;
        }
        url::Url::parse(url).is_ok_and(|uri| {
            uri.scheme() == "https"
                && uri.has_host()
                && uri.username().is_empty()
                && uri.password().is_none()
        })
    }
}

fn command(
    agent: &Agent,
    provider: Provider,
    tool: &Tool,
    here: &Path,
    canceled: &Receiver<()>,
    until: Instant,
) -> io::Result<Command> {
    if !tool.supports_sign_in(provider) {
        return Err(invalid(REFUSED));
    }
    let Server::Url { url, .. } = &tool.server else {
        return Err(invalid(REFUSED));
    };
    let name = &tool.name;
    let mut cmd = agent.command();
    cmd.current_dir(here)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match provider {
        Provider::Codex => {
            let setting = format!("mcp_servers.{name}.url={}", serde_json::to_string(url)?);
            cmd.args(["mcp", "--config", &setting, "login", name]);
        }
        Provider::OpenCode => {
            let mut probe = agent.command();
            probe
                .current_dir(here)
                .arg("--version")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let version = run(probe, canceled, until)?.ok_or_else(|| invalid(FAILED))?;
            let config = match version.0 {
                1 => json!({"mcp":{(name):{"type":"remote","url":url,"enabled":true}}}),
                2 => json!({"mcp":{"servers":{(name):{"type":"remote","url":url}}}}),
                _ => return Err(invalid(FAILED)),
            };
            cmd.env("OPENCODE_CONFIG_CONTENT", config.to_string())
                .args(["mcp", "auth"]);
            if version.0 == 2 {
                cmd.arg("--standalone");
            }
            cmd.arg(name);
        }
        _ => return Err(invalid(REFUSED)),
    }
    Ok(cmd)
}

fn wanted(canceled: &Receiver<()>, until: Instant) -> io::Result<()> {
    if !matches!(canceled.try_recv(), Err(TryRecvError::Empty)) {
        return Err(invalid(CANCELED));
    }
    if Instant::now() >= until {
        return Err(invalid(LATE));
    }
    Ok(())
}

/// Only the version probe has output pipes. Never collect sign-in output.
/// Both commands share one deadline and the same cancellation channel.
fn run(
    mut cmd: Command,
    canceled: &Receiver<()>,
    until: Instant,
) -> io::Result<Option<copilot::Version>> {
    wanted(canceled, until)?;
    crate::detach(&mut cmd);
    let mut child = cmd.spawn()?;
    #[cfg(windows)]
    let _job = {
        use std::os::windows::io::AsRawHandle;
        match crate::worker::process_tree(child.as_raw_handle()) {
            Ok(job) => job,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        }
    };
    let stdout = child.stdout.take().map(precheck::keep_tail);
    let stderr = child.stderr.take().map(precheck::keep_tail);
    let left = until.saturating_duration_since(Instant::now());
    match precheck::supervise(&mut child, left, false, || {
        !matches!(canceled.try_recv(), Err(TryRecvError::Empty))
    })? {
        Ok(code) if code.success() => (),
        Ok(_) => return Err(invalid(FAILED)),
        Err(Stopped::Canceled) => return Err(invalid(CANCELED)),
        Err(Stopped::Late) => return Err(invalid(LATE)),
        Err(Stopped::Lost(error)) => return Err(error),
    }
    let Some(stdout) = stdout else {
        return Ok(None);
    };
    wanted(canceled, until)?;
    let first = stdout();
    wanted(canceled, until)?;
    let second = stderr.map(|read| read()).unwrap_or_default();
    wanted(canceled, until)?;
    let version = ruca_terminal::agents::version_lines(first.as_bytes(), second.as_bytes())
        .find_map(copilot::read_version);
    Ok(version)
}

impl Chats {
    /// Only the local desktop can supply the provider configuration check.
    /// Re-read both the registration and the files after the version probe.
    pub fn sign_in_bot_tool(
        &self,
        reviewed: &Bot,
        tool: &Tool,
        canceled: &Receiver<()>,
        verify_name: impl Fn() -> io::Result<()>,
    ) -> io::Result<()> {
        let until = Instant::now() + LIMIT;
        let check = || -> io::Result<()> {
            wanted(canceled, until)?;
            let current = self.bot(reviewed.id).map_err(|_| invalid(REFUSED))?;
            if current.provider != reviewed.provider
                || current.role.name != reviewed.role.name
                || current.cwd != reviewed.cwd
                || !tool.supports_sign_in(reviewed.provider)
                || !self.bot_tools(reviewed.id)?.contains(tool)
            {
                return Err(invalid(REFUSED));
            }
            verify_name()?;
            wanted(canceled, until)
        };
        check()?;
        let provider = reviewed.provider;
        let agent = Agent {
            exe: provider.executable()?,
            handoff: false,
        };
        let isolated = tempfile::tempdir()?;
        let cmd = command(&agent, provider, tool, isolated.path(), canceled, until)?;
        check()?;
        run(cmd, canceled, until).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::bots::own_tools::Secret;

    fn tool(url: &str) -> Tool {
        Tool {
            name: "docs".into(),
            server: Server::Url {
                url: url.into(),
                headers: vec![],
            },
        }
    }

    #[cfg(unix)]
    #[test]
    fn canceling_stops_the_login_client_below_a_wrapper() -> io::Result<()> {
        use std::{fs, thread};
        if std::env::var_os("RUCA_TEST_LOGIN_CLIENT").is_some() {
            let file = fs::OpenOptions::new().write(true).open("held")?;
            file.lock()?;
            fs::write("ready", "")?;
            thread::sleep(Duration::from_secs(90));
            return Ok(());
        }
        let temp = tempfile::tempdir()?;
        let held = fs::File::create(temp.path().join("held"))?;
        let (sender, rx) = std::sync::mpsc::channel();
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", r#""$1" --exact "$2" & wait"#, "launcher"])
            .arg(std::env::current_exe()?)
            .arg(
                concat!(
                    module_path!(),
                    "::canceling_stops_the_login_client_below_a_wrapper"
                )
                .split_once("::")
                .unwrap()
                .1,
            )
            .current_dir(temp.path())
            .env("RUCA_TEST_LOGIN_CLIENT", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let end = Instant::now() + Duration::from_secs(60);
        let job = thread::spawn(move || run(command, &rx, end));
        while !temp.path().join("ready").exists() {
            assert!(
                !job.is_finished() && Instant::now() < end,
                "mock login did not start"
            );
            thread::sleep(Duration::from_millis(20));
        }
        assert!(held.try_lock().is_err());
        drop(sender);
        assert!(
            job.join()
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("canceled")
        );
        while held.try_lock().is_err() {
            assert!(
                Instant::now() < end,
                "the wrapper left a login process running"
            );
            thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn the_version_probe_is_bounded_cancelable_and_uses_the_login_deadline() -> io::Result<()> {
        use std::thread;
        let scratch = tempfile::tempdir()?;
        let probe = |body: &str| {
            let mut cmd = Command::new("/bin/sh");
            cmd.args(["-c", body])
                .current_dir(scratch.path())
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            cmd
        };
        let (stop, cancel) = std::sync::mpsc::channel();
        let until = Instant::now() + Duration::from_secs(60);
        let version = run(probe("printf 'v2.3.4' >&2"), &cancel, until)?;
        assert_eq!(version, Some((2, 3, 4)));
        let hung = probe("exec /bin/sleep 60");
        let late = run(hung, &cancel, Instant::now() + Duration::from_millis(200));
        assert_eq!(late.unwrap_err().to_string(), LATE);
        let hung = probe("echo ready > started; exec /bin/sleep 90");
        let job = thread::spawn(move || run(hung, &cancel, until));
        while !scratch.path().join("started").exists() {
            assert!(
                !job.is_finished() && Instant::now() < until,
                "probe did not start"
            );
            thread::sleep(Duration::from_millis(20));
        }
        drop(stop);
        assert_eq!(job.join().unwrap().unwrap_err().to_string(), CANCELED);
        Ok(())
    }

    #[test]
    fn a_single_explicit_endpoint_and_no_auth_material_go_to_the_provider() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let agent = Agent {
            exe: folder.path().join("fake"),
            handoff: false,
        };
        let mut allowed = tool("https://example.org/mcp");
        let (sender, cancel) = std::sync::mpsc::channel();
        let cmd = command(
            &agent,
            Provider::Codex,
            &allowed,
            folder.path(),
            &cancel,
            Instant::now() + LIMIT,
        )?;
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(
            args,
            [
                "mcp",
                "--config",
                "mcp_servers.docs.url=\"https://example.org/mcp\"",
                "login",
                "docs"
            ]
        );
        assert!(allowed.supports_sign_in(Provider::OpenCode));
        assert!(!allowed.supports_sign_in(Provider::Gemini));
        if let Server::Url { headers, .. } = &mut allowed.server {
            headers.push(Secret {
                key: "Authorization".into(),
                variable: "MY_TOKEN".into(),
            });
        }
        assert!(!allowed.supports_sign_in(Provider::Codex));
        for value in [
            "http://example.org",
            "https://account@example.org",
            "https://example.org/x?key=sample",
            "https://example.org/{env:X}",
            "https://example.org/mcp#fragment",
        ] {
            assert!(!tool(value).supports_sign_in(Provider::OpenCode));
        }
        drop(sender);
        assert!(
            run(cmd, &cancel, Instant::now() + LIMIT)
                .unwrap_err()
                .to_string()
                .contains("canceled")
        );
        Ok(())
    }
}

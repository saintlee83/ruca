//! Direct v2 runtime requests carried by OpenSSH stdio forwarding.
pub(crate) mod auth;
pub use auth::AuthenticationFailed;
pub mod browse;
pub mod prepare;
use super::{
    Connection, Offer, RuntimeRequest,
    stdio_tunnel::{self, Tunnel},
};
use anyhow::{Context, Result};
use serde_json::Value;
use std::time::Duration;
use tokio::process::Command;

fn plain_alias(alias: &str) -> bool {
    (1..=255).contains(&alias.len())
        && !alias.starts_with('-')
        && alias
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@".contains(&b))
}

fn destination(input: &str) -> Option<(String, Option<u16>)> {
    if plain_alias(input) {
        return Some((input.to_owned(), None));
    }
    let authority = input.strip_prefix("ssh://")?;
    let raw = authority.strip_suffix('/').unwrap_or(authority);
    if raw.is_empty()
        || raw.len() > 512
        || raw
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b"/%?#".contains(&b))
        || input.chars().any(char::is_control)
    {
        return None;
    }
    let u = url::Url::parse(input).ok()?;
    if u.password().is_some() || u.port() == Some(0) {
        return None;
    }
    let host = match u.host()? {
        url::Host::Domain(s) if plain_alias(s) && !s.contains('@') => s.to_owned(),
        url::Host::Ipv4(n) => n.to_string(),
        url::Host::Ipv6(n) => n.to_string(),
        _ => return None,
    };
    let user = u.username();
    if !user.is_empty() && (!plain_alias(user) || user.contains('@')) {
        return None;
    }
    Some((
        if user.is_empty() {
            host
        } else {
            format!("{user}@{host}")
        },
        u.port(),
    ))
}

/// Address saved for a registered target, before OpenSSH applies config aliases.
pub fn registered_address(input: &str) -> Option<(String, Option<u16>, String)> {
    let (destination, port) = destination(input)?;
    let (user, host) = destination.rsplit_once('@').unwrap_or(("", &destination));
    if host.is_empty() {
        return None;
    }
    Some((host.to_owned(), port, user.to_owned()))
}

pub fn valid_alias(input: &str) -> bool {
    destination(input).is_some()
}

pub fn editable_fields(address: &str, label: &str) -> Option<Value> {
    let (host, port, username) = registered_address(address)?;
    let mut value = serde_json::json!({"label":label,"host":host,"port":port.unwrap_or(22),
        "username":username,"allowRemoteCliControl":false});
    if !address.starts_with("ssh://") {
        value["configHost"] = host.into();
    }
    Some(value)
}

fn command(input: &str) -> Result<(Command, String)> {
    let (alias, port) =
        destination(input).context("Expected an SSH alias, user@host, or ssh://user@host:port")?;
    let mut ssh = Command::new("ssh");
    if let Some(port) = port {
        ssh.arg("-p").arg(port.to_string());
    }
    ssh.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ForwardAgent=no",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "ControlMaster=no",
        "-o",
        "ControlPath=none",
    ]);
    Ok((ssh, alias))
}

fn fixed_command(alias: &str) -> Result<Command> {
    let (ssh, destination) = command(alias)?;
    Ok(fixed_destination(ssh, &destination))
}

fn fixed_destination(mut ssh: Command, destination: &str) -> Command {
    ssh.args([
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "RemoteCommand=none",
        "--",
        destination,
    ]);
    ssh
}

async fn capture(mut ssh: Command, input: &[u8], budget: Duration) -> Result<Vec<u8>> {
    use std::process::Stdio;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    const MAX: u64 = 1024 * 1024;
    tokio::time::timeout(budget, async {
        let mut child = ssh
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .context("Start OpenSSH")?;
        let mut stdin = child.stdin.take().context("OpenSSH stdin")?;
        stdin.write_all(input).await?;
        drop(stdin);
        let mut output = Vec::new();
        child
            .stdout
            .take()
            .context("OpenSSH stdout")?
            .take(MAX + 1)
            .read_to_end(&mut output)
            .await?;
        anyhow::ensure!(output.len() as u64 <= MAX, "Remote response exceeds 1 MiB");
        anyhow::ensure!(
            child.wait().await?.success(),
            "OpenSSH or the remote command failed"
        );
        Ok(output)
    })
    .await
    .context("SSH command timed out")?
}

/// Verify the SSH login in batch mode before installing or pairing a runtime.
pub async fn test_login(address: &str) -> Result<()> {
    let (mut ssh, destination) = command(address)?;
    ssh.arg("-x");
    let mut probe = fixed_destination(ssh, &destination);
    probe.arg("echo RUCA-SSH-LOGIN/1");
    let out = capture(probe, &[], Duration::from_secs(20))
        .await
        .context("Check the SSH login, port, and known host key")?;
    // A login shell may emit a banner before it executes the fixed command.
    let last = out
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .next_back();
    anyhow::ensure!(
        last.is_some_and(|line| line.strip_suffix(b"\r").unwrap_or(line) == b"RUCA-SSH-LOGIN/1"),
        "The remote login did not confirm the SSH test"
    );
    Ok(())
}

/// Run ruca's bounded, read-only repository scan on the owner's saved SSH destination.
pub async fn scan_group(alias: &str, path: &str) -> Result<orca_workspace::groups::Scan> {
    anyhow::ensure!(
        !path.is_empty() && path.len() <= 8192 && !path.contains('\0'),
        "Invalid remote scan path"
    );
    let mut ssh = fixed_command(alias)?;
    ssh.args(["ruca", "--json", "project", "group", "scan", "--path-stdin"]);
    let out=capture(ssh,&serde_json::to_vec(path)?,Duration::from_secs(15)).await
        .context("Check the SSH host key and login, remote directory and installed ruca CLI with --path-stdin support")?;
    #[derive(serde::Deserialize)]
    struct Reply {
        ok: bool,
        result: ScanResult,
    }
    #[derive(serde::Deserialize)]
    struct ScanResult {
        scan: orca_workspace::groups::Scan,
    }
    let reply: Reply = serde_json::from_slice(&out).context("Invalid remote ruca scan response")?;
    anyhow::ensure!(
        reply.ok && reply.result.scan.repositories.len() <= 100,
        "Invalid remote repository scan"
    );
    Ok(reply.result.scan)
}

/// Import selected nested repositories into the saved SSH login's own Ruca profile.
pub async fn import_group(
    alias: &str,
    request: &orca_workspace::groups::ImportRequest,
) -> Result<Vec<orca_workspace::Project>> {
    use orca_workspace::groups::MAX_IMPORT_REQUEST;
    request.validate()?;
    let input = serde_json::to_vec(request)?;
    anyhow::ensure!(
        input.len() <= MAX_IMPORT_REQUEST,
        "Remote import input exceeds 256 KiB"
    );
    let mut ssh = fixed_command(alias)?;
    ssh.args([
        "ruca",
        "--json",
        "project",
        "group",
        "import",
        "--request-stdin",
    ]);
    let out = capture(ssh, &input, Duration::from_secs(60)).await.context(
        "Check the SSH host key and login, selected scan results and remote ruca import support",
    )?;
    #[derive(serde::Deserialize)]
    struct Reply {
        ok: bool,
        result: Rows,
    }
    #[derive(serde::Deserialize)]
    struct Rows {
        projects: Vec<orca_workspace::Project>,
    }
    let reply: Reply =
        serde_json::from_slice(&out).context("Invalid remote ruca import response")?;
    anyhow::ensure!(
        reply.ok
            && !reply.result.projects.is_empty()
            && reply.result.projects.len() <= request.project_paths.len()
            && reply
                .result
                .projects
                .iter()
                .all(|p| p.kind == orca_workspace::ProjectKind::Git),
        "Invalid remote repository import"
    );
    Ok(reply.result.projects)
}

pub(crate) async fn connect(alias: &str, offer: Offer) -> Result<Connection<Tunnel>> {
    forward(alias, offer, false).await
}

async fn forward(alias: &str, offer: Offer, diagnose: bool) -> Result<Connection<Tunnel>> {
    let (mut ssh, alias) = command(alias)?;
    let target = stdio_tunnel::loopback_target(&offer)?;
    let report = diagnose && auth::configure(&mut ssh).await;
    ssh.args(["-W", &target, "--", &alias]);
    stdio_tunnel::open(
        ssh,
        offer,
        report,
        "OpenSSH client is required",
        "SSH forwarding failed; check the known host key, SSH access and runtime port",
    )
    .await
}

/// A live, authenticated OpenSSH forwarding session for an owner-registered runtime.
pub struct RuntimeSession(Connection<Tunnel>);

pub type AgentInventory = Inventory<Vec<String>>;

pub enum Inventory<T> {
    Available(T),
    Denied,
    Unsupported,
}

impl RuntimeSession {
    pub async fn open(address: &str, offer: Offer) -> Result<Self> {
        Ok(Self(forward(address, offer, true).await?))
    }

    /// Request only names and directory flags from the pinned destination runtime.
    pub async fn browse_directory(&mut self, path: &str) -> Result<Inventory<Value>> {
        let reply = self
            .0
            .call(
                "ruca.ssh.readDirectory",
                Some(serde_json::json!({"dirPath":path})),
            )
            .await?;
        if let Some(failure) = inventory_error(&reply) {
            return Ok(failure);
        }
        Ok(Inventory::Available(browse::checked_listing(
            &reply["result"],
        )?))
    }

    pub async fn terminal_capabilities(&mut self) -> Result<Inventory<Value>> {
        let reply = self
            .0
            .request(RuntimeRequest::HostTerminalCapabilities)
            .await?;
        if let Some(failure) = inventory_error(&reply) {
            return Ok(failure);
        }
        Ok(Inventory::Available(terminal_report(&reply["result"])?))
    }

    /// Read fixed, nonsecret agent IDs from the already authenticated destination.
    pub async fn agents(&mut self) -> Result<AgentInventory> {
        let reply = self
            .0
            .request(RuntimeRequest::DetectAgents { refresh: false })
            .await?;
        if let Some(failure) = inventory_error(&reply) {
            return Ok(failure);
        }
        let agents: Vec<String> =
            serde_json::from_value(reply["result"].clone()).context("Invalid agent inventory")?;
        anyhow::ensure!(
            agents.len() <= 256
                && agents.iter().all(|id| (1..=64).contains(&id.len())
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')),
            "Invalid agent ID"
        );
        Ok(AgentInventory::Available(agents))
    }

    pub async fn platform(&mut self) -> Result<&'static str> {
        let reply = self.0.request(RuntimeRequest::HostPlatform).await?;
        match reply["result"]["platform"].as_str() {
            Some("linux") => Ok("linux"),
            Some("darwin") => Ok("darwin"),
            Some("win32") => Ok("win32"),
            _ => anyhow::bail!("SSH runtime did not return a platform"),
        }
    }
}

fn inventory_error<T>(reply: &Value) -> Option<Inventory<T>> {
    (reply["ok"] == false).then(|| {
        if reply["error"]["code"] == "permission_denied" {
            Inventory::Denied
        } else {
            Inventory::Unsupported
        }
    })
}

fn terminal_report(value: &Value) -> Result<Value> {
    #[derive(serde::Deserialize, serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Report {
        host_platform: String,
        pwsh_available: bool,
        git_bash_available: bool,
        wsl_available: bool,
        wsl_distros: Vec<String>,
    }
    let report: Report = serde_json::from_value(value.clone())?;
    anyhow::ensure!(
        matches!(report.host_platform.as_str(), "darwin" | "linux" | "win32")
            && report.wsl_distros.len() <= 256
            && report.wsl_distros.iter().all(|s| crate::wsl::valid_name(s)),
        "Invalid terminal capabilities"
    );
    Ok(serde_json::to_value(report)?)
}

pub async fn inspect_via_ssh(
    alias: &str,
    offer: Offer,
    request: impl Into<RuntimeRequest>,
) -> Result<Value> {
    let request = request.into();
    tokio::time::timeout(request.query_timeout(20), async {
        connect(alias, offer).await?.request(request).await
    })
    .await
    .context("SSH runtime query timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ssh_terminal_report_keeps_only_public_valid_fields() {
        let value = serde_json::json!({"hostPlatform":"win32","pwshAvailable":true,
            "gitBashAvailable":false,"wslAvailable":true,"wslDistros":["Ubuntu 24.04"]});
        let mut reply = value.clone();
        reply["privatePath"] = "private".into();
        assert_eq!(terminal_report(&reply).unwrap(), value);
        reply["wslDistros"] = serde_json::json!(["private/root"]);
        assert!(terminal_report(&reply).is_err());
        reply["wslDistros"] = serde_json::json!([]);
        reply["pwshAvailable"] = "true".into();
        assert!(terminal_report(&reply).is_err());
    }

    #[test]
    fn accepts_aliases_and_explicit_ports_without_embedded_options() {
        assert_eq!(destination("lab"), Some(("lab".into(), None)));
        assert_eq!(
            destination("ssh://alice@[::1]:2202"),
            Some(("alice@::1".into(), Some(2202)))
        );
        assert_eq!(
            destination("ssh://git@example.org:2222/"),
            Some(("git@example.org".into(), Some(2222)))
        );
        for value in [
            "ssh://a:b@host",
            "ssh://-oPort=2",
            "ssh://host:0",
            "ssh://host/x",
            "ssh://host?a",
            "ssh://a%20b@host",
            "-oProxyCommand=bad",
        ] {
            assert!(!valid_alias(value), "{value}");
        }
    }
}

//! Private, client-local team context and an opt-in tmux shim. Nothing installs to a system directory.
use super::{Connection, Offer};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt, symlink},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::timeout;

#[derive(clap::Subcommand)]
pub enum Action {
    /// Write the launch grant to a new team.json in this existing private directory.
    Prepare {
        #[arg(long)]
        pane_key: String,
        #[arg(long)]
        directory: PathBuf,
    },
    /// Install the Rust tmux shim inside this existing private directory.
    InstallShim {
        #[arg(long)]
        directory: PathBuf,
    },
    /// Invoke a team-scoped command using the saved route.
    Tmux {
        #[arg(long)]
        directory: PathBuf,
        #[arg(last = true, required = true)]
        argv: Vec<String>,
    },
    /// Start a locally selected Claude with the team shim on PATH.
    Launch {
        #[arg(long)]
        directory: PathBuf,
        #[arg(long)]
        claude: PathBuf,
        #[arg(last = true)]
        args: Vec<String>,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Saved {
    host_key: String,
    pairing_file: PathBuf,
    ssh: Option<String>,
    team: String,
    token: String,
    leader: String,
    tmux: String,
}
fn directory(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.is_absolute(),
        "Choose an absolute private team directory"
    );
    let path = fs::canonicalize(path)?;
    let uid = unsafe { libc::geteuid() };
    for (n, p) in path.ancestors().enumerate() {
        let m = p.symlink_metadata()?;
        let owner = m.uid() == uid || (n > 0 && m.uid() == 0);
        let safe = if n == 0 {
            m.mode() & 0o077 == 0
        } else {
            m.mode() & 0o022 == 0 || m.mode() & 0o1000 != 0
        };
        ensure!(
            m.is_dir() && owner && safe,
            "Choose a private owner-controlled team directory"
        );
    }
    Ok(path)
}
fn read(dir: &Path) -> Result<Saved> {
    let f = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join("team.json"))?;
    let m = f.metadata()?;
    ensure!(
        m.is_file()
            && m.uid() == unsafe { libc::geteuid() }
            && m.nlink() == 1
            && m.mode() & 0o077 == 0
            && m.len() <= 16384,
        "The saved team file is not private"
    );
    Ok(serde_json::from_reader(f.take(16385))?)
}
async fn call(offer: Offer, ssh: Option<&str>, name: &str, params: Value) -> Result<Value> {
    ensure!(
        offer.paired_device_id.is_none(),
        "Team tmux requires a runtime pairing"
    );
    timeout(Duration::from_secs(20), async {
        let r = if let Some(alias) = ssh {
            super::ssh::connect(alias, offer)
                .await?
                .call(name, Some(params))
                .await?
        } else {
            Connection::open(offer, true)
                .await?
                .call(name, Some(params))
                .await?
        };
        ensure!(
            r["ok"] == true,
            "Team operation rejected ({})",
            r["error"]["code"].as_str().unwrap_or("team_unavailable")
        );
        Ok(r["result"].clone())
    })
    .await?
}
pub async fn execute(action: Action, link: &Path, ssh: Option<&str>) -> Result<bool> {
    match action {
        Action::Prepare {
            pane_key,
            directory: dir,
        } => {
            let dir = directory(&dir)?;
            ensure!(
                link != Path::new("-"),
                "Use a named pairing file to save the pinned route"
            );
            let link = fs::canonicalize(link)?;
            let offer = Offer::read_file(&link)?;
            let key = offer.pinned_host_key();
            let reply = call(
                offer,
                ssh,
                "agentTeams.prepareLaunch",
                json!({"paneKey":pane_key,"prepareAuth":true}),
            )
            .await?;
            let vars = &reply["launch"]["env"];
            let field = |k: &str| -> Result<String> {
                Ok(vars[k]
                    .as_str()
                    .filter(|v| !v.is_empty() && v.len() <= 512 && !v.chars().any(char::is_control))
                    .context("Invalid team launch reply")?
                    .into())
            };
            let saved = Saved {
                host_key: key,
                pairing_file: link,
                ssh: ssh.map(str::to_owned),
                team: field("ORCA_AGENT_TEAMS_TEAM_ID")?,
                token: field("ORCA_AGENT_TEAMS_TOKEN")?,
                leader: field("TMUX_PANE")?,
                tmux: field("TMUX")?,
            };
            let mut f = tempfile::NamedTempFile::new_in(&dir)?;
            serde_json::to_writer(f.as_file_mut(), &saved)?;
            f.as_file().sync_all()?;
            f.persist_noclobber(dir.join("team.json"))
                .context("Choose a fresh team directory or use its saved context")?;
            println!(
                "{}",
                json!({"prepared":true,"teamId":saved.team,"leaderPane":saved.leader})
            );
        }
        Action::InstallShim { directory: dir } => {
            let dir = directory(&dir)?;
            let shim = dir.join("tmux");
            let exe = fs::canonicalize(env::current_exe()?)?;
            match symlink(&exe, &shim) {
                Ok(()) => (),
                Err(e)
                    if e.kind() == std::io::ErrorKind::AlreadyExists
                        && fs::read_link(&shim).is_ok_and(|p| p == exe) => {}
                Err(e) => return Err(e.into()),
            }
            println!("{}", json!({"shim":shim}));
        }
        Action::Tmux {
            directory: dir,
            argv,
        } => return invoke(&directory(&dir)?, argv, None).await,
        Action::Launch {
            directory: dir,
            claude,
            args,
        } => {
            let dir = directory(&dir)?;
            let saved = read(&dir)?;
            ensure!(
                fs::read_link(dir.join("tmux"))? == fs::canonicalize(env::current_exe()?)?,
                "Install the team shim first"
            );
            ensure!(
                claude.is_absolute() && claude.file_name().is_some_and(|s| s == "claude"),
                "Select the installed Claude executable"
            );
            let mut path = vec![dir.clone()];
            path.extend(
                env::split_paths(&env::var_os("PATH").unwrap_or_default())
                    .filter(|p| p.is_absolute() && p != &dir),
            );
            let mut command = std::process::Command::new(fs::canonicalize(claude)?);
            if !args
                .iter()
                .any(|s| s == "--teammate-mode" || s.starts_with("--teammate-mode="))
            {
                command.args(["--teammate-mode", "auto"]);
            }
            return Err(command
                .args(args)
                .env("PATH", env::join_paths(path)?)
                .env("RUCA_AGENT_TEAM_DIR", &dir)
                .env("TMUX", saved.tmux)
                .env("TMUX_PANE", saved.leader)
                .env("TERM", "screen-256color")
                .env("CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS", "1")
                .env_remove("TERM_PROGRAM")
                .exec()
                .into());
        }
    }
    Ok(true)
}
async fn invoke(dir: &Path, argv: Vec<String>, pane: Option<String>) -> Result<bool> {
    let saved = read(dir)?;
    let offer = Offer::read_file(&saved.pairing_file)?;
    ensure!(
        offer.pinned_host_key() == saved.host_key,
        "Saved team belongs to a different runtime"
    );
    let pane = pane.unwrap_or(saved.leader);
    let reply = call(
        offer,
        saved.ssh.as_deref(),
        "agentTeams.tmuxCompat",
        json!({"teamId":saved.team,"token":saved.token,"envPane":pane,"argv":argv}),
    )
    .await?;
    let result = &reply["tmux"];
    let ok = result["ok"].as_bool().context("Invalid tmux reply")?;
    ensure!(
        result["exitCode"] == if ok { 0 } else { 1 },
        "Invalid tmux status"
    );
    std::io::stdout().write_all(
        result["stdout"]
            .as_str()
            .context("Invalid tmux output")?
            .as_bytes(),
    )?;
    std::io::stderr().write_all(
        result["stderr"]
            .as_str()
            .context("Invalid tmux diagnostic")?
            .as_bytes(),
    )?;
    Ok(ok)
}
pub async fn shim() -> Result<bool> {
    let mut argv = env::args_os();
    let installed = PathBuf::from(argv.next().context("Missing shim")?);
    let dir = env::var_os("RUCA_AGENT_TEAM_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            installed
                .parent()
                .filter(|p| p.is_absolute())
                .map(Path::to_path_buf)
        })
        .context("Launch with a private team directory")?;
    let args = argv
        .map(|v| {
            v.into_string()
                .map_err(|_| anyhow::anyhow!("Invalid tmux argument"))
        })
        .collect::<Result<Vec<_>>>()?;
    invoke(&directory(&dir)?, args, env::var("TMUX_PANE").ok()).await
}

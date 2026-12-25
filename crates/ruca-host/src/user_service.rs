//! Local systemd user service with one private, restart-stable desktop pairing.
mod files;

use super::{Args, Devices, Store, encode_offer, random_token, serve_with_token};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use clap::{Parser, Subcommand};
use files::{Artifact, bytes, directory, exists, private_file, sync_dir, uid};
use ruca_transport::offer::ParsedOffer;
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::File,
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::NamedTempFile;

const UNIT: &str = "ruca-host.service";

#[derive(Subcommand)]
pub(super) enum Action {
    /// Install a user unit and issue a private credential for the fixed host loopback port.
    Install {
        #[arg(long, value_name = "LOOPBACK:PORT")]
        listen: SocketAddr,
    },
    /// Enable the unit for this user's manager and start it now.
    Start,
    /// Restart this service with the same host identity, endpoint and pairing.
    Restart,
    /// Show the manager's current activation state and unit configuration.
    Status,
    /// Stop now and disable automatic activation at login.
    Stop,
    /// Stop, disable and remove the managed unit and pairing file, preserving the host identity.
    Uninstall,
    #[command(hide = true)]
    Run,
}

struct Paths {
    state: PathBuf,
    units: PathBuf,
}
impl Paths {
    fn open(create: bool) -> Result<Self> {
        ensure!(
            uid() != 0,
            "Run as the Linux account that owns this user service"
        );
        let home = PathBuf::from(env::var_os("HOME").context("Missing Linux user home")?);
        directory(&home, false, false)?;
        let config = env::var_os("XDG_CONFIG_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let relative = config
            .strip_prefix(&home)
            .context("The systemd configuration directory must be inside the owner's home")?;
        let mut units = home.clone();
        for part in relative
            .components()
            .chain(Path::new("systemd/user").components())
        {
            let std::path::Component::Normal(name) = part else {
                bail!("Invalid user configuration path");
            };
            units.push(name);
            directory(&units, create, false)?;
        }
        let state = home.join(".ruca-host");
        directory(&state, create, true)?;
        Ok(Self { state, units })
    }
    fn unit(&self) -> PathBuf {
        self.units.join(UNIT)
    }
    fn link(&self) -> PathBuf {
        self.state.join("runtime.link")
    }
    fn id(&self) -> PathBuf {
        self.state.join("host.db")
    }
    fn manifest(&self) -> PathBuf {
        self.state.join("service.json")
    }
    fn lock(&self) -> Result<File> {
        let lock = File::open(&self.state)?;
        lock.lock()?;
        Ok(lock)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Installation {
    format: u8,
    listen: SocketAddr,
    public_key: String,
    executable: PathBuf,
    unit: Artifact,
    link: Artifact,
}
impl Installation {
    fn read(p: &Paths) -> Result<Self> {
        Self::decode(&bytes(private_file(&p.manifest())?)?)
    }
    fn decode(data: &[u8]) -> Result<Self> {
        let m: Self =
            serde_json::from_slice(data).context("Invalid service installation journal")?;
        ensure!(
            m.format == 1 && m.listen.ip().is_loopback() && m.listen.port() != 0,
            "Invalid service address or version"
        );
        Ok(m)
    }
    fn prepare(p: &Paths, addr: SocketAddr, exe: PathBuf) -> Result<Self> {
        ensure!(
            addr.ip().is_loopback() && addr.port() != 0,
            "Choose a fixed loopback address and a nonzero port"
        );
        ensure!(
            !exists(&p.unit())? && !exists(&p.link())?,
            "Existing unit or runtime.link belongs to another installation"
        );
        manager_absent()?;
        let key = if exists(&p.id())? {
            private_file(&p.id())?;
            Devices::existing_public_key(&p.id())
                .context("Existing host.db is not a ruca identity")?
        } else {
            let tmp = NamedTempFile::new_in(&p.state)?;
            let devices = Devices::open(Some(tmp.path()))?;
            let k = *devices.identity()?.1.public_key.as_bytes();
            drop(devices);
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(p.id())?;
            sync_dir(&p.state)?;
            k
        };
        let offer = format!(
            "{}\n",
            encode_offer(addr, &key, &random_token(), None, None)
        );
        let (unit, u) = Artifact::prepare(&p.units, unit_text(&exe)?.as_bytes())?;
        let (link, l) = Artifact::prepare(&p.state, offer.as_bytes())?;
        let saved = Self {
            format: 1,
            listen: addr,
            public_key: STANDARD.encode(key),
            executable: exe,
            unit,
            link,
        };
        let mut manifest = NamedTempFile::new_in(&p.state)?;
        serde_json::to_writer(&mut manifest, &saved)?;
        manifest.write_all(b"\n")?;
        manifest.as_file().sync_all()?;
        // Keep both staged inodes reachable before publishing the journal used by retries.
        u.keep()?;
        l.keep()?;
        sync_dir(&p.units)?;
        sync_dir(&p.state)?;
        manifest.persist_noclobber(p.manifest())?;
        sync_dir(&p.state)?;
        Ok(saved)
    }
    fn credential(&self, p: &Paths) -> Result<String> {
        self.unit.verify(&p.unit())?;
        let raw = self.link.verify(&p.link())?;
        let offer = ParsedOffer::runtime(raw.as_slice())?;
        ensure!(
            offer.endpoint == url::Url::parse(&format!("ws://{}", self.listen))?
                && STANDARD.encode(offer.key) == self.public_key
                && offer.relay.is_none()
                && offer.paired_device_id.is_none(),
            "Pairing no longer matches the service"
        );
        Ok(offer.token)
    }
    fn identity(&self, p: &Paths) -> Result<Devices> {
        private_file(&p.id())?;
        Devices::open_with_key(Some(&p.id()), Some(&self.public_key))
    }
}

fn unit_text(exe: &Path) -> Result<String> {
    let path = exe
        .to_str()
        .context("systemd requires a UTF-8 executable path")?;
    ensure!(
        exe.is_absolute() && !path.chars().any(char::is_control),
        "Invalid service executable path"
    );
    let path = path
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('%', "%%")
        .replace('$', "$$");
    Ok(format!(
        "[Unit]\nDescription=Ruca paired loopback runtime\n\n[Service]\nType=notify\nNotifyAccess=main\nTimeoutStartSec=15s\nExecStart=\"{path}\" service run\nUMask=0077\nRestart=on-failure\nRestartSec=3\n\n[Install]\nWantedBy=default.target\n"
    ))
}

pub(super) fn ready() -> Result<()> {
    use std::os::{
        linux::net::SocketAddrExt,
        unix::{
            ffi::OsStrExt,
            net::{SocketAddr as UnixAddr, UnixDatagram},
        },
    };
    let path = env::var_os("NOTIFY_SOCKET").context("systemd did not supply a readiness socket")?;
    let destination = match path.as_bytes().strip_prefix(b"@") {
        Some(abstract_name) => UnixAddr::from_abstract_name(abstract_name)?,
        None => UnixAddr::from_pathname(path)?,
    };
    UnixDatagram::unbound()?.send_to_addr(b"READY=1", &destination)?;
    Ok(())
}

fn control(args: &[&str]) -> Result<Output> {
    Command::new("/usr/bin/systemctl")
        .args(["--user", "--no-pager"])
        .args(args)
        .output()
        .context("Could not run the Linux user's systemctl")
}
fn checked(args: &[&str]) -> Result<String> {
    let o = control(args)?;
    ensure!(
        o.status.success(),
        "systemctl --user {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&o.stderr).trim()
    );
    Ok(String::from_utf8(o.stdout)?)
}
fn manager_absent() -> Result<()> {
    let o = control(&["show", "-p", "LoadState", "--value", UNIT])?;
    ensure!(
        o.stdout == b"not-found\n",
        "Unit name already exists or the user manager is unavailable: {}",
        String::from_utf8_lossy(&o.stderr).trim()
    );
    Ok(())
}
fn manager_matches(p: &Paths) -> Result<()> {
    let file = checked(&["show", "--property=FragmentPath", "--value", UNIT])?;
    ensure!(
        Path::new(file.trim_end()) == p.unit(),
        "The user manager loaded a different unit"
    );
    ensure!(
        checked(&["show", "--property=DropInPaths", "--value", UNIT])?
            .trim()
            .is_empty(),
        "Unexpected systemd drop-ins on the user unit"
    );
    Ok(())
}

pub(super) async fn execute(action: Action) -> Result<()> {
    let p = Paths::open(matches!(action, Action::Install { .. }))?;
    if matches!(action, Action::Run) {
        let m = Installation::read(&p)?;
        let token = m.credential(&p)?;
        let args = Args::try_parse_from([
            "ruca-host".as_ref(),
            "--listen".as_ref(),
            m.listen.to_string().as_ref(),
            "--identity-file".as_ref(),
            p.id().as_os_str(),
        ])?;
        return serve_with_token(
            args,
            m.identity(&p)?,
            Store::open_default()?,
            None,
            Some(token),
        )
        .await;
    }
    let _lock = p.lock()?;
    if let Action::Install { listen } = action {
        let exe = env::current_exe()?;
        let saved = if exists(&p.manifest())? {
            Installation::read(&p)?
        } else {
            Installation::prepare(&p, listen, exe.clone())?
        };
        ensure!(
            saved.listen == listen && saved.executable == exe,
            "Existing service uses a different executable or endpoint; uninstall it before changing either"
        );
        saved.identity(&p)?;
        saved.link.publish(&p.link())?;
        saved.unit.publish(&p.unit())?;
        checked(&["daemon-reload"])?;
        manager_matches(&p)?;
        println!(
            "Installed {}. Use `ruca-host service start` to enable and start it.",
            p.unit().display()
        );
        return Ok(());
    }
    if matches!(action, Action::Uninstall) && !exists(&p.manifest())? {
        ensure!(
            !exists(&p.link())? && !exists(&p.unit())?,
            "No service journal owns these files"
        );
        println!("Service is already uninstalled.");
        return Ok(());
    }
    let file = private_file(&p.manifest())?;
    let data = bytes(file.try_clone()?)?;
    let saved = Installation::decode(&data)?;
    if matches!(action, Action::Uninstall) {
        let journal = Artifact::existing(&file, &data)?;
        if exists(&p.link())? {
            saved.link.verify(&p.link())?;
        }
        if exists(&p.unit())? {
            saved.unit.verify(&p.unit())?;
            manager_matches(&p)?;
            checked(&["disable", "--now", UNIT])?;
        } else {
            checked(&["daemon-reload"])?;
            manager_absent()?;
        }
        saved.unit.withdraw(&p.unit())?;
        saved.link.withdraw(&p.link())?;
        checked(&["daemon-reload"])?;
        saved.unit.discard_stage(&p.unit())?;
        saved.link.discard_stage(&p.link())?;
        journal.withdraw(&p.manifest())?;
        journal.discard_stage(&p.manifest())?;
        println!(
            "Removed the user unit and its pairing. Host identity retained in {}.",
            p.id().display()
        );
        return Ok(());
    }
    saved.unit.verify(&p.unit())?;
    manager_matches(&p)?;
    match action {
        Action::Start | Action::Restart => {
            saved.credential(&p)?;
            saved.identity(&p)?;
            if matches!(action, Action::Start) {
                checked(&["start", UNIT])?;
                checked(&["enable", UNIT])?;
            } else {
                checked(&["restart", UNIT])?;
            }
            println!(
                "Started {UNIT} at {}. Private pairing: {}.",
                saved.listen,
                p.link().display()
            );
        }
        Action::Status => println!(
            "{}",
            checked(&[
                "show",
                "--property=ActiveState,SubState,UnitFileState,MainPID,FragmentPath",
                UNIT
            ])?
            .trim_end()
        ),
        Action::Stop => {
            checked(&["disable", "--now", UNIT])?;
            println!("Stopped and disabled {UNIT}.");
        }
        _ => unreachable!(),
    }
    Ok(())
}

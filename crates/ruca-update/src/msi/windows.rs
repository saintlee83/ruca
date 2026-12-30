use super::{
    DESKTOP, WAIT, package,
    registration::{self, REFUSED},
    trust,
};
use crate::{Update, copy_hash};
use anyhow::{Context, Result, ensure};
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::{fs::OpenOptionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};
use windows_sys::Win32::{
    Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ},
    System::Threading::CREATE_NO_WINDOW,
};

/// A separate per-user layout. Never take this location from an
/// environment variable or target a different package's installation.
pub fn nsis_installation(program: &Path) -> bool {
    registration::local().is_ok_and(|base| {
        let expected = base.join("Programs/ruca (NSIS)/ruca-desktop.exe");
        ruca_workspace::simplified_path(program) == expected
            && ruca_workspace::canonical_path(program).is_ok_and(|path| path == expected)
            && ruca_sessions::approved_installation(program).is_ok()
    })
}

pub fn supported(update: &Update, program: &Path) -> bool {
    cfg!(target_arch = "x86_64")
        && update.available()
        && update.signed_by_builder()
        && package(update.version(), &update.artifact().file)
        && registration::installed(program).is_ok()
}

/// The only temporary file is the verified MSI. Remove just that file and
/// its empty owner-only directory if the desktop still owns the handoff.
struct Stage {
    folder: PathBuf,
    installer: PathBuf,
    transferred: bool,
}

impl Drop for Stage {
    fn drop(&mut self) {
        if !self.transferred {
            let _ = fs::remove_file(&self.installer);
            let _ = fs::remove_dir(&self.folder);
        }
    }
}

impl Stage {
    fn copy(update: &Update, from: &Path) -> Result<Self> {
        let signed = update.artifact();
        let folder = registration::local()?.join(format!("ruca-msi-{}", uuid::Uuid::new_v4()));
        ensure!(!folder.try_exists()?, REFUSED);
        let secured = ruca_sessions::owner_directory(&folder)?;
        ensure!(ruca_workspace::simplified_path(&secured) == folder, REFUSED);
        let stage = Self {
            installer: folder.join(&signed.file),
            folder,
            transferred: false,
        };
        let input = File::options()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ)
            .open(from)?;
        ensure!(input.metadata()?.is_file(), REFUSED);
        let mut output = File::create_new(&stage.installer)?;
        let (size, hash) = copy_hash(&mut input.take(signed.size + 1), &mut output)?;
        ensure!(
            size == signed.size && hash.eq_ignore_ascii_case(&signed.sha256),
            REFUSED
        );
        output.sync_all()?;
        Ok(stage)
    }
}

/// The system helper must open and pin the reviewed MSI before the
/// desktop may quit. A blocked script or invalid registration leaves the
/// original window running. No editable file contains the script.
pub fn handoff(update: &Update, installer: &Path, program: &Path) -> Result<()> {
    let program = ruca_workspace::simplified_path(program);
    ensure!(supported(update, program), REFUSED);
    let system = trust::system()?;
    let shell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
    let engine = system.join("msiexec.exe");
    let _shell = trust::signed(&shell)?;
    let _engine = trust::signed(&engine)?;
    let mut stage = Stage::copy(update, installer)?;
    let offered = registration::offered(&stage.installer, update.version())?;
    let current = registration::installed(program)?;
    ensure!(!current.eq_ignore_ascii_case(&offered), REFUSED);
    let (_, previous) = copy_hash(&mut File::open(program)?, &mut io::sink())?;
    ensure!(!ruca_workspace::program::replaced(), REFUSED);

    let mut command = Command::new(&shell);
    command
        .env_clear()
        .current_dir(&system)
        .env("PATH", &system)
        .env("SystemRoot", system.parent().context(REFUSED)?)
        .env("WINDIR", system.parent().context(REFUSED)?)
        .env(
            "PSModulePath",
            shell.parent().context(REFUSED)?.join("Modules"),
        )
        .env("RUCA_MSI_ENGINE", &engine)
        .env("RUCA_MSI_PARENT", std::process::id().to_string())
        .env("RUCA_MSI_FILE", &stage.installer)
        .env("RUCA_MSI_PROGRAM", program)
        .env("RUCA_MSI_PREVIOUS", previous)
        .env("RUCA_MSI_HASH", &update.artifact().sha256)
        .env("RUCA_MSI_SIZE", update.artifact().size.to_string())
        .env("RUCA_MSI_CURRENT", current)
        .env("RUCA_MSI_PRODUCT", offered)
        .env("RUCA_MSI_DESKTOP", DESKTOP)
        .env("RUCA_MSI_VERSION", update.version().to_string())
        .env("RUCA_MSI_OLD_VERSION", env!("CARGO_PKG_VERSION"))
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", WAIT])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in [
        "SystemDrive",
        "ProgramData",
        "ProgramFiles",
        "CommonProgramFiles",
        "LOCALAPPDATA",
        "APPDATA",
        "USERPROFILE",
        "TEMP",
        "TMP",
        "COMSPEC",
        "USERNAME",
        "USERDOMAIN",
        "PSExecutionPolicyPreference",
    ] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    for name in ["RUCA_HOME", "ORCA_RUST_HOME", "PATH"] {
        if let Some(value) = env::var_os(name) {
            command.env(format!("RUCA_MSI_REOPEN_{name}"), value);
        }
    }
    let mut child = command.spawn()?;
    let ready = (|| -> Result<()> {
        let mut output = child.stdout.take().context(REFUSED)?;
        let (sent, heard) = mpsc::sync_channel(1);
        std::thread::Builder::new().spawn(move || {
            let mut byte = [0u8];
            let _ = sent.send(output.read_exact(&mut byte).is_ok() && byte == [1]);
        })?;
        ensure!(
            heard.recv_timeout(Duration::from_secs(20)).unwrap_or(false),
            REFUSED
        );
        ensure!(!ruca_workspace::program::replaced(), REFUSED);
        child.stdin.take().context(REFUSED)?.write_all(&[1])?;
        Ok(())
    })();
    if ready.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    } else {
        stage.transferred = true;
        // On Windows the helper owns its process handle after this process ends.
        let _ = std::thread::Builder::new().spawn(move || {
            let _ = child.wait();
        });
    }
    ready
}

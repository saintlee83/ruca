use super::{Distribution, valid_name};
use anyhow::{Context, Result, ensure};
use std::{ffi::OsString, io, os::windows::ffi::OsStringExt, path::PathBuf};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use winreg::{RegKey, enums::HKEY_CURRENT_USER};

pub(super) fn executable() -> Result<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    // The OS supplies the system directory; neither cwd nor PATH selects the credential transport.
    let count = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    ensure!(
        count > 0 && count < buffer.len(),
        "Could not locate Windows System32"
    );
    Ok(PathBuf::from(OsString::from_wide(&buffer[..count])).join("wsl.exe"))
}

pub(super) fn is_available() -> Result<bool> {
    use std::process::{Command, Stdio};
    let mut child = match Command::new(executable()?)
        .arg("--status")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).context("Could not query system WSL status"),
    };
    wait(&mut child)
}

pub(super) fn running(distro: &str) -> Result<bool> {
    use std::{
        io::Read,
        process::{Command, Stdio},
    };
    let mut child = Command::new(executable()?)
        .args(["--list", "--running", "--quiet"])
        .env("WSL_UTF8", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    ensure!(wait(&mut child)?, "WSL running list unavailable");
    let mut bytes = Vec::new();
    child
        .stdout
        .take()
        .context("Missing system WSL output")?
        .take(128 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 128 * 1024, "WSL running list is too large");
    super::running_list_contains(&bytes, distro).context("Invalid WSL running list encoding")
}

fn wait(child: &mut std::process::Child) -> Result<bool> {
    use std::{
        thread,
        time::{Duration, Instant},
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.success()),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(40)),
            result => {
                let _ = child.kill();
                child.wait()?;
                result?;
                anyhow::bail!("WSL status query timed out");
            }
        }
    }
}

pub(super) fn registrations() -> Result<Vec<Distribution>> {
    let key = match RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Lxss")
    {
        Ok(key) => key,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).context("Could not read WSL registrations"),
    };
    let mut rows = Vec::new();
    for (i, subkey) in key.enum_keys().enumerate() {
        ensure!(i < 256, "Too many WSL registration entries");
        let name = subkey?;
        let Ok(id) = uuid::Uuid::parse_str(&name) else {
            continue;
        };
        let entry = match key.open_subkey(&name) {
            Ok(entry) => entry,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).context("Could not read a WSL registration"),
        };
        let name: String = match entry.get_value("DistributionName") {
            Ok(name) => name,
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).context("Could not read WSL distribution name"),
        };
        if valid_name(&name) {
            let version = entry
                .get_value::<u32, _>("Version")
                .ok()
                .filter(|v| matches!(v, 1 | 2));
            rows.push(Distribution { id, name, version });
        }
    }
    rows.sort_by_key(|row| row.name.to_ascii_lowercase());
    Ok(rows)
}

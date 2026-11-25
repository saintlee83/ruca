//! Lifetime of the one foreground host started by the signed preparation channel.
use super::{Offer, Registration, auth, stdio_tunnel};
use anyhow::{Context, Result, ensure};
use std::{
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};
use tempfile::NamedTempFile;
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout},
};

pub(super) fn address(offer: &Offer) -> Result<SocketAddr> {
    ensure!(
        offer.endpoint.path() == "/" && offer.endpoint.query().is_none(),
        "Expected the enrolled host listener"
    );
    let target = stdio_tunnel::loopback_target(offer)?;
    let target = target
        .strip_prefix("localhost:")
        .map(|p| format!("127.0.0.1:{p}"))
        .unwrap_or(target);
    let addr: SocketAddr = target.parse()?;
    ensure!(
        addr.ip().is_loopback() && addr.port() != 0,
        "Expected a fixed loopback port"
    );
    Ok(addr)
}

pub(super) struct Output {
    file: NamedTempFile,
    path: PathBuf,
}

impl Output {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let path = std::path::absolute(path)?;
        let leaf = path.file_name().context("Choose a new pairing file")?;
        let parent = path
            .parent()
            .context("Choose a private pairing directory")?;
        ensure!(
            parent.symlink_metadata()?.is_dir(),
            "Choose an existing private pairing directory"
        );
        #[cfg(unix)]
        let parent = orca_sessions::existing_owner_directory(parent)?;
        #[cfg(windows)]
        let parent = orca_sessions::owner_directory(parent)?;
        let path = parent.join(leaf);
        ensure!(
            matches!(path.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
            "Choose an unused path for the new pairing file"
        );
        Ok(Self {
            file: NamedTempFile::new_in(parent)?,
            path,
        })
    }

    pub(super) fn publish(
        mut self,
        link: &str,
        expected_key: &str,
        old: Option<&Offer>,
        addr: SocketAddr,
    ) -> Result<(PathBuf, Offer)> {
        let fresh = Offer::read(link.as_bytes())
            .map_err(|_| anyhow::anyhow!("Invalid foreground pairing link"))?;
        ensure!(
            fresh.pinned_host_key() == expected_key
                && old.is_none_or(|old| fresh.token != old.token)
                && fresh.paired_device_id.is_none()
                && fresh.relay.is_none()
                && address(&fresh)? == addr,
            "Foreground host identity or endpoint does not match the registration"
        );
        writeln!(self.file, "{link}")?;
        self.file.as_file().sync_all()?;
        self.file
            .persist_noclobber(&self.path)
            .context("Choose an unused path for the new pairing file")?;
        Ok((self.path, fresh))
    }
}

pub struct Running<'a> {
    registration: Registration<'a>,
    ssh: Child,
    control: ChildStdin,
    // Keep both OpenSSH output pipes attached until it exits.
    _output: BufReader<ChildStdout>,
    _diagnostic: Option<auth::Diagnostic>,
}

impl<'a> Running<'a> {
    pub(super) fn new(
        registration: Registration<'a>,
        ssh: Child,
        control: ChildStdin,
        output: BufReader<ChildStdout>,
        diagnostic: Option<auth::Diagnostic>,
    ) -> Self {
        Self {
            registration,
            ssh,
            control,
            _output: output,
            _diagnostic: diagnostic,
        }
    }

    pub async fn wait(mut self) -> Result<()> {
        let mut review = tokio::time::interval(Duration::from_secs(1));
        let interrupt = tokio::signal::ctrl_c();
        tokio::pin!(interrupt);
        loop {
            tokio::select! {
                signal = &mut interrupt => { signal?; break; }
                status = self.ssh.wait() => {
                    ensure!(status?.success(), "Foreground SSH host disconnected");
                    return Ok(());
                }
                _ = review.tick() => self.registration.check()?,
            }
        }
        self.control.shutdown().await?;
        drop(self.control);
        let _ = tokio::time::timeout(Duration::from_secs(5), self.ssh.wait()).await;
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use base64::{
        Engine,
        engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    };
    use std::os::unix::fs::PermissionsExt;

    fn link(key: u8, endpoint: &str, token: &str) -> String {
        URL_SAFE_NO_PAD.encode(serde_json::json!({
            "v":2,"scope":"runtime","endpoint":endpoint,"publicKeyB64":STANDARD.encode([key;32]),"deviceToken":token
        }).to_string())
    }

    #[test]
    fn foreground_pairing_is_private_bound_to_the_pinned_address_and_never_clobbers() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
        let path = dir.path().join("new.link");
        let old = link(1, "ws://localhost:80", "fixture-old");
        let previous = Offer::read(old.as_bytes())?;
        let addr = address(&previous)?;
        for rejected in [
            old,
            link(2, "ws://127.0.0.1:80", "fixture-new"),
            link(1, "ws://[::1]:80", "fixture-new"),
            link(1, "ws://127.0.0.1:80/path", "fixture-new"),
        ] {
            assert!(
                Output::open(&path)?
                    .publish(
                        &rejected,
                        &previous.pinned_host_key(),
                        Some(&previous),
                        addr
                    )
                    .is_err()
            );
            assert!(!path.exists());
        }
        let valid = link(1, "ws://127.0.0.1:80", "fixture-new");
        let first = Output::open(&path)?;
        let racing = Output::open(&path)?;
        first.publish(&valid, &previous.pinned_host_key(), Some(&previous), addr)?;
        assert!(
            racing
                .publish(&valid, &previous.pinned_host_key(), Some(&previous), addr)
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&path)?.trim(), valid);
        assert_eq!(path.metadata()?.permissions().mode() & 0o077, 0);
        assert!(Output::open(&path).is_err());
        Ok(())
    }
}

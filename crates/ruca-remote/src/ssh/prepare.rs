//! Owner-initiated installation over a single authenticated, registered OpenSSH login.
use super::{auth, command, fixed_destination, stdio_tunnel};
use crate::Offer;
use anyhow::{Context, Result, ensure};
use ruca_update::runtime::guest::GuestPackage;
use ruca_workspace::{Environment, Store};
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};

mod attach;
mod foreground;
pub use attach::attach;
pub use foreground::Running;

const BOOTSTRAP: &str = include_str!("prepare/bootstrap.sh");

struct Registration<'a> {
    store: &'a Store,
    name: &'a str,
    binding: (String, Environment),
    offer: Offer,
}

impl<'a> Registration<'a> {
    fn open(store: &'a Store, name: &'a str) -> Result<Self> {
        let binding = store.pin_ssh_environment(name)?;
        let offer = Offer::read_environment(&binding.1)?;
        stdio_tunnel::loopback_target(&offer)?;
        ensure!(
            offer.relay.is_none(),
            "Select a direct runtime SSH registration"
        );
        Ok(Self {
            store,
            name,
            binding,
            offer,
        })
    }
    fn check(&self) -> Result<()> {
        ensure!(
            self.store.pinned_ssh_environments()?.get(self.name) == Some(&self.binding),
            "SSH registration changed during preparation"
        );
        let current = Offer::read_environment(&self.binding.1)?;
        ensure!(
            current.relay.is_none()
                && current.key == self.offer.key
                && current.token == self.offer.token
                && current.paired_device_id == self.offer.paired_device_id
                && current.endpoint == self.offer.endpoint,
            "SSH registration credential changed during preparation"
        );
        Ok(())
    }
}

async fn line<R: AsyncRead + Unpin>(reader: &mut BufReader<R>) -> Result<String> {
    let mut bytes = Vec::new();
    (&mut *reader)
        .take(16 * 1024)
        .read_until(b'\n', &mut bytes)
        .await?;
    ensure!(
        bytes.pop() == Some(b'\n'),
        "SSH guest preparation interrupted or returned an oversized response"
    );
    String::from_utf8(bytes).context("Invalid guest response")
}

enum Login<'a> {
    Saved(Box<Registration<'a>>),
    New {
        store: &'a Store,
        name: &'a str,
        ssh: &'a str,
        port: std::num::NonZeroU16,
    },
}

impl Login<'_> {
    fn check(&self) -> Result<()> {
        match self {
            Self::Saved(r) => r.check(),
            Self::New { store, name, .. } => Ok(store.check_new_environment(name)?),
        }
    }
    fn listen_address(&self) -> Result<std::net::SocketAddr> {
        match self {
            Self::Saved(r) => foreground::address(&r.offer),
            Self::New { port, .. } => Ok((std::net::Ipv4Addr::LOCALHOST, port.get()).into()),
        }
    }
}

pub async fn install<'a>(
    store: &'a Store,
    name: &'a str,
    feed: &Path,
    key: &Path,
    update: bool,
    pairing_out: Option<&Path>,
) -> Result<(Value, Option<Running<'a>>)> {
    prepare(
        Login::Saved(Box::new(Registration::open(store, name)?)),
        feed,
        key,
        update,
        pairing_out,
        false,
    )
    .await
}

pub async fn activate<'a>(
    store: &'a Store,
    name: &'a str,
    feed: &Path,
    key: &Path,
    update: bool,
    pairing_out: &Path,
) -> Result<(Value, Option<Running<'a>>)> {
    prepare(
        Login::Saved(Box::new(Registration::open(store, name)?)),
        feed,
        key,
        update,
        Some(pairing_out),
        true,
    )
    .await
}

pub async fn enroll<'a>(
    store: &'a Store,
    name: &'a str,
    ssh: &'a str,
    port: std::num::NonZeroU16,
    feed: &Path,
    key: &Path,
    pairing_out: &Path,
) -> Result<(Value, Option<Running<'a>>)> {
    prepare(
        Login::New {
            store,
            name,
            ssh,
            port,
        },
        feed,
        key,
        false,
        Some(pairing_out),
        false,
    )
    .await
}

async fn prepare<'a>(
    login: Login<'a>,
    feed: &Path,
    key: &Path,
    update: bool,
    pairing_out: Option<&Path>,
    activate: bool,
) -> Result<(Value, Option<Running<'a>>)> {
    login.check()?;
    let output_file = pairing_out.map(foreground::Output::open).transpose()?;
    if output_file.is_some() {
        login.listen_address()?;
    }
    let (name, addr) = match &login {
        Login::Saved(r) => (
            r.name,
            r.binding
                .1
                .ssh
                .as_deref()
                .context("Expected a registered SSH destination")?,
        ),
        Login::New { name, ssh, .. } => (*name, *ssh),
    };
    let (mut ssh, destination) = command(addr)?;
    ssh.arg("-x");
    let report = auth::configure(&mut ssh).await;
    let mut command = fixed_destination(ssh, &destination);
    // Only this immutable program is quoted into the SSH server's login shell.
    // Package paths, credentials, environment names and remote output never enter it.
    command.arg(format!(
        "exec /bin/sh -c '{}'",
        BOOTSTRAP.replace('\'', "'\"'\"'")
    ));
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(if report {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .kill_on_drop(true)
        .spawn()
        .context("Could not start OpenSSH")?;
    let mut diagnostic = child.stderr.take().map(auth::Diagnostic::start);
    let mut stdin = child.stdin.take().context("OpenSSH stdin unavailable")?;
    let mut output = BufReader::new(child.stdout.take().context("OpenSSH stdout unavailable")?);
    let greeting = match tokio::time::timeout(Duration::from_secs(20), line(&mut output)).await {
        Ok(Ok(greeting)) => greeting,
        error => {
            if let Some(report) = &mut diagnostic
                && report.rejected(&mut child).await
            {
                return Err(auth::AuthenticationFailed.into());
            }
            error.context("SSH guest probe timed out")?.context(
                "Check the registered SSH login, host key, and GNU/Linux guest utilities",
            )?
        }
    };
    ensure!(
        greeting != "RUCA-SSH-UNSAFE-STAGING",
        "Expected a root-owned guest /tmp with sticky protection when writable"
    );
    let arch = greeting
        .strip_prefix("RUCA-SSH-PREPARE/1 ")
        .context("Expected a registered GNU/Linux SSH login")?
        .to_owned();
    let package = {
        let feed = feed.to_owned();
        let key = key.to_owned();
        let arch = arch.clone();
        tokio::task::spawn_blocking(move || GuestPackage::verify(&feed, &key, &arch)).await??
    };
    let operation = if matches!(login, Login::New { .. }) {
        "install-enroll"
    } else {
        match (update, output_file.is_some()) {
            (false, false) => "install",
            (true, false) => "update",
            (false, true) => "install-run",
            (true, true) => "update-run",
        }
    };
    let file = package
        .archive
        .file_name()
        .and_then(|s| s.to_str())
        .context("Invalid verified archive")?;
    let mut entries = Vec::new();
    for path in [
        &package.feed,
        &package.public_key,
        &package.updater,
        &package.archive,
    ] {
        let input = tokio::fs::File::open(path).await?;
        entries.push((input.metadata().await?.len(), input));
    }
    let header = format!(
        "{operation} {file} {} {} {} {} {} {}\n",
        entries[0].0,
        entries[1].0,
        entries[2].0,
        entries[3].0,
        package.updater_sha256,
        package.publisher
    );
    login.check()?;
    let transfer = async {
        stdin.write_all(header.as_bytes()).await?;
        for (expected, mut input) in entries {
            let copied = tokio::io::copy(&mut input, &mut stdin).await?;
            ensure!(copied == expected, "Verified local snapshot changed");
        }
        stdin.flush().await?;
        ensure!(
            line(&mut output).await? == "RUCA-SSH-READY/1",
            "Guest did not acknowledge the complete transfer"
        );
        login.check()?;
        stdin.write_all(b"APPLY\n").await?;
        stdin.flush().await?;
        let reply = line(&mut output).await?;
        ensure!(
            reply != "RUCA-SSH-PUBLISHER-MISMATCH",
            "Different managed SSH runtime publisher"
        );
        let result: Value =
            serde_json::from_str(&reply).context("Invalid guest installer reply")?;
        ensure!(
            result["healthy"] == true
                && result["active"] == package.version
                && result["publisherSha256"] == package.publisher
                && result["archiveSha256"] == package.archive_sha256,
            "Guest did not select the verified release"
        );
        let dir = result["activeDirectory"]
            .as_str()
            .context("Missing SSH runtime directory")?;
        let (home, slot) = dir
            .rsplit_once("/.ruca-ssh-runtime/versions/")
            .context("Unexpected SSH runtime directory")?;
        ensure!(
            home.starts_with('/')
                && home.len() <= 4096
                && home[1..].split('/').all(|c| !matches!(c, "" | "." | ".."))
                && !home.chars().any(char::is_control)
                && uuid::Uuid::parse_str(slot).is_ok_and(|id| id.to_string() == slot),
            "Invalid SSH runtime slot"
        );
        let mut status = json!({
            "environment": name, "architecture": arch, "version": package.version,
            "archiveSha256": package.archive_sha256, "directory": dir,
            "host": format!("{dir}/ruca-host"), "client": format!("{dir}/ruca-remote")
        });
        let running = if let Some(file) = output_file {
            let addr = login.listen_address()?;
            login.check()?;
            let mut expected_key = match &login {
                Login::Saved(r) => r.offer.pinned_host_key(),
                Login::New { .. } => "NEW".to_owned(),
            };
            let request = format!("RUN {slot} {} {expected_key} {addr}\n", package.host_sha256);
            stdin.write_all(request.as_bytes()).await?;
            stdin.flush().await?;
            if matches!(login, Login::New { .. }) {
                use base64::{Engine, engine::general_purpose::STANDARD};
                let identity: Value = serde_json::from_str(&line(&mut output).await?)?;
                let key = identity["publicKeyB64"]
                    .as_str()
                    .context("Missing signed host identity")?;
                let bytes: [u8; 32] = STANDARD
                    .decode(key)?
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("Invalid SSH runtime identity"))?;
                expected_key = STANDARD.encode(bytes);
                ensure!(expected_key == key, "Invalid SSH runtime identity");
                login.check()?;
                stdin
                    .write_all(format!("PIN {expected_key}\n").as_bytes())
                    .await?;
                stdin.flush().await?;
            }
            let ready = line(&mut output)
                .await
                .context("The signed guest host did not start with its enrolled identity")?;
            let link = ready
                .strip_prefix("RUCA-SSH-HOST/1 ")
                .context("The guest host did not confirm startup")?;
            login.check()?;
            let prior = match &login {
                Login::Saved(r) => Some(&r.offer),
                Login::New { .. } => None,
            };
            let (path, fresh) = file.publish(link, &expected_key, prior, addr)?;
            let registration = match login {
                Login::Saved(mut r) if activate => {
                    r.binding = r
                        .store
                        .renew_ssh_pairing(r.name, &r.binding, path.clone())
                        .with_context(|| {
                            format!(
                                "Could not activate the new private access link at {}",
                                path.display()
                            )
                        })?;
                    r.offer = fresh;
                    r.check()?;
                    *r
                }
                Login::Saved(r) => *r,
                Login::New {
                    store, name, ssh, ..
                } => {
                    let env = Environment {
                        pairing_file: path.clone(),
                        host_key: expected_key,
                        ssh: Some(ssh.to_owned()),
                    };
                    let binding = store.add_pinned_ssh_environment(name, env)
                        .with_context(|| format!("Could not register the new SSH environment. Its private access link is at {}", path.display()))?;
                    let registration = Registration {
                        store,
                        name,
                        binding,
                        offer: fresh,
                    };
                    registration.check()?;
                    registration
                }
            };
            status["pairingFile"] = json!(path);
            status["listen"] = json!(addr);
            Some(Running::new(registration, child, stdin, output, diagnostic))
        } else {
            stdin.shutdown().await?;
            ensure!(
                child.wait().await?.success(),
                "SSH guest installation failed"
            );
            None
        };
        Ok((status, running))
    };
    tokio::time::timeout(Duration::from_secs(240), transfer)
        .await
        .context("SSH guest transfer or installation timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{
        Engine,
        engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    };

    #[test]
    fn changing_the_credential_or_reenrolling_the_same_ssh_login_loses_approval() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().join("profile"));
        let link = dir.path().join("runtime.link");
        let key = STANDARD.encode([73; 32]);
        let write = |token: &str| {
            std::fs::write(
                &link,
                URL_SAFE_NO_PAD.encode(
                    json!({
                        "v":2,"scope":"runtime","endpoint":"ws://127.0.0.1:4400",
                        "publicKeyB64":key,"deviceToken":token
                    })
                    .to_string(),
                ),
            )
        };
        write("fixture-device-one")?;
        let env = Environment {
            pairing_file: link.clone(),
            host_key: key.clone(),
            ssh: Some("fixture".into()),
        };
        store.add_environment("test", env.clone())?;
        let registration = Registration::open(&store, "test")?;
        registration.check()?;
        write("fixture-device-two")?;
        assert!(registration.check().is_err());
        write("fixture-device-one")?;
        store.remove_environment("test")?;
        store.add_environment("test", env)?;
        assert!(registration.check().is_err());
        Ok(())
    }

    #[test]
    fn enrolling_a_login_claims_only_its_own_vacant_name() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path().join("profile"));
        let link = dir.path().join("runtime.link");
        let key = STANDARD.encode([73; 32]);
        std::fs::write(
            &link,
            URL_SAFE_NO_PAD.encode(
                json!({
                    "v":2,"scope":"runtime","endpoint":"ws://127.0.0.1:4400",
                    "publicKeyB64":key,"deviceToken":"fixture-fresh"
                })
                .to_string(),
            ),
        )?;
        let env = Environment {
            pairing_file: link,
            host_key: key,
            ssh: Some("fixture".to_owned()),
        };
        assert!(store.check_new_environment(" bad ").is_err());
        store.check_new_environment("lab")?;
        let binding = store.add_pinned_ssh_environment("lab", env.clone())?;
        assert_eq!(store.pin_ssh_environment("lab")?, binding);
        assert!(store.check_new_environment("lab").is_err());
        assert!(
            store
                .add_pinned_ssh_environment("lab", env.clone())
                .is_err()
        );
        let r = Registration::open(&store, "lab")?;
        store.remove_environment("lab")?;
        let new = store.add_pinned_ssh_environment("lab", env)?;
        assert_ne!(binding.0, new.0);
        assert!(
            store
                .renew_ssh_pairing("lab", &binding, binding.1.pairing_file.clone())
                .is_err()
        );
        let next_path = dir.path().join("next.link");
        std::fs::copy(&binding.1.pairing_file, &next_path)?;
        let renewed = store.renew_ssh_pairing("lab", &new, next_path.clone())?;
        assert_ne!(new.0, renewed.0);
        assert_eq!(
            renewed.1.pairing_file,
            ruca_workspace::canonical_path(&next_path)?
        );
        assert_eq!(store.pin_ssh_environment("lab")?, renewed);
        assert!(r.check().is_err());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_interrupted_transfer_or_revoked_apply_cleans_the_private_guest_stage() -> Result<()>
    {
        use ring::digest::{SHA256, digest};
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir()?;
        let scratch = temp.path().to_str().unwrap();
        assert!(!scratch.contains(['\'', '"', '$', '`', '\\', '\n']));
        let script = BOOTSTRAP.replace("/tmp/ruca-ssh-guest.", &format!("{scratch}/stage."));
        for complete in [false, true] {
            let mut child = tokio::process::Command::new("/bin/sh")
                .args(["-c", &script])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()?;
            let mut output = BufReader::new(child.stdout.take().unwrap());
            assert!(line(&mut output).await?.starts_with("RUCA-SSH-PREPARE/1 "));
            let mut input = child.stdin.take().unwrap();
            let hash = digest(&SHA256, b"X")
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>();
            input
                .write_all(
                    format!("install ruca-backend-1.0.0-linux-x64.tar.gz 1 1 1 1 {hash} {hash}\n")
                        .as_bytes(),
                )
                .await?;
            if complete {
                input.write_all(b"XXXX").await?;
                input.flush().await?;
                assert_eq!(line(&mut output).await?, "RUCA-SSH-READY/1");
                let stage = std::fs::read_dir(temp.path())?.next().unwrap()?;
                assert_eq!(stage.metadata()?.permissions().mode() & 0o777, 0o700);
                input.write_all(b"CANCEL\n").await?;
            } else {
                input.write_all(b"X").await?;
            }
            drop(input);
            assert!(!child.wait().await?.success());
            assert!(std::fs::read_dir(temp.path())?.next().is_none());
        }
        Ok(())
    }
}

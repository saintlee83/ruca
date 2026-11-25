//! Prepare one registered guest using its immutable Lxss GUID and a signed local bundle.
use super::Distribution;
use anyhow::{Context, Result, ensure};
use orca_update::runtime::guest::GuestPackage;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};
use uuid::Uuid;

const ROOT: &str = ".ruca-wsl-runtime";
const OUTPUT_LIMIT: u64 = 16 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    distro: Uuid,
    uid: u32,
    user: String,
    home: String,
    slot: Uuid,
    publisher: String,
    bridge_sha256: String,
}

fn file_path(profile: &Path, id: Uuid) -> PathBuf {
    profile.join("wsl-guests").join(format!("{id}.json"))
}

// Checking a WSL UNC or traversing a junction can start a second distribution.
fn check_profile(profile: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::{
            os::windows::fs::MetadataExt,
            path::{Component, Prefix},
        };
        ensure!(
            matches!(profile.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))),
            "WSL preparation requires a local drive for the Windows profile"
        );
        let mut current = PathBuf::new();
        for component in profile.components() {
            ensure!(
                component != Component::ParentDir,
                "Expected an absolute local Windows profile"
            );
            current.push(component.as_os_str());
            if matches!(component, Component::Normal(_)) {
                match fs::symlink_metadata(&current) {
                    Ok(m) => ensure!(
                        m.file_attributes() & 0x400 == 0,
                        "Unexpected reparse point in WSL profile"
                    ),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                    Err(e) => return Err(e.into()),
                }
            }
        }
    }
    #[cfg(not(windows))]
    let _ = profile;
    Ok(())
}

fn regular(path: &Path) -> Result<()> {
    let m = fs::symlink_metadata(path)?;
    ensure!(m.is_file(), "Expected a regular WSL preparation file");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            m.file_attributes() & 0x400 == 0,
            "Unexpected WSL preparation file reparse point"
        );
    }
    Ok(())
}

fn selection(profile: &Path, id: Uuid) -> Result<Option<Selection>> {
    check_profile(&profile.join("wsl-guests"))?;
    let file = file_path(profile, id);
    match fs::symlink_metadata(&file) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => {
            other?;
        }
    }
    orca_sessions::owner_directory(&profile.join("wsl-guests"))?;
    regular(&file)?;
    let mut bytes = Vec::new();
    File::open(file)?.take(8193).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= 8192, "Invalid guest selection");
    let s: Selection = serde_json::from_slice(&bytes)?;
    ensure!(
        s.distro == id && valid_home(&s.home) && digest(&s.publisher) && digest(&s.bridge_sha256),
        "Invalid guest selection"
    );
    Ok(Some(s))
}

fn safe_stage_parent(stat: &str) -> bool {
    stat.strip_prefix("0:")
        .and_then(|raw| u32::from_str_radix(raw, 16).ok())
        .is_some_and(|mode| {
            mode & 0o170000 == 0o040000 && (mode & 0o022 == 0 || mode & 0o1000 != 0)
        })
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit())
}

fn valid_home(home: &str) -> bool {
    home.len() <= 4096
        && home.starts_with('/')
        && !home.contains('\\')
        && !home.chars().any(char::is_control)
        && home[1..].split('/').all(|s| !matches!(s, "" | "." | ".."))
        && !["/mnt", "/proc", "/dev", "/sys", "/run", "/tmp"]
            .iter()
            .any(|p| {
                home == *p
                    || home
                        .strip_prefix(p)
                        .is_some_and(|tail| tail.starts_with('/'))
            })
}

struct Guest<'a> {
    wsl: &'a Path,
    id: Uuid,
    user: Option<String>,
}

impl<'a> Guest<'a> {
    async fn default_user(wsl: &'a Path, id: Uuid) -> Result<Self> {
        let mut guest = Self {
            wsl,
            id,
            user: None,
        };
        let user = guest.exec("/usr/bin/id", &["-un"], None, 15).await?;
        ensure!(
            !user.is_empty()
                && user.len() <= 255
                && !user.starts_with('-')
                && user
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.$".contains(&b)),
            "Unsupported WSL default account name"
        );
        guest.user = Some(user);
        Ok(guest)
    }

    fn command(&self, program: &str) -> Result<Command> {
        let mut command = Command::new(self.wsl);
        command
            .current_dir(self.wsl.parent().context("Invalid system WSL path")?)
            .args(["--distribution-id", &self.id.braced().to_string()]);
        if let Some(user) = &self.user {
            command.args(["--user", user]);
        }
        command.args(["--cd", "~", "--exec", program]);
        Ok(command)
    }

    async fn exec(
        &self,
        program: &str,
        args: &[&str],
        input: Option<&Path>,
        seconds: u64,
    ) -> Result<String> {
        let stdin = match input {
            Some(path) => Stdio::from(File::open(path)?),
            None => Stdio::null(),
        };
        let mut child = self
            .command(program)?
            .args(args)
            .env("WSL_UTF8", "1")
            .stdin(stdin)
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("Could not start system WSL")?;
        tokio::time::timeout(Duration::from_secs(seconds), async {
            let mut result = Vec::new();
            child
                .stdout
                .take()
                .context("Missing WSL command output")?
                .take(OUTPUT_LIMIT + 1)
                .read_to_end(&mut result)
                .await?;
            ensure!(
                result.len() as u64 <= OUTPUT_LIMIT,
                "Guest command output exceeds limit"
            );
            ensure!(
                child.wait().await?.success(),
                "Guest command failed ({})",
                program.rsplit('/').next().unwrap_or(program)
            );
            let output = std::str::from_utf8(&result)?.trim_end_matches(['\r', '\n']);
            Ok(output.to_owned())
        })
        .await
        .context("Guest command timed out")?
    }

    async fn identity(&self) -> Result<(u32, String)> {
        let uid = self.exec("/usr/bin/id", &["-u"], None, 15).await?.parse()?;
        let home = self.exec("/bin/pwd", &["-P"], None, 15).await?;
        ensure!(
            valid_home(&home),
            "Expected a canonical Linux home directory in the guest"
        );
        Ok((uid, home))
    }

    async fn verify_hash(&self, path: &str, expected: &str) -> Result<()> {
        let output = self
            .exec("/usr/bin/sha256sum", &["--", path], None, 60)
            .await?;
        ensure!(
            output.split_once("  ") == Some((expected, path)),
            "Guest executable checksum mismatch"
        );
        Ok(())
    }
}

pub(super) async fn bridge(
    wsl: &Path,
    distro: &Distribution,
    profile: &Path,
) -> Result<Option<Command>> {
    let Some(s) = selection(profile, distro.id)? else {
        return Ok(None);
    };
    let guest = Guest::default_user(wsl, distro.id).await?;
    let (uid, home) = guest.identity().await?;
    ensure!(
        uid == s.uid && home == s.home && guest.user.as_deref() == Some(&s.user),
        "Prepared WSL guest default user or home changed"
    );
    let path = format!("{home}/{ROOT}/versions/{}/ruca-remote", s.slot);
    guest.verify_hash(&path, &s.bridge_sha256).await?;
    Ok(Some(guest.command(&path)?))
}

fn prepare_lock(profile: &Path, guid: Uuid) -> Result<File> {
    check_profile(&profile.join("wsl-guests"))?;
    if !profile.exists() {
        orca_sessions::owner_directory(profile)?;
    }
    let dir = orca_sessions::owner_directory(&profile.join("wsl-guests"))?;
    let lock_path = dir.join(format!("{guid}.lock"));
    let lock = match File::create_new(&lock_path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            regular(&lock_path)?;
            File::options().read(true).write(true).open(&lock_path)?
        }
        Err(e) => return Err(e.into()),
    };
    lock.try_lock()
        .context("Another preparation owns this WSL distribution")?;
    Ok(lock)
}

pub(super) async fn install(
    wsl: &Path,
    distro: &Distribution,
    profile: &Path,
    feed: &Path,
    key: &Path,
    update: bool,
) -> Result<Value> {
    let _lock = prepare_lock(profile, distro.id)?;
    let prior = selection(profile, distro.id)?;
    let guest = Guest::default_user(wsl, distro.id).await?;
    let (uid, home) = guest.identity().await?;
    if let Some(prior) = &prior {
        ensure!(
            prior.uid == uid && prior.home == home && guest.user.as_deref() == Some(&prior.user),
            "Prepared WSL guest default user or home changed"
        );
    }
    let arch = guest.exec("/usr/bin/uname", &["-m"], None, 15).await?;
    let package = GuestPackage::verify(feed, key, &arch)?;
    ensure!(
        prior
            .as_ref()
            .is_none_or(|s| s.publisher == package.publisher),
        "Different guest runtime publisher"
    );
    let parent = guest
        .exec("/usr/bin/stat", &["-c", "%u:%f", "--", "/tmp"], None, 15)
        .await?;
    ensure!(
        safe_stage_parent(&parent),
        "Expected a root-owned guest /tmp with sticky protection when writable"
    );
    let stage = format!("/tmp/ruca-wsl-{}", Uuid::new_v4());
    guest
        .exec("/bin/mkdir", &["-m", "700", "--", &stage], None, 15)
        .await?;
    let name = package
        .archive
        .file_name()
        .and_then(|x| x.to_str())
        .context("Invalid verified archive")?;
    let updater = format!("{stage}/ruca-update");
    let manifest = format!("{stage}/release.json");
    let publisher = format!("{stage}/publisher.pub");
    let archive = format!("{stage}/{name}");
    let outcome = async {
        for (source, dest) in [
            (&package.updater, &updater),
            (&package.feed, &manifest),
            (&package.public_key, &publisher),
            (&package.archive, &archive),
        ] {
            let output = format!("of={dest}");
            guest
                .exec(
                    "/bin/dd",
                    &[&output, "bs=65536", "conv=excl", "status=none"],
                    Some(source),
                    180,
                )
                .await?;
        }
        guest.verify_hash(&updater, &package.updater_sha256).await?;
        guest
            .exec("/bin/chmod", &["700", "--", &updater], None, 15)
            .await?;
        let root = format!("{home}/{ROOT}");
        let operation = if update { "update" } else { "install" };
        let output = guest
            .exec(
                &updater,
                &[
                    "runtime",
                    "--root",
                    &root,
                    operation,
                    "--feed",
                    &manifest,
                    "--public-key",
                    &publisher,
                ],
                None,
                240,
            )
            .await?;
        let result: Value = serde_json::from_str(&output)?;
        ensure!(
            result["healthy"] == true
                && result["active"] == package.version
                && result["publisherSha256"] == package.publisher
                && result["archiveSha256"] == package.archive_sha256,
            "Guest runtime did not select the verified release"
        );
        let directory = result["activeDirectory"]
            .as_str()
            .context("Missing installed runtime directory")?;
        let prefix = format!("{root}/versions/");
        let slot: Uuid = directory
            .strip_prefix(&prefix)
            .context("Unexpected guest runtime directory")?
            .parse()?;
        ensure!(
            directory == format!("{prefix}{slot}"),
            "Unexpected guest runtime slot"
        );
        let bridge = format!("{directory}/ruca-remote");
        guest.verify_hash(&bridge, &package.bridge_sha256).await?;
        let selected = Selection {
            distro: distro.id,
            uid,
            home,
            slot,
            user: guest.user.clone().context("Missing guest user")?,
            publisher: package.publisher,
            bridge_sha256: package.bridge_sha256,
        };
        let summary = json!({
            "distribution": distro.name, "id": distro.id, "architecture": arch,
            "version": package.version, "bridge": bridge, "archiveSha256": package.archive_sha256,
        });
        Ok::<_, anyhow::Error>((selected, summary))
    }
    .await;
    let cleanup = async {
        guest
            .exec(
                "/bin/rm",
                &["-f", "--", &updater, &manifest, &publisher, &archive],
                None,
                15,
            )
            .await?;
        guest.exec("/bin/rmdir", &["--", &stage], None, 15).await
    }
    .await;
    let (selected, result) = outcome?;
    cleanup.context("Guest preparation stage cleanup failed; retry preparation")?;
    let file = file_path(profile, distro.id);
    let mut pending =
        tempfile::NamedTempFile::new_in(file.parent().context("Invalid WSL profile")?)?;
    pending.write_all(&serde_json::to_vec(&selected)?)?;
    pending.as_file().sync_all()?;
    pending.persist(file)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparation_accepts_only_normalized_native_guest_home_paths() {
        for path in [
            "/",
            "/mnt/c/Users/me",
            "/proc/self",
            "/tmp/item",
            "/root/../tmp",
            "/a//b",
            "/home/a\n",
            "/home/a\\b",
        ] {
            assert!(!valid_home(path), "{path:?}");
        }
        assert!(valid_home("/home/개발 사용자"));
        assert!(valid_home("/root"));
    }

    #[test]
    fn private_stage_needs_a_trusted_parent_directory() {
        for raw in ["0:43ff", "0:41ed"] {
            assert!(safe_stage_parent(raw));
        }
        for raw in ["0:41ff", "1001:43ff", "0:a3ff", "0:83ff", "0:garbage"] {
            assert!(!safe_stage_parent(raw));
        }
    }

    #[tokio::test]
    async fn concurrent_prepare_stops_before_invoking_a_guest() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let profile = dir.path().join("profile");
        let id = Uuid::new_v4();
        let distro = Distribution {
            id,
            name: "Fixture".into(),
            version: None,
        };
        let _lock = prepare_lock(&profile, id)?;
        let absent = dir.path().join("missing");
        let error = install(&absent, &distro, &profile, &absent, &absent, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Another preparation"));
        assert!(selection(&profile, id)?.is_none());
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    #[ignore = "requires a signed packaged Linux release and a native non-/tmp test parent"]
    async fn signed_guest_install_and_prepared_bridge() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        use tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
        };
        let env = |k: &str| -> Result<PathBuf> {
            std::env::var_os(k)
                .map(PathBuf::from)
                .with_context(|| format!("Set {k}"))
        };
        let temp = tempfile::tempdir_in(env("RUCA_TEST_WSL_PARENT")?)?;
        let profile = temp.path().join("windows-profile");
        let home = temp.path().join("guest home");
        fs::create_dir(&home)?;
        let wsl = temp.path().join("wsl.exe");
        let id = Uuid::new_v4();
        fs::write(
            &wsl,
            format!(
                r#"#!/usr/bin/env python3
import os, sys
assert sys.argv[1:3] == ["--distribution-id", "{guid}"]
args=sys.argv[3:]
if args[:1] == ["--user"]:
    import pwd
    assert args[1] == pwd.getpwuid(os.getuid()).pw_name
    args=args[2:]
else:
    assert args[3:] == ["/usr/bin/id","-un"]
assert args[:3] == ["--cd","~","--exec"]
home = os.path.join(os.path.dirname(__file__), "guest home")
os.chdir(home)
os.environ["HOME"] = home
os.execv(args[3],args[3:])
"#,
                guid = id.braced()
            ),
        )?;
        fs::set_permissions(&wsl, fs::Permissions::from_mode(0o700))?;
        let distro = Distribution {
            id,
            name: "Ruca Guest QA".into(),
            version: Some(2),
        };
        let feed = env("RUCA_TEST_WSL_FEED")?;
        let key = env("RUCA_TEST_WSL_KEY")?;
        let first = install(&wsl, &distro, &profile, &feed, &key, false).await?;
        let mut command = bridge(&wsl, &distro, &profile)
            .await?
            .context("Missing prepared bridge")?;
        let path = first["bridge"].as_str().unwrap().to_owned();
        assert_eq!(
            install(&wsl, &distro, &profile, &feed, &key, false).await?,
            first
        );
        assert_eq!(
            install(&wsl, &distro, &profile, &feed, &key, true).await?,
            first
        );
        let replacement = Distribution {
            id: Uuid::new_v4(),
            name: distro.name.clone(),
            version: Some(2),
        };
        assert!(bridge(&wsl, &replacement, &profile).await?.is_none());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let mut proc = command
            .args(["wsl-stdio", &listener.local_addr()?.to_string()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        tokio::time::timeout(Duration::from_secs(15), async {
            let (mut peer, _) = listener.accept().await?;
            let mut stdout = proc.stdout.take().unwrap();
            let mut stdin = proc.stdin.take().unwrap();
            let bytes = b"\x00\xffWSL\n";
            stdin.write_all(bytes).await?;
            let mut response = [0; 6];
            peer.read_exact(&mut response).await?;
            assert_eq!(&response, bytes);
            peer.write_all(bytes).await?;
            stdout.read_exact(&mut response).await?;
            assert_eq!(&response, bytes);
            drop(peer);
            drop(stdin);
            ensure!(proc.wait().await?.success(), "Guest bridge failed");
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let foreign_key = temp.path().join("other.pub");
        fs::write(&foreign_key, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=")?;
        assert!(
            install(&wsl, &distro, &profile, &feed, &foreign_key, true)
                .await
                .is_err()
        );
        assert!(bridge(&wsl, &distro, &profile).await?.is_some());
        let mut permissions = fs::metadata(&path)?.permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(&path, permissions)?;
        fs::write(&path, b"changed fixture")?;
        assert!(bridge(&wsl, &distro, &profile).await.is_err());
        Ok(())
    }
}

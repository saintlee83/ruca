use anyhow::{Context, Result, ensure};
use flate2::{Compression, write::GzEncoder};
use serde_json::Value;
use std::{
    fs::{self, File},
    io::{Cursor, Write},
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tar::{Builder, Header};
use zip::{ZipWriter, write::SimpleFileOptions};

const TOOLS: [&str; 10] = [
    "ruca",
    "ruca-host",
    "ruca-remote",
    "ruca-session",
    "ruca-update",
    "ruca-relay-edge",
    "ruca-relay-fence-broker",
    "ruca-relay-ingress",
    "ruca-push-gateway",
    "ruca-connector-wake",
];
struct Releases {
    root: PathBuf,
    dir: PathBuf,
    key: PathBuf,
    public: PathBuf,
}
fn cli(args: &[&str]) -> Result<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_ruca-update"))
        .args(args)
        .output()?)
}
fn success(output: Output) -> Result<String> {
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}
impl Releases {
    fn new(dir: &Path) -> Result<Self> {
        let key = dir.join("key.der");
        let public = dir.join("publisher");
        success(cli(&[
            "keygen",
            "--private-key",
            key.to_str().unwrap(),
            "--public-key",
            public.to_str().unwrap(),
        ])?)?;
        Ok(Self {
            root: dir.join("managed"),
            dir: dir.to_owned(),
            key,
            public,
        })
    }
    fn archive(&self, version: &str, extra: Option<&str>) -> Result<PathBuf> {
        let platform = format!(
            "{}-{}",
            std::env::consts::OS,
            match std::env::consts::ARCH {
                "aarch64" => "arm64",
                "x86_64" => "x64",
                other => other,
            }
        );
        let base = format!("ruca-backend-{version}-{platform}");
        let dest = self.dir.join(format!(
            "{base}{}",
            if cfg!(windows) { ".zip" } else { ".tar.gz" }
        ));
        let mut names = TOOLS
            .iter()
            .map(|s| format!("{s}{}", std::env::consts::EXE_SUFFIX))
            .collect::<Vec<_>>();
        names.push("LICENSE".to_owned());
        if let Some(extra) = extra {
            names.push(extra.to_owned());
        }
        if cfg!(windows) {
            let mut zip = ZipWriter::new(File::create(&dest)?);
            for name in names {
                zip.start_file(format!("{base}/{name}"), SimpleFileOptions::default())?;
                write!(zip, "{version} {name}")?;
            }
            zip.finish()?;
        } else {
            let mut tar = Builder::new(GzEncoder::new(File::create(&dest)?, Compression::fast()));
            for name in names {
                let mut header = Header::new_ustar();
                let path = format!("{base}/{name}");
                header.as_mut_bytes()[..path.len()].copy_from_slice(path.as_bytes());
                let data = format!("{version} {name}");
                header.set_size(data.len() as u64);
                header.set_mode(if name == "LICENSE" { 0o644 } else { 0o755 });
                header.set_cksum();
                tar.append(&header, Cursor::new(data.as_bytes()))?;
            }
            tar.into_inner()?.finish()?;
        }
        Ok(dest)
    }
    fn feed(&self, version: &str, extra: Option<&str>) -> Result<(PathBuf, PathBuf)> {
        let archive = self.archive(version, extra)?;
        let feed = self.dir.join(format!("release-{version}.json"));
        success(cli(&[
            "sign",
            "--release",
            version,
            "--private-key",
            self.key.to_str().unwrap(),
            "--output",
            feed.to_str().unwrap(),
            "--artifact",
            &format!("{}={}", ruca_update::target(), archive.display()),
        ])?)?;
        Ok((feed, archive))
    }
    fn invoke(&self, action: &str, feed: Option<&Path>, tail: &[&str]) -> Result<Output> {
        let mut args = vec!["runtime", "--root", self.root.to_str().unwrap(), action];
        if let Some(f) = feed {
            args.extend([
                "--feed",
                f.to_str().unwrap(),
                "--public-key",
                self.public.to_str().unwrap(),
            ]);
        }
        args.extend(tail);
        cli(&args)
    }
    fn action(&self, action: &str, feed: Option<&Path>) -> Result<Value> {
        Ok(serde_json::from_str(&success(self.invoke(
            action,
            feed,
            &[],
        )?)?)?)
    }
    fn tool(&self) -> Result<PathBuf> {
        Ok(PathBuf::from(success(self.invoke(
            "path",
            None,
            &["ruca-host"],
        )?)?))
    }
}
#[test]
fn local_runtime_install_update_rollback_and_exact_recovery() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let r = Releases::new(temp.path())?;
    let (first, _) = r.feed("0.1.0", None)?;
    let (second, archive) = r.feed("0.2.0", None)?;
    let initial = r.action("install", Some(&first))?;
    assert_eq!(initial["active"], "0.1.0");
    assert_eq!(r.action("install", Some(&first))?, initial);
    assert!(!r.invoke("rollback", None, &[])?.status.success());
    let path = r.tool()?;
    assert!(fs::read_to_string(&path)?.starts_with("0.1.0"));
    let old = fs::read(&archive)?;
    fs::write(&archive, b"truncated")?;
    assert!(!r.invoke("update", Some(&second), &[])?.status.success());
    assert_eq!(r.tool()?, path);
    fs::write(&archive, &old)?;
    let newest = r.action("update", Some(&second))?;
    assert_eq!(newest["previous"], "0.1.0");
    assert!(!r.invoke("update", Some(&first), &[])?.status.success());
    let good = r.tool()?;
    assert_ne!(good, path);
    fs::write(&good, b"tampered")?;
    assert_eq!(r.action("status", None)?["healthy"], false);
    assert!(!r.invoke("path", None, &["ruca-host"])?.status.success());
    assert!(!r.invoke("recover", Some(&first), &[])?.status.success());
    assert_eq!(r.action("recover", Some(&second))?["healthy"], true);
    assert!(fs::read_to_string(r.tool()?)?.starts_with("0.2.0"));
    assert_eq!(r.action("rollback", None)?["active"], "0.1.0");
    assert_eq!(r.action("rollback", None)?["active"], "0.1.0");
    let (middle, _) = r.feed("0.1.5", None)?;
    assert!(!r.invoke("update", Some(&middle), &[])?.status.success());
    assert_eq!(r.action("update", Some(&second))?["active"], "0.2.0");
    assert!(!r.invoke("path", None, &["../ruca-host"])?.status.success());
    Ok(())
}

#[test]
fn rejects_untrusted_publisher_and_unknown_member_with_no_partial_activation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let r = Releases::new(temp.path())?;
    let (first, _) = r.feed("0.1.0", None)?;
    let (extra, _) = r.feed("0.2.0", Some("../outside"))?;
    let initial = r.action("install", Some(&first))?;
    assert!(!r.invoke("update", Some(&extra), &[])?.status.success());
    assert_eq!(r.action("status", None)?, initial);
    let other = tempfile::tempdir()?;
    let mut foreign = Releases::new(other.path())?;
    foreign.root = r.root.clone();
    let (feed, _) = foreign.feed("0.3.0", None)?;
    assert!(!foreign.invoke("update", Some(&feed), &[])?.status.success());
    assert_eq!(r.action("status", None)?, initial);
    assert!(!r.root.join("outside").exists());
    let state: Value = serde_json::from_slice(&fs::read(r.root.join("runtime.json"))?)?;
    assert!(
        state["active"]["id"]
            .as_str()
            .context("No active slot")?
            .len()
            > 10
    );
    Ok(())
}

#[test]
fn concurrent_retries_publish_one_complete_version() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let r = Releases::new(tmp.path())?;
    let (feed, _) = r.feed("1.0.0", None)?;
    let commands = (0..2)
        .map(|_| {
            Command::new(env!("CARGO_BIN_EXE_ruca-update"))
                .arg("runtime")
                .arg("--root")
                .arg(&r.root)
                .arg("install")
                .arg("--feed")
                .arg(&feed)
                .arg("--public-key")
                .arg(&r.public)
                .stdout(std::process::Stdio::piped())
                .spawn()
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    for child in commands {
        success(child.wait_with_output()?)?;
    }
    assert_eq!(fs::read_dir(r.root.join("versions"))?.count(), 1);
    assert_eq!(r.action("status", None)?["healthy"], true);
    Ok(())
}

#[cfg(unix)]
#[test]
fn dangling_managed_lock_and_replaced_executable_are_rejected() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = tempfile::tempdir()?;
    let r = Releases::new(tmp.path())?;
    let (feed, _) = r.feed("1.0.0", None)?;
    fs::create_dir(&r.root)?;
    fs::set_permissions(&r.root, fs::Permissions::from_mode(0o700))?;
    let outside = tmp.path().join("outside");
    let lock = r.root.join("runtime.lock");
    symlink(&outside, &lock)?;
    assert!(!r.invoke("install", Some(&feed), &[])?.status.success());
    assert!(!outside.exists());
    fs::remove_file(lock)?;
    r.action("install", Some(&feed))?;
    let binary = r.tool()?;
    fs::rename(&binary, &outside)?;
    symlink(&outside, &binary)?;
    assert_eq!(r.action("status", None)?["healthy"], false);
    assert!(!r.invoke("path", None, &["ruca-host"])?.status.success());
    Ok(())
}

#[test]
fn paired_runtime_approvals_are_bound_to_the_selected_publisher_release_and_initial_state()
-> Result<()> {
    use ruca_update::runtime::{
        Runtime,
        paired::{Operation::*, Review},
    };
    let temp = tempfile::tempdir()?;
    let releases = Releases::new(temp.path())?;
    let (feed, archive) = releases.feed("0.1.0", None)?;
    let (second, other) = releases.feed("0.2.0", None)?;
    let runtime = Runtime::open(&releases.root, true)?;
    assert!(Runtime::try_open(&releases.root).is_err());
    let source = |path: &Path| Some((path.to_path_buf(), releases.public.clone()));
    let mut current = Review::capture(&runtime, None, None)?;
    let snapshot = current.status(&runtime)?;
    assert_eq!(snapshot["installed"], false);
    assert!(
        current
            .apply(&runtime, Install, snapshot["approval"].as_str().unwrap())
            .is_err()
    );
    let mut offer = Review::capture(&runtime, Some(Install), source(&feed))?;
    let first = offer.check(&runtime)?;
    assert_eq!(first["release"]["version"], "0.1.0");
    assert!(
        !first
            .to_string()
            .contains(&temp.path().display().to_string())
    );
    let approval = first["approval"].as_str().unwrap();
    assert!(offer.stage(&runtime, "stale").is_err());
    assert!(offer.apply(&runtime, Recover, approval).is_err());
    let original = fs::read(&feed)?;
    fs::copy(&second, &feed)?;
    assert!(offer.check(&runtime).is_err());
    assert!(offer.apply(&runtime, Install, approval).is_err());
    fs::write(&feed, original)?;
    let archive_bytes = fs::read(&archive)?;
    fs::write(&archive, b"truncated")?;
    assert!(offer.stage(&runtime, approval).is_err());
    fs::write(&archive, &archive_bytes)?;
    for _ in 0..2 {
        assert_eq!(offer.stage(&runtime, approval)?["staged"], true);
    }
    fs::write(&archive, b"replaced after staging")?;
    let installed = offer.apply(&runtime, Install, approval)?;
    assert!(
        installed["healthy"] == true
            && installed["installed"] == true
            && installed["completed"] == true
    );
    assert_eq!(installed["active"], "0.1.0");
    assert!(installed.get("activeDirectory").is_none());
    assert_eq!(offer.apply(&runtime, Install, approval)?, installed);
    fs::write(&archive, archive_bytes)?;
    assert!(current.status(&runtime)?["stale"] == true);
    assert!(Review::capture(&runtime, Some(Install), source(&feed)).is_err());
    assert!(Review::capture(&runtime, Some(Recover), source(&second)).is_err());
    let mut update = Review::capture(&runtime, Some(Update), source(&second))?;
    let status = update.status(&runtime)?;
    let key = status["approval"].as_str().unwrap();
    let bytes = fs::read(&other)?;
    fs::write(&other, b"corrupt")?;
    assert!(update.apply(&runtime, Update, key).is_err());
    assert_eq!(runtime.status()?["active"], "0.1.0");
    fs::write(&other, bytes)?;
    let updated = update.apply(&runtime, Update, key)?;
    assert_eq!(updated["active"], "0.2.0");
    assert_eq!(updated["previous"], "0.1.0");
    assert!(offer.apply(&runtime, Install, approval).is_err());

    let mut stale_rollback = Review::capture(&runtime, Some(Rollback), None)?;
    let approval = stale_rollback.status(&runtime)?;
    fs::write(runtime.tool("ruca-host")?, b"damaged")?;
    let mut recovery = Review::capture(&runtime, Some(Recover), source(&second))?;
    let selected = recovery.status(&runtime)?;
    assert_eq!(selected["healthy"], false);
    let repaired = recovery.apply(&runtime, Recover, selected["approval"].as_str().unwrap())?;
    assert_eq!(repaired["healthy"], true);
    assert!(
        stale_rollback
            .apply(&runtime, Rollback, approval["approval"].as_str().unwrap())
            .is_err()
    );
    let mut rollback = Review::capture(&runtime, Some(Rollback), None)?;
    let approved = rollback.status(&runtime)?;
    let previous = rollback.apply(&runtime, Rollback, approved["approval"].as_str().unwrap())?;
    assert_eq!(previous["active"], "0.1.0");
    assert_eq!(previous["highest"], "0.2.0");
    assert!(
        !previous
            .to_string()
            .contains(&temp.path().display().to_string())
    );
    Ok(())
}

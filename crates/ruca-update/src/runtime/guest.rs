//! Snapshot a local signed Linux release before sending anything executable to a guest.
use super::{TOOLS, archive, platform_base};
use crate::{Download, MAX_MANIFEST, Source, Update, bounded, read_key};
use anyhow::{Result, ensure};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

pub struct GuestPackage {
    _snapshot: TempDir,
    pub feed: PathBuf,
    pub public_key: PathBuf,
    pub archive: PathBuf,
    pub updater: PathBuf,
    pub host_sha256: String,
    pub updater_sha256: String,
    pub bridge_sha256: String,
    pub version: String,
    pub publisher: String,
    pub archive_sha256: String,
}

impl GuestPackage {
    pub fn verify(feed: &Path, key: &Path, arch: &str) -> Result<Self> {
        let (platform, machine) = match arch {
            "aarch64" => ("linux-aarch64", 183u16),
            "x86_64" => ("linux-x86_64", 62u16),
            _ => anyhow::bail!("Unsupported guest Linux architecture"),
        };
        local_input(feed)?;
        local_input(key)?;
        let snapshot = tempfile::tempdir()?;
        let manifest = snapshot.path().join("release.json");
        let public_key = snapshot.path().join("publisher.pub");
        for (source, destination, limit) in
            [(feed, &manifest, MAX_MANIFEST), (key, &public_key, 1024)]
        {
            let file = File::open(source)?;
            ensure!(
                file.metadata()?.is_file(),
                "Expected a regular release input"
            );
            fs::write(destination, bounded(file, limit)?)?;
        }
        let mut update = Update::verified(
            Source::Local(manifest.clone()),
            &read_key(&public_key)?,
            true,
            platform,
        )?;
        // Read the sibling named by the verified manifest once. Everything subsequently
        // transferred comes from this snapshot, including the exact key and manifest.
        update.source = Source::Local(feed.to_owned());
        local_input(&feed.with_file_name(&update.artifact.file))?;
        let archive = update.download_verified(snapshot.path(), &Download::default())?;
        let contents = snapshot.path().join("tools");
        fs::create_dir(&contents)?;
        let files = archive::extract(
            &archive,
            &contents,
            &platform_base(&update.version, platform)?,
            false,
        )?;
        for tool in TOOLS {
            let mut elf = [0; 20];
            File::open(contents.join(tool))?.read_exact(&mut elf)?;
            ensure!(
                &elf[..7] == b"\x7fELF\x02\x01\x01" && elf[18..20] == machine.to_le_bytes(),
                "Signed package contains the wrong Linux executable architecture"
            );
        }
        Ok(Self {
            _snapshot: snapshot,
            feed: manifest,
            public_key,
            archive,
            updater: contents.join("ruca-update"),
            host_sha256: files["ruca-host"].sha256.clone(),
            updater_sha256: files["ruca-update"].sha256.clone(),
            bridge_sha256: files["ruca-remote"].sha256.clone(),
            version: update.version.to_string(),
            publisher: update.publisher,
            archive_sha256: update.artifact.sha256.to_ascii_lowercase(),
        })
    }
}

fn local_input(file: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use std::{
            os::windows::fs::MetadataExt,
            path::{Component, Prefix},
        };
        let file = std::path::absolute(file)?;
        ensure!(
            matches!(file.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))),
            "Expected a local drive release file"
        );
        let mut path = PathBuf::new();
        for component in file.components() {
            path.push(component.as_os_str());
            if matches!(component, Component::Normal(_)) {
                ensure!(
                    fs::symlink_metadata(&path)?.file_attributes() & 0x400 == 0,
                    "Release files must be on a local path without reparse points"
                );
            }
        }
    }
    ensure!(
        fs::symlink_metadata(file)?.is_file(),
        "Expected a regular local release file"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Release, describe, sign};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use flate2::{Compression, write::GzEncoder};
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::{collections::BTreeMap, io::Write};

    fn release(dir: &Path, key: &Ed25519KeyPair, machine: u16, missing: bool) -> Result<PathBuf> {
        let base = "ruca-backend-1.0.0-linux-arm64";
        let name = dir.join(format!("{base}.tar.gz"));
        let mut tar = tar::Builder::new(GzEncoder::new(File::create(&name)?, Compression::fast()));
        for tool in TOOLS.iter().copied().chain(["LICENSE"]) {
            if missing && tool == "ruca-host" {
                continue;
            }
            let mut bytes = [0; 64];
            bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
            bytes[18..20].copy_from_slice(&machine.to_le_bytes());
            let mut h = tar::Header::new_gnu();
            h.set_mode(0o755);
            h.set_size(bytes.len() as u64);
            h.set_cksum();
            tar.append_data(&mut h, format!("{base}/{tool}"), &bytes[..])?;
        }
        tar.into_inner()?.finish()?;
        let release = Release {
            version: "1.0.0".parse()?,
            artifacts: BTreeMap::from([("linux-aarch64".into(), describe(&name)?)]),
        };
        let feed = dir.join("release.json");
        fs::write(&feed, sign(&release, key)?)?;
        Ok(feed)
    }

    #[test]
    fn package_requires_trusted_complete_linux_guest_archive_and_snapshots_bytes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let k = Ed25519KeyPair::from_seed_unchecked(&[17; 32]).unwrap();
        let public = dir.path().join("publisher.pub");
        fs::write(&public, STANDARD.encode(k.public_key().as_ref()))?;
        let feed = release(dir.path(), &k, 183, false)?;
        let valid = GuestPackage::verify(&feed, &public, "aarch64")?;
        assert!(GuestPackage::verify(&feed, &public, "x86_64").is_err());
        assert!(GuestPackage::verify(&feed, &public, "i686").is_err());
        let archive = feed.with_file_name(valid.archive.file_name().unwrap());
        File::options()
            .append(true)
            .open(&archive)?
            .write_all(b"tampered")?;
        assert!(GuestPackage::verify(&feed, &public, "aarch64").is_err());
        assert_eq!(describe(&valid.archive)?.sha256, valid.archive_sha256);
        release(dir.path(), &k, 62, false)?;
        assert!(GuestPackage::verify(&feed, &public, "aarch64").is_err());
        release(dir.path(), &k, 183, true)?;
        assert!(GuestPackage::verify(&feed, &public, "aarch64").is_err());
        release(dir.path(), &k, 183, false)?;
        fs::write(&public, STANDARD.encode([0; 32]))?;
        assert!(GuestPackage::verify(&feed, &public, "aarch64").is_err());
        Ok(())
    }
}

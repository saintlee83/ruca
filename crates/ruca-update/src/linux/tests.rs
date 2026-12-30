use super::*;
use ring::signature::KeyPair;

const FEED: &str = "https://updates.example.org/release.json";
const CONTENTS: &[u8] = b"the package selected in the desktop";

fn proposal(file: &str, version: Version) -> Result<(Vec<u8>, String)> {
    let signing = Ed25519KeyPair::from_seed_unchecked(&[76; 32]).unwrap();
    let key = STANDARD.encode(signing.public_key());
    let release = Release {
        version,
        artifacts: BTreeMap::from([(
            target(),
            Artifact {
                file: file.to_owned(),
                sha256: hex::encode(digest::digest(&digest::SHA256, CONTENTS)),
                size: CONTENTS.len() as u64,
            },
        )]),
    };
    let signed = sign(&release, &signing)?;
    let update = Update::from_manifest(Source::parse(FEED)?, &key, false, &target(), signed)?;
    let mut stream = vec![];
    send(CONTENTS, &mut stream, &update)?;
    Ok((stream, key))
}

#[test]
fn the_manager_only_sees_a_private_verified_copy() -> Result<()> {
    let staging = tempfile::tempdir()?;
    for (file, tool, action) in [
        ("ruca-99.deb", "/usr/bin/dpkg", "--install"),
        ("ruca-99.rpm", "/usr/bin/rpm", "--upgrade"),
    ] {
        let (mut stream, key) = proposal(file, Version::new(99, 0, 0))?;
        let pinned = pin(stream.as_slice(), (FEED, &key), staging.path())?;
        stream.fill(0);
        assert_eq!((pinned.tool, pinned.action), (tool, action));
        assert_eq!(pinned.package.file_name(), Some(std::ffi::OsStr::new(file)));
        assert_eq!(fs::read(&pinned.package)?, CONTENTS);
        let parent = pinned.package.parent().unwrap();
        assert_eq!(parent.parent(), Some(staging.path()));
        assert_eq!(parent.metadata()?.mode() & 0o077, 0);
        assert_eq!(pinned.package.metadata()?.mode() & 0o077, 0);
        drop(pinned);
        assert_eq!(fs::read_dir(staging.path())?.count(), 0);
    }
    Ok(())
}

#[test]
fn a_changed_stream_cannot_be_published_as_the_reviewed_package() -> Result<()> {
    let staging = tempfile::tempdir()?;
    let (stream, key) = proposal("ruca-99.deb", Version::new(99, 0, 0))?;
    let wrong = STANDARD.encode([9; 32]);
    assert!(pin(stream.as_slice(), (FEED, &wrong), staging.path()).is_err());
    let mut changed = stream.clone();
    *changed.last_mut().unwrap() ^= 1;
    for input in [
        vec![],
        vec![0xff; 4],
        stream[..stream.len() - 1].to_vec(),
        changed,
        [stream.as_slice(), b"extra"].concat(),
        proposal("ruca-99.zip", Version::new(99, 0, 0))?.0,
        proposal("ruca-older.deb", Version::new(0, 0, 0))?.0,
    ] {
        assert!(pin(input.as_slice(), (FEED, &key), staging.path()).is_err());
        assert_eq!(fs::read_dir(staging.path())?.count(), 0);
    }
    Ok(())
}

#[test]
fn package_tools_and_staging_cannot_come_from_a_user_directory() -> Result<()> {
    let folder = tempfile::tempdir()?;
    assert!(!system_path(Path::new("ruca-update")));
    let file = folder.path().join("ruca-update");
    fs::write(&file, b"stand-in")?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o777))?;
    assert!(!system_path(&file));
    let link = folder.path().join("link");
    std::os::unix::fs::symlink(&file, &link)?;
    assert!(!system_path(&link));
    assert!(!supported("ruca.AppImage"));
    Ok(())
}

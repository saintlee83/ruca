use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use ruca_update::{Download, Release, Update, describe, sign, target};
use semver::Version;
use std::{collections::BTreeMap, fs};
#[test]
fn installable_payload_needs_a_trusted_signature_matching_bytes_and_new_version() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let pkg = tmp.path().join("ruca-test.zip");
    let legacy = tmp.path().join("orca-rust-test.zip");
    fs::write(&legacy, b"legacy installer")?;
    assert_eq!(describe(&legacy)?.file, "orca-rust-test.zip");
    let pubkey = tmp.path().join("publisher.pub");
    let feed = tmp.path().join("release.json");
    let out = tmp.path().join("downloads");
    fs::create_dir(&out)?;
    fs::write(&pkg, b"test installer")?;
    let doc = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    let key = Ed25519KeyPair::from_pkcs8(doc.as_ref()).unwrap();
    fs::write(&pubkey, STANDARD.encode(key.public_key()))?;
    let mut release = Release {
        version: Version::new(99, 0, 0),
        artifacts: BTreeMap::from([(target(), describe(&pkg)?)]),
    };
    fs::write(&feed, sign(&release, &key)?)?;
    let u = Update::check(feed.to_str().unwrap(), &pubkey)?;
    fs::write(&pkg, b"evil payload!!")?;
    assert!(u.download(&out, &Download::default()).is_err());
    assert_eq!(fs::read_dir(&out)?.count(), 0);
    fs::write(&pkg, b"test installer")?;
    let staged = u.download(&out, &Download::default())?;
    assert_eq!(fs::read(&staged)?, b"test installer");
    assert!(u.download(&out, &Download::default()).is_err());
    release.version = Version::new(0, 0, 1);
    fs::write(&feed, sign(&release, &key)?)?;
    assert!(!Update::check(feed.to_str().unwrap(), &pubkey)?.available());
    fs::write(&pubkey, STANDARD.encode([0u8; 32]))?;
    assert!(Update::check(feed.to_str().unwrap(), &pubkey).is_err());
    Ok(())
}

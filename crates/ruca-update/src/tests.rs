//! The parts that need a server, a download cut short or a source in the build. What a signature
//! has to match is in `tests/releases.rs`.
use super::*;
use reqwest::Certificate;
use ring::{rand::SystemRandom, signature::KeyPair};
use rustls::{
    ServerConfig, ServerConnection, StreamOwned,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use std::{cell::Cell, net::TcpListener, panic::catch_unwind, sync::Arc, thread};

#[path = "../../../tests/support/loopback_tls.rs"]
mod loopback_tls;

/// Answers over TLS as the path says, one thread for each connection.
fn serve(listener: TcpListener, tls: Arc<ServerConfig>, plain: String) {
    let port = listener.local_addr().unwrap().port();
    for stream in listener.incoming().map_while(Result::ok) {
        let (tls, plain) = (tls.clone(), plain.clone());
        thread::spawn(move || -> Result<()> {
            let mut stream = StreamOwned::new(ServerConnection::new(tls)?, stream);
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte)?;
                head.push(byte[0]);
            }
            let head = String::from_utf8(head)?;
            let path = head.split(' ').nth(1).context("Expected a path")?;
            // Closed, as the bytes below would else be the start of the next answer.
            let moved = |to: String| {
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n\
                     Connection: close\r\n\r\n"
                )
            };
            let answer = match path.strip_prefix("/again/") {
                Some("0") => moved(format!("https://localhost:{port}/file")),
                Some(n) => moved(format!("/again/{}", n.parse::<u8>()? - 1)),
                None if path == "/plain" => moved(plain),
                None => "HTTP/1.1 200 OK\r\nContent-Length: 8\r\nConnection: close\r\n\r\n".into(),
            };
            stream.write_all(answer.as_bytes())?;
            for byte in b"verified" {
                stream.write_all(&[*byte])?;
                stream.flush()?;
                match path {
                    "/slow" => thread::sleep(Duration::from_secs(1)),
                    // Until the client gives up.
                    "/still" => drop(stream.read(&mut [0])),
                    "/cut" => return Ok(()),
                    _ => {}
                }
            }
            stream.conn.send_close_notify();
            Ok(stream.flush()?)
        });
    }
}

#[test]
fn only_https_is_followed_and_only_a_server_that_stands_still_is_given_up() -> Result<()> {
    let dir = tempfile::tempdir()?;
    loopback_tls::certificates(dir.path())?;
    let file = |name| dir.path().join(name);
    let _ = rustls::crypto::ring::default_provider().install_default();
    let tls = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from_pem_file(file("server.pem"))?],
            PrivateKeyDer::from_pem_file(file("server.key"))?,
        )?;
    let plain = TcpListener::bind("127.0.0.1:0")?;
    plain.set_nonblocking(true)?;
    let address = format!("http://{}/file?key=secret", plain.local_addr()?);
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let base = Url::parse(&format!("https://{}", listener.local_addr()?))?;
    thread::spawn(move || serve(listener, Arc::new(tls), address));

    let ca = Certificate::from_pem(&fs::read(file("ca.pem"))?)?;
    let patience = Duration::from_secs(5);
    let ask = |path: &str, whole| -> Result<String> {
        let client = client(patience).tls_certs_only([ca.clone()]).no_proxy();
        let mut text = String::new();
        get(client, base.join(path)?, whole)?.read_to_string(&mut text)?;
        Ok(text)
    };
    let refused = |path: &str, whole| format!("{:#}", ask(path, whole).unwrap_err());

    assert_eq!(ask("/file", None)?, "verified");
    assert_eq!(ask("/again/4", None)?, "verified");
    assert!(refused("/again/5", None).contains("redirects too often"));
    let text = refused("/plain", None);
    assert!(text.contains("without HTTPS") && !text.contains("secret"));
    assert!(plain.accept().is_err(), "asked an address without HTTPS");

    thread::scope(|scope| {
        // Longer than the patience in all, but never still for as long.
        scope.spawn(|| assert_eq!(ask("/slow", None).unwrap(), "verified"));
        scope.spawn(|| assert!(refused("/still", None).contains("stopped sending")));
        // A manifest is small, so it has to be there in time.
        scope.spawn(|| assert!(refused("/slow", Some(patience)).contains("stopped sending")));
        scope.spawn(|| assert!(refused("/cut", None).contains("broke off")));
    });
    Ok(())
}

/// Does something in the middle of a download.
struct Meanwhile<F>(F);
impl<F: FnMut() -> io::Result<()>> Read for Meanwhile<F> {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        self.0().map(|()| 0)
    }
}

#[test]
fn a_download_that_fails_or_is_cancelled_leaves_nothing_behind() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ruca-test.zip");
    let bytes = vec![7; 200_000];
    let update = Update {
        source: Source::Local(PathBuf::new()),
        version: Version::new(99, 0, 0),
        artifact: Artifact {
            file: "ruca-test.zip".into(),
            sha256: hex::encode(digest::digest(&digest::SHA256, &bytes)),
            size: bytes.len() as u64,
        },
        available: true,
        publisher: String::new(),
        #[cfg(target_os = "linux")]
        signed_manifest: Vec::new(),
    };
    let files = || fs::read_dir(dir.path()).unwrap().count();
    let store = |download: &Download, meanwhile: &dyn Fn() -> io::Result<()>| {
        let (first, rest) = bytes.split_at(100_000);
        let body = first.chain(Meanwhile(meanwhile)).chain(rest);
        update.store(body, &path, download)
    };

    // What has arrived goes at once, also when the server says nothing more.
    let download = Download::default();
    let cancelled = store(&download, &|| {
        if files() == 1 {
            assert!(download.cancel());
            download.remove();
            assert_eq!(files(), 0);
        }
        Ok(())
    });
    assert!(cancelled.unwrap_err().to_string().contains("cancelled"));
    assert_eq!(files(), 0);

    // Cancelled at the last moment, when all has arrived and matches.
    let download = Download::default();
    let end = Cell::new(false);
    let last = Meanwhile(|| {
        end.set(download.cancel());
        Ok(())
    });
    let cancelled = update.store(bytes.chain(last), &path, &download);
    assert!(end.get() && cancelled.unwrap_err().to_string().contains("cancelled"));
    assert_eq!(files(), 0);

    let download = Download::default();
    assert!(download.cancel());
    assert!(store(&download, &|| Ok(())).is_err());
    let broken = store(&Download::default(), &|| Err(io::Error::other("broke off")));
    assert!(broken.unwrap_err().to_string().contains("broke off"));
    let short = update.store(&bytes[1..], &path, &Download::default());
    assert!(short.unwrap_err().to_string().contains("mismatch"));
    let long = dir.path().join("x".repeat(300));
    let unnamed = update.store(&bytes[..], &long, &Download::default());
    assert!(!unnamed.unwrap_err().to_string().contains("existing"));
    assert_eq!(files(), 0);

    let download = Download::default();
    store(&download, &|| Ok(()))?;
    assert!(!download.cancel());
    download.remove();
    assert_eq!(fs::read(&path)?, bytes);
    // Another installer of this name stays as it is.
    assert!(store(&Download::default(), &|| Ok(())).is_err());
    assert_eq!(files(), 1);
    Ok(())
}

#[test]
fn a_source_in_the_build_cannot_be_replaced_by_a_variable() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let package = dir.path().join("ruca-test.zip");
    fs::write(&package, "installer")?;
    let sign = |name: &str| -> Result<(String, &'static str, PathBuf)> {
        let secret = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let secret = Ed25519KeyPair::from_pkcs8(secret.as_ref()).unwrap();
        let release = Release {
            version: Version::new(99, 0, 0),
            artifacts: [(target(), describe(&package)?)].into(),
        };
        let feed = dir.path().join(name);
        fs::write(&feed, super::sign(&release, &secret)?)?;
        let key = STANDARD.encode(secret.public_key());
        fs::write(feed.with_extension("pub"), &key)?;
        let public = feed.with_extension("pub");
        Ok((feed.to_str().unwrap().to_owned(), key.leak(), public))
    };
    let (ours, key, _) = sign("ours.json")?;
    let (other, other_key, other_file) = sign("other.json")?;
    let variable = |name: &str| match name {
        "ORCA_UPDATE_FEED" => Some(other.clone().into()),
        "ORCA_UPDATE_PUBLIC_KEY" => Some(other_file.clone().into()),
        _ => None,
    };

    let publisher = Publisher::choose(Some((&ours, key)), variable).unwrap();
    assert_eq!(publisher.feed, OsString::from(&ours));
    assert!(publisher.check()?.available());
    let wrong = Publisher::choose(Some((&ours, other_key)), variable).unwrap();
    assert!(wrong.check().is_err());
    // Without one it is as before, and needs both.
    let publisher = Publisher::choose(None, variable).unwrap();
    assert_eq!(publisher.feed, OsString::from(&other));
    assert!(publisher.check()?.available());
    assert!(Publisher::choose(None, |n| variable(n).filter(|_| n.ends_with("FEED"))).is_none());
    Ok(())
}

#[test]
fn half_a_source_or_a_wrong_one_stops_the_build() {
    let key = "A".repeat(43) + "=";
    let key: &'static str = key.leak();
    let feed = "https://example.com/releases.json";
    assert_eq!(built_in(None, None), None);
    assert_eq!(built_in(Some(""), Some("")), None);
    assert_eq!(built_in(Some(feed), Some(key)), Some((feed, key)));
    for (feed, key) in [
        (Some(feed), None),
        (Some(""), Some(key)),
        (Some("http://example.com/releases.json"), Some(key)),
        (Some("/tmp/releases.json"), Some(key)),
        (Some("https://example.com/releases.json?v=1"), Some(key)),
        (Some(feed), Some("/keys/publisher.pub")),
    ] {
        assert!(catch_unwind(|| built_in(feed, key)).is_err(), "{feed:?}");
    }
}

#[test]
fn every_package_of_a_release_can_be_named_in_a_manifest() {
    for name in [
        "ruca-0.2.0-arm64.pkg",
        "ruca-0.2.0-x86_64.dmg",
        "ruca-0.2.0-arm64.zip",
        "ruca_0.2.0_amd64.deb",
        "ruca-0.2.0-1.aarch64.rpm",
        "ruca-0.2.0-x86_64.AppImage",
        "ruca-0.2.0-windows-x64.msi",
        "ruca-0.2.0-windows-x64-setup.exe",
    ] {
        assert!(valid_name(name), "{name}");
    }
    for name in ["ruca-0.2.0.sh", "ruca-/../x.pkg", "ruca-x\\y.exe", "x.pkg"] {
        assert!(!valid_name(name), "{name}");
    }
}

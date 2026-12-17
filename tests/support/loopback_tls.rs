//! Temporary credentials for the relay tests. Nothing here is linked into the services.
use anyhow::{Context, Result, ensure};
use std::{fs, path::Path, process::Command};

pub fn certificates(dir: &Path) -> Result<()> {
    // Some installations supply basicConstraints in the default req configuration.
    // Adding it a second time makes webpki reject the CA. Use just these sections.
    fs::write(
        dir.join("loopback.cnf"),
        "[req]
distinguished_name=dn
[dn]
[ca]
basicConstraints=critical,CA:TRUE
keyUsage=critical,keyCertSign
[server]
basicConstraints=critical,CA:FALSE
subjectAltName=DNS:localhost,IP:127.0.0.1
extendedKeyUsage=serverAuth
",
    )?;
    // The system LibreSSL on macOS can encode EC keys with explicit parameters
    // that ring cannot read. RSA works on both LibreSSL and OpenSSL.
    for args in [
        "req -config loopback.cnf -extensions ca -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=RucaTestCA -keyout ca.key -out ca.pem",
        "req -config loopback.cnf -new -newkey rsa:2048 -nodes -subj /CN=localhost -keyout server.key -out server.csr",
        "x509 -req -in server.csr -CA ca.pem -CAkey ca.key -set_serial 2 -days 1 -extfile loopback.cnf -extensions server -out server.pem",
    ] {
        let output = Command::new("openssl")
            .current_dir(dir)
            .args(args.split_whitespace())
            .output()
            .context("OpenSSL is required for loopback TLS tests")?;
        ensure!(
            output.status.success(),
            "openssl {args} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(())
}

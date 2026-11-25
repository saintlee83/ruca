use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use ring::hmac;
use tokio_rustls::rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use url::Url;

pub struct Config {
    pub public_addr: (String, u16),
    pub health_addr: (String, u16),
    pub name: String,
    pub origin: String,
    pub upstream: String,
    pub secret: hmac::Key,
    pub cert_file: PathBuf,
    pub key_file: PathBuf,
    pub ca_file: Option<PathBuf>,
    pub idle: Duration,
    pub drain_delay: Duration,
    pub drain: Duration,
}

fn required(name: &str) -> Result<String> {
    env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .with_context(|| format!("Missing {name}"))
}

fn number(name: &str, default: u64) -> Result<u64> {
    let number = match env::var(name) {
        Err(env::VarError::NotPresent) => default,
        value => value?
            .parse::<u64>()
            .with_context(|| format!("Invalid {name}"))?,
    };
    ensure!(number <= 9_007_199_254_740_991, "Invalid {name}");
    Ok(number)
}

fn origin(name: &str, https_only: bool) -> Result<String> {
    let url = Url::parse(&required(name)?).with_context(|| format!("Invalid {name}"))?;
    ensure!(
        url.scheme() == "https" || (!https_only && url.scheme() == "http"),
        "Invalid scheme in {name}"
    );
    ensure!(url.host().is_some(), "Missing host in {name}");
    Ok(url.origin().ascii_serialization())
}

impl Config {
    pub fn read() -> Result<Self> {
        let secret = fs::read_to_string(required("INGRESS_SECRET_FILE")?)
            .context("Cannot read ingress secret file")?;
        // Node trims UTF-8 BOMs in secret files; NEL is outside ECMAScript whitespace.
        let secret =
            secret.trim_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'));
        ensure!(
            secret.encode_utf16().count() >= 32,
            "Ingress secret must have at least 32 characters"
        );
        let name = required("INGRESS_NAME")?;
        ensure!(
            name.len() <= 32
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "Invalid INGRESS_NAME"
        );
        let idle = number("IDLE_TIMEOUT_MS", 300_000)?;
        ensure!(idle > 120_000, "IDLE_TIMEOUT_MS must exceed 120000");
        Ok(Self {
            public_addr: (
                env::var("HOST").unwrap_or_else(|_| "::".into()),
                number("PORT", 443)?.try_into().context("Invalid PORT")?,
            ),
            health_addr: (
                env::var("HEALTH_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
                number("HEALTH_PORT", 8081)?
                    .try_into()
                    .context("Invalid HEALTH_PORT")?,
            ),
            name,
            origin: origin("INGRESS_ORIGIN", false)?,
            upstream: origin("UPSTREAM_URL", true)?,
            secret: hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()),
            cert_file: required("TLS_CERT_FILE")?.into(),
            key_file: required("TLS_KEY_FILE")?.into(),
            ca_file: env::var_os("UPSTREAM_CA_FILE")
                .filter(|v| !v.is_empty())
                .map(Into::into),
            idle: Duration::from_millis(idle),
            drain_delay: Duration::from_millis(number("DRAIN_DELAY_MS", 10_000)?),
            drain: Duration::from_millis(number("DRAIN_MS", 30_000)?),
        })
    }
    pub fn server_tls(&self) -> Result<ServerConfig> {
        let chain = certificates(&self.cert_file)?;
        let key =
            PrivateKeyDer::from_pem_file(&self.key_file).context("Cannot read TLS private key")?;
        let mut config = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(chain, key)?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(config)
    }
    pub fn client_tls(&self) -> Result<ClientConfig> {
        let mut roots = RootCertStore::empty();
        if let Some(path) = &self.ca_file {
            for cert in certificates(path)? {
                roots.add(cert)?;
            }
        } else {
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
        }
        ensure!(!roots.is_empty(), "No upstream trust roots found");
        Ok(ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth())
    }
}

fn certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    Ok(CertificateDer::pem_file_iter(path)?.collect::<Result<_, _>>()?)
}

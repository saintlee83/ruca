//! Browser metadata for an operator-approved, pinned local development process.
mod http;
mod metadata;
mod tls;

use super::Grants;
use crate::{
    files,
    shares::{DENIED, Fault, INVALID},
};
use anyhow::{Context, Result, ensure};
use ruca_workspace::{Store, ports::PinnedProcess};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant},
};
use url::Url;

const REQUEST_TIME: Duration = Duration::from_millis(1500);
const PAGE_BYTES: usize = 256 * 1024;
const ICON_BYTES: usize = 64 * 1024;
const UNAVAILABLE: Fault = ("port_unavailable", "Could not inspect the selected service");

fn hostname(s: &str) -> Option<&'static str> {
    if s.eq_ignore_ascii_case("localhost") {
        return Some("localhost");
    }
    match s {
        "127.0.0.1" | "0.0.0.0" => Some("127.0.0.1"),
        "::1" | "[::1]" | "::" | "[::]" => Some("[::1]"),
        _ => None,
    }
}
fn accepted_path(s: &str) -> bool {
    s.len() <= 512
        && s.starts_with('/')
        && !s.contains("//")
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/-._~".contains(&c))
        && s.split('/').all(|part| !part.starts_with('.'))
}
struct Endpoint {
    grant: usize,
    process: PinnedProcess,
    origin: Url,
    paths: BTreeSet<String>,
    cert: Option<[u8; 32]>,
}
impl Endpoint {
    async fn addresses(
        &self,
        grants: &Grants,
        store: &Store,
        deadline: Instant,
    ) -> Result<BTreeMap<IpAddr, PathBuf>, Fault> {
        let grant = &grants.grants[self.grant];
        grant.current(store)?;
        if !self.process.active() {
            return Err(DENIED);
        }
        let rows = ruca_workspace::ports::selected_listener(
            store,
            &grant.share.path,
            self.process.pid(),
            self.origin.port_or_known_default().ok_or(INVALID)?,
            deadline,
        )
        .await
        .map_err(|_| UNAVAILABLE)?;
        let scope = files::observed_cwd_filter(store, &grant.share, &grants.protected)?;
        let mut addresses = BTreeMap::new();
        for row in rows {
            if !scope(&row.cwd) {
                continue;
            }
            for (name, ip) in [
                ("127.0.0.1", IpAddr::V4(Ipv4Addr::LOCALHOST)),
                ("[::1]", IpAddr::V6(Ipv6Addr::LOCALHOST)),
            ] {
                let visible = self
                    .origin
                    .host_str()
                    .is_some_and(|host| host == "localhost" || host == name);
                let binds = match row.address.as_str() {
                    "*" => true,
                    "0.0.0.0" => ip.is_ipv4(),
                    "::" => ip.is_ipv6(),
                    s => s.parse::<IpAddr>() == Ok(ip),
                };
                if visible && binds {
                    addresses.insert(ip, row.cwd.clone());
                }
            }
        }
        if addresses.is_empty() || !self.process.active() {
            return Err(DENIED);
        }
        Ok(addresses)
    }
    fn url(&self, base: &Url, href: &str) -> Option<Url> {
        if href.is_empty() || href.len() > 1024 || href.chars().any(|c| c.is_control() || c == '\\')
        {
            return None;
        }
        let next = base.join(href).ok()?;
        (next.origin() == self.origin.origin()
            && next.username().is_empty()
            && next.password().is_none()
            && next.query().is_none()
            && next.fragment().is_none()
            && accepted_path(next.path())
            && self.paths.contains(next.path()))
        .then_some(next)
    }
    async fn fetch(
        &self,
        grants: &Grants,
        store: &Store,
        url: &Url,
        limit: usize,
    ) -> Result<Option<http::Response>, Fault> {
        // Local process snapshots can take appreciable time on a busy host.
        // Bound the checks before opening and after closing the socket
        // separately, so they cannot consume the connection's deadline.
        let addresses = self
            .addresses(grants, store, Instant::now() + REQUEST_TIME)
            .await?;
        let port = self.origin.port_or_known_default().ok_or(INVALID)?;
        let deadline = Instant::now() + REQUEST_TIME;
        let request = async {
            for (ip, cwd) in addresses {
                let addr = SocketAddr::new(ip, port);
                let Ok(socket) = tokio::net::TcpStream::connect(addr).await else {
                    continue;
                };
                let local = socket.local_addr().map_err(|_| UNAVAILABLE)?;
                // No request bytes, including TLS ClientHello, are sent until the receiver owns the exact connection.
                loop {
                    if !self.process.active() {
                        return Err(DENIED);
                    }
                    if self
                        .process
                        .confirm(addr, local)
                        .await
                        .map_err(|_| UNAVAILABLE)?
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(16)).await;
                }
                if self.addresses(grants, store, deadline).await?.get(&ip) != Some(&cwd) {
                    return Err(DENIED);
                }
                let response = http::get(socket, url, self.cert, limit).await.ok();
                return Ok(Some((ip, cwd, response)));
            }
            Ok(None)
        };
        let Some((ip, cwd, response)) = tokio::time::timeout_at(deadline.into(), request)
            .await
            .unwrap_or(Ok(None))?
        else {
            return Ok(None);
        };
        let checked = self
            .addresses(grants, store, Instant::now() + REQUEST_TIME)
            .await?;
        if checked.get(&ip) != Some(&cwd) {
            return Err(DENIED);
        }
        Ok(response)
    }
    async fn page(&self, grants: &Grants, store: &Store) -> Result<Value, Fault> {
        let none = json!({"kind":"not-page"});
        let mut url = self.origin.clone();
        for _ in 0..=3 {
            let Some(response) = self.fetch(grants, store, &url, PAGE_BYTES).await? else {
                return Ok(none);
            };
            if (300..400).contains(&response.status) {
                let Some(next) = response.location.as_deref().and_then(|s| self.url(&url, s))
                else {
                    return Ok(none);
                };
                url = next;
                continue;
            }
            if !(200..300).contains(&response.status) || response.mime != "text/html" {
                return Ok(none);
            }
            let (title, href) = metadata::head(&response.body);
            let href = href.as_deref().unwrap_or("/favicon.ico");
            let icon = if href.starts_with("data:") {
                metadata::embedded_icon(href)
            } else if let Some(icon) = self.url(&url, href) {
                self.fetch(grants, store, &icon, ICON_BYTES + 1)
                    .await?
                    .and_then(|r| metadata::icon(&icon, r))
            } else {
                None
            };
            return Ok(json!({"kind":"page","title":title,"faviconDataUrl":icon}));
        }
        Ok(none)
    }
}

pub(crate) struct Pages {
    grants: Grants,
    endpoints: Vec<Endpoint>,
    lock: Mutex<()>,
}
impl Pages {
    pub(crate) async fn open(
        store: &Store,
        values: &[String],
        certs: &[String],
        credentials: &[Option<&Path>],
    ) -> Result<Self> {
        ensure!(
            values.len().is_multiple_of(3)
                && values.len() <= 96
                && certs.len() <= 96
                && certs.len().is_multiple_of(3),
            "Invalid port page grants"
        );
        let paths: BTreeSet<_> = values
            .chunks_exact(3)
            .map(|a| PathBuf::from(&a[0]))
            .collect();
        let grants = Grants::open(store, &paths.into_iter().collect::<Vec<_>>(), credentials)?;
        let mut fingerprints = BTreeMap::new();
        for spec in certs.chunks_exact(3) {
            let pid = spec[0].parse::<u32>()?;
            let port = spec[1].parse::<u16>()?;
            ensure!(
                fingerprints
                    .insert((pid, port), tls::fingerprint(&spec[2])?)
                    .is_none(),
                "Duplicate certificate pin"
            );
        }
        let mut endpoints: Vec<Endpoint> = Vec::new();
        for spec in values.chunks_exact(3) {
            let path = ruca_workspace::canonical_path(Path::new(&spec[0]))?;
            let grant = grants
                .grants
                .iter()
                .position(|g| g.share.path == path)
                .context("Unknown page worktree")?;
            let pid = spec[1].parse::<u32>()?;
            let mut url = Url::parse(&spec[2])?;
            ensure!(
                matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && accepted_path(url.path()),
                "Select a loopback page URL with an exact public path"
            );
            let host = url
                .host_str()
                .and_then(hostname)
                .context("Select a loopback page URL")?;
            url.set_host(Some(host))?;
            let port = url
                .port_or_known_default()
                .filter(|p| *p > 0)
                .context("Select a valid TCP port")?;
            let path = url.path().to_owned();
            url.set_path("/");
            if let Some(endpoint) = endpoints.iter_mut().find(|e| e.origin == url) {
                ensure!(
                    endpoint.grant == grant && endpoint.process.pid() == pid,
                    "An origin may belong to only one permitted process"
                );
                endpoint.paths.insert(path);
            } else {
                let cert = if url.scheme() == "https" {
                    Some(
                        fingerprints
                            .get(&(pid, port))
                            .copied()
                            .context("HTTPS requires an explicit certificate fingerprint")?,
                    )
                } else {
                    None
                };
                endpoints.push(Endpoint {
                    grant,
                    process: PinnedProcess::open(pid)?,
                    origin: url,
                    paths: BTreeSet::from([path]),
                    cert,
                });
            }
        }
        ensure!(
            fingerprints
                .keys()
                .all(|&(pid, port)| endpoints.iter().any(|e| e.cert.is_some()
                    && e.process.pid() == pid
                    && e.origin.port_or_known_default() == Some(port))),
            "Certificate pin has no matching HTTPS endpoint"
        );
        for endpoint in &mut endpoints {
            ensure!(
                endpoint.paths.contains("/"),
                "First approve the origin's root page"
            );
            endpoint.paths.insert("/favicon.ico".into());
            endpoint
                .addresses(&grants, store, Instant::now() + Duration::from_secs(8))
                .await
                .map_err(|_| {
                    anyhow::anyhow!("Selected process does not own a listener in this worktree")
                })?;
        }
        Ok(Self {
            grants,
            endpoints,
            lock: Mutex::new(()),
        })
    }
    pub(crate) fn probe(&self, store: &Store, p: &Value) -> Result<Value, Fault> {
        if self.endpoints.is_empty() {
            return Err(DENIED);
        }
        let obj = p.as_object().filter(|o| o.len() == 3).ok_or(INVALID)?;
        let host = obj
            .get("host")
            .and_then(Value::as_str)
            .and_then(hostname)
            .ok_or(DENIED)?;
        let port = p["port"]
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .filter(|v| *v > 0)
            .ok_or(INVALID)?;
        let scheme = p["protocol"]
            .as_str()
            .filter(|s| matches!(*s, "http" | "https"))
            .ok_or(INVALID)?;
        let endpoint = self
            .endpoints
            .iter()
            .find(|e| {
                e.origin.host_str() == Some(host)
                    && e.origin.port_or_known_default() == Some(port)
                    && e.origin.scheme() == scheme
            })
            .ok_or(DENIED)?;
        let _lock = self
            .lock
            .try_lock()
            .map_err(|_| ("busy", "A page probe is already active"))?;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| UNAVAILABLE)?
            .block_on(endpoint.page(&self.grants, store))
    }
}

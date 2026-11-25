//! The director persists placement. Credentials and live connections stay on the assigned cell.
use crate::{
    Cell, Reply,
    auth::{Claims, hash, host_id, token_shape},
    bearer, body, error, fields,
};
use anyhow::{Context, Result, bail, ensure};
use http_body_util::Full;
use hyper::{
    Request, Response,
    body::{Bytes, Incoming},
};
use reqwest::{Client, StatusCode, header::HeaderValue};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use zeroize::Zeroizing;

pub(super) enum Role {
    Standalone,
    Managed(Zeroizing<String>),
    Director(Director),
}
pub(super) fn origin(raw: &str) -> Result<url::Url> {
    let url = url::Url::parse(raw)?;
    ensure!(
        raw.len() <= 2048 && url.scheme() == "https" && url.origin().ascii_serialization() == raw,
        "expected a canonical HTTPS origin"
    );
    Ok(url)
}
fn key(path: &Path) -> Result<Zeroizing<String>> {
    let file = Zeroizing::new(fs::read_to_string(path)?);
    let value = file.trim();
    ensure!(
        value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "expected a 32-byte hex director key"
    );
    Ok(Zeroizing::new(value.to_owned()))
}
impl Role {
    pub(super) fn from_env(public_origin: &str) -> Result<Self> {
        let cells = ruca_env::var_os("RUCA_RELAY_CELLS_FILE");
        let managed = ruca_env::var_os("RUCA_RELAY_DIRECTOR_KEY_FILE");
        let ca = ruca_env::var_os("RUCA_RELAY_CELL_CA_FILE");
        match (cells, managed) {
            (Some(config), None) => Ok(Self::Director(Director::load(
                public_origin,
                Path::new(&config),
                ca.as_deref().map(Path::new),
            )?)),
            (None, Some(file)) if ca.is_none() => Ok(Self::Managed(key(Path::new(&file))?)),
            (None, None) if ca.is_none() => Ok(Self::Standalone),
            _ => bail!("incompatible director, managed-cell, or CA settings"),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CellConfig {
    cell_id: Option<String>,
    cell_url: String,
    region: String,
    probe_origin: String,
    key_file: PathBuf,
    #[serde(default)]
    draining: bool,
}
struct Peer {
    config: CellConfig,
    authorization: HeaderValue,
}
pub(super) struct Director {
    client: Client,
    peers: Vec<Peer>,
    catalog: Value,
}

impl Director {
    pub(super) fn load(public_origin: &str, file: &Path, ca: Option<&Path>) -> Result<Self> {
        let url = origin(public_origin)?;
        let suffix = format!(".{}", url.host_str().context("missing director hostname")?);
        let cfg: Vec<CellConfig> = serde_json::from_slice(&fs::read(file)?)?;
        ensure!(
            !cfg.is_empty() && cfg.len() <= 64,
            "expected 1 to 64 relay cells"
        );
        let mut client = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(4));
        if let Some(path) = ca {
            let certs = reqwest::Certificate::from_pem_bundle(&fs::read(path)?)?;
            ensure!(!certs.is_empty(), "empty cell CA bundle");
            client = client.tls_certs_only(certs);
        }
        let mut peers = Vec::new();
        let mut regions: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut urls = HashSet::new();
        let mut keys = HashSet::new();
        let mut ids = HashSet::new();
        for config in cfg {
            if let Some(id) = &config.cell_id {
                ensure!(
                    crate::fence::cell_id(id) && ids.insert(id.clone()),
                    "invalid or duplicate cell ID"
                );
            }
            origin(&config.cell_url)?;
            ensure!(
                config.cell_url != public_origin && urls.insert(config.cell_url.clone()),
                "duplicate cell or director origin"
            );
            ensure!(
                matches!(config.region.as_str(), "us-central1" | "asia-east2"),
                "unsupported cell region"
            );
            let probe = origin(&config.probe_origin)?;
            ensure!(
                probe.host_str().is_some_and(|h| h.ends_with(&suffix)),
                "probe origin must be a subdomain of the director"
            );
            ensure!(
                !regions
                    .iter()
                    .any(|(r, ps)| r != &config.region && ps.contains(&config.probe_origin)),
                "probe origin belongs to multiple regions"
            );
            let probes = regions.entry(config.region.clone()).or_default();
            if !probes.contains(&config.probe_origin) {
                ensure!(probes.len() < 2, "at most two probe origins per region");
                probes.push(config.probe_origin.clone());
            }
            let secret = key(&file
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(&config.key_file))?;
            ensure!(
                keys.insert(hash(secret.as_bytes())),
                "each cell needs its own director key"
            );
            let mut authorization = HeaderValue::from_str(&format!("Bearer {}", secret.as_str()))?;
            authorization.set_sensitive(true);
            peers.push(Peer {
                config,
                authorization,
            });
        }
        let regions: Vec<_> = regions
            .into_iter()
            .map(|(region, probes)| json!({"region":region,"probeOrigins":probes}))
            .collect();
        Ok(Self {
            client: client.build()?,
            peers,
            catalog: json!({"v":1,"regions":regions}),
        })
    }
    fn peer(&self, origin: &str) -> Result<&Peer> {
        self.peers
            .iter()
            .find(|p| p.config.cell_url == origin)
            .context("assigned cell is absent from the inventory")
    }
    pub(super) fn require_cell(&self, origin: &str) -> Result<()> {
        self.peer(origin).map(|_| ())
    }
    pub(super) fn evacuation_origin(&self, id: &str, draining: bool) -> Result<&str> {
        let peer = self
            .peers
            .iter()
            .find(|p| p.config.cell_id.as_deref() == Some(id))
            .context("cell ID missing from director inventory")?;
        ensure!(
            peer.config.draining == draining,
            "source must drain and target must accept new assignments"
        );
        Ok(&peer.config.cell_url)
    }
    fn choose(
        &self,
        host: &str,
        preferred: Option<&str>,
        retired: &HashSet<String>,
    ) -> Result<&Peer> {
        self.peers
            .iter()
            .filter(|p| !p.config.draining && !retired.contains(&p.config.cell_url))
            .max_by_key(|p| {
                let region = &p.config.region;
                (
                    preferred == Some(region.as_str()),
                    region == "us-central1",
                    hash(format!("{host}\0{}", p.config.cell_url).as_bytes()),
                )
            })
            .context("no cell accepting new assignments")
    }
    pub(super) async fn cohort(&self, cell: &str, req: &crate::drain::Request) -> Result<Value> {
        let peer = self
            .peers
            .iter()
            .find(|p| p.config.cell_id.as_deref() == Some(cell))
            .context("cell ID missing from director inventory")?;
        let mut response = self
            .client
            .post(format!("{}/internal/director/cohort", peer.config.cell_url))
            .header(reqwest::header::AUTHORIZATION, peer.authorization.clone())
            .json(req)
            .send()
            .await?
            .error_for_status()?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                bytes.len() + chunk.len() <= 16 * 1024,
                "cohort response too large"
            );
            bytes.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&bytes)?;
        let rows = value["hosts"].as_array().context("missing cohort status")?;
        let expected = match req.action {
            crate::drain::Action::Start => Some(true),
            crate::drain::Action::Cancel => Some(false),
            crate::drain::Action::Status => None,
        };
        ensure!(
            rows.len() == req.relay_host_ids.len()
                && rows
                    .iter()
                    .zip(&req.relay_host_ids)
                    .all(|(row, id)| row["relayHostId"].as_str() == Some(id.as_str())
                        && row["draining"]
                            .as_bool()
                            .is_some_and(|value| expected.is_none_or(|e| e == value))
                        && row["openConnections"].is_u64()),
            "unexpected cohort status"
        );
        Ok(value)
    }

    async fn request(&self, peer: &Peer, operation: &str, params: &Value) -> Result<bool> {
        let response = self
            .client
            .post(format!(
                "{}/internal/director/{operation}",
                peer.config.cell_url
            ))
            .header(reqwest::header::AUTHORIZATION, peer.authorization.clone())
            .json(params)
            .send()
            .await?;
        match response.status() {
            StatusCode::NO_CONTENT => Ok(true),
            StatusCode::CONFLICT => Ok(false),
            _ => bail!("assigned cell unavailable"),
        }
    }
}

impl Cell {
    pub(super) fn region_catalog(&self) -> Value {
        match &self.role {
            Role::Director(d) => d.catalog.clone(),
            _ => json!({"v":1,"regions":[{"region":self.region,"probeOrigins":[self.origin]}]}),
        }
    }
    pub(super) async fn assign_origin(
        &self,
        c: &Claims,
        preferred: Option<&str>,
    ) -> Result<(String, i64)> {
        let Role::Director(d) = &self.role else {
            ensure!(
                matches!(self.role, Role::Standalone)
                    && self.state.lock().unwrap().store.assign(&c.host, &c.sub)?,
                "assignment refused"
            );
            return Ok((
                self.origin.clone(),
                self.state.lock().unwrap().store.epoch(&c.host)?,
            ));
        };
        let (origin, epoch) = if let Some(routes) = &self.routes {
            let origin = if let Some((owner, origin)) = routes.lookup(&c.host).await? {
                ensure!(owner == c.sub, "host owner mismatch");
                origin
            } else {
                let peer = d.choose(&c.host, preferred, &HashSet::new())?;
                routes.place(&c.host, &c.sub, &peer.config.cell_url).await?
            };
            (origin, 1)
        } else {
            let s = self.state.lock().unwrap();
            if let Some((user, origin)) = s.store.placement(&c.host)? {
                ensure!(user == c.sub, "host owner mismatch");
                (origin, s.store.epoch(&c.host)?)
            } else {
                let origin = &d
                    .choose(&c.host, preferred, &s.store.retired()?)?
                    .config
                    .cell_url;
                s.store.place(&c.host, &c.sub, origin)?;
                (origin.clone(), 1)
            }
        };
        let peer = d.peer(&origin)?;
        let mut data = json!({"relayHostId":c.host,"user":c.sub});
        if epoch != 1 {
            data["assignmentEpoch"] = json!(epoch);
        }
        ensure!(
            d.request(peer, "assign", &data).await?,
            "cell refused assignment"
        );
        Ok((origin, epoch))
    }
    pub(super) async fn verified_origin(
        &self,
        host: &str,
        digest: &str,
        kind: Credential,
    ) -> Result<Option<(String, i64)>> {
        match &self.role {
            Role::Director(d) => {
                let (route, epoch) = if let Some(routes) = &self.routes {
                    (routes.lookup(host).await?, 1)
                } else {
                    let state = self.state.lock().unwrap();
                    (state.store.placement(host)?, state.store.epoch(host)?)
                };
                let Some((_, origin)) = route else {
                    return Ok(None);
                };
                let mut data = json!({"relayHostId":host,"tokenHash":digest});
                if epoch != 1 {
                    data["assignmentEpoch"] = json!(epoch);
                }
                let ok = d.request(d.peer(&origin)?, kind.route(), &data).await?;
                Ok(ok.then_some((origin, epoch)))
            }
            _ => Ok(self.valid_credential(host, digest, kind)?.then_some((
                self.origin.clone(),
                self.state.lock().unwrap().store.epoch(host)?,
            ))),
        }
    }
    fn valid_credential(&self, host: &str, digest: &str, kind: Credential) -> Result<bool> {
        let state = self.state.lock().unwrap();
        match kind {
            Credential::Invite => state.store.valid_invite(host, digest),
            Credential::Resume => Ok(state.store.resume(host, digest)?.is_some()),
        }
    }
    pub(super) async fn internal(&self, req: Request<Incoming>, operation: &str) -> Reply {
        let Role::Managed(secret) = &self.role else {
            return error(404, "not_found");
        };
        if !bearer(&req)
            .is_some_and(|s| libsodium_rs::utils::memcmp(s.as_bytes(), secret.as_bytes()))
        {
            return error(401, "invalid_director_key");
        }
        let v = match body(req, 16 * 1024).await {
            Ok(v) => v,
            Err(r) => return r,
        };
        if operation == "cohort" {
            return crate::drain::apply(self, v);
        }
        let host = v["relayHostId"].as_str().unwrap_or("");
        if !host_id(host) {
            return error(400, "invalid_request");
        }
        let epoch = match v.get("assignmentEpoch") {
            None => 1,
            Some(v) => match v
                .as_i64()
                .filter(|e| (1..=9_007_199_254_740_991).contains(e))
            {
                Some(e) => e,
                None => return error(400, "invalid_request"),
            },
        };
        match self.state.lock().unwrap().store.epoch(host) {
            Ok(saved) if saved == epoch => {}
            Ok(_) => return error(409, "stale_assignment"),
            Err(_) => return error(503, "cell_unavailable"),
        }
        let decision = match operation {
            "assign" if fields(&v, &["relayHostId", "user"], &["assignmentEpoch"]) => {
                let Some(user) = v["user"].as_str().filter(|s| !s.is_empty()) else {
                    return error(400, "invalid_request");
                };
                let state = self.state.lock().unwrap();
                if epoch == 1 {
                    state.store.assign(host, user)
                } else {
                    state.store.assigned(host, user)
                }
            }
            "invite" | "resume"
                if fields(&v, &["relayHostId", "tokenHash"], &["assignmentEpoch"]) =>
            {
                let Some(digest) = v["tokenHash"].as_str().filter(|s| token_shape(s)) else {
                    return error(400, "invalid_request");
                };
                self.valid_credential(
                    host,
                    digest,
                    if operation == "invite" {
                        Credential::Invite
                    } else {
                        Credential::Resume
                    },
                )
            }
            _ => return error(400, "invalid_request"),
        };
        match decision {
            Ok(true) => Response::builder()
                .status(204)
                .header("cache-control", "no-store")
                .body(Full::new(Bytes::new()))
                .unwrap(),
            Ok(false) => error(409, "refused"),
            Err(_) => error(503, "cell_unavailable"),
        }
    }
}
#[derive(Clone, Copy)]
pub(super) enum Credential {
    Invite,
    Resume,
}
impl Credential {
    fn route(self) -> &'static str {
        match self {
            Self::Invite => "invite",
            Self::Resume => "resume",
        }
    }
}

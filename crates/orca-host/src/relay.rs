use super::{Host, serve_socket};
use anyhow::{Context, Result, bail, ensure};
use base64::{
    Engine as _,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use libsodium_rs::crypto_box;
use orca_relay_client::{self as relay, Socket, read, send};
use ring::hmac;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant, timeout},
};
use zeroize::Zeroizing;

#[derive(Clone)]
pub struct Control {
    tx: mpsc::Sender<Request>,
    pub endpoint: Value,
}
struct Request {
    frame: Value,
    result: oneshot::Sender<Value>,
}
impl Control {
    pub async fn request(&self, frame: Value) -> Result<Value> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .try_send(Request { frame, result: tx })
            .map_err(|_| anyhow::anyhow!("Relay control unavailable"))?;
        let mut answer = timeout(Duration::from_secs(7), rx).await??;
        ensure!(answer["type"] != "control-error", "Relay operation refused");
        answer
            .as_object_mut()
            .context("Invalid relay reply")?
            .remove("type");
        Ok(answer)
    }
}
#[derive(Clone)]
pub struct Basis {
    pub control: Control,
    pub conn: String,
    pub device: String,
    pub kind: String,
}
impl Basis {
    pub async fn mobile_rpc(&self, method: &str, params: &Value) -> Result<Value> {
        let frame = match method {
            "pairing.provisionRelay" => {
                ensure!(self.kind == "invite", "Invite required");
                let id = reqid(&params["reqId"])?;
                let hash = params["newResumeTokenHash"]
                    .as_str()
                    .filter(|s| relay::credential(s))
                    .context("Invalid resume hash")?;
                let mut f = json!({"type":"device-credential-install","v":1,"reqId":id,"relayDeviceId":self.device,"newResumeTokenHash":hash,"authorization":{"mode":"relay-basis","basisConnId":self.conn}});
                if let Some(old) = params.get("expectedCurrentHash") {
                    ensure!(
                        old.as_str().is_some_and(relay::credential),
                        "Invalid prior hash"
                    );
                    f["expectedCurrentHash"] = old.clone()
                }
                f
            }
            "pairing.getEndpoints" => {
                let mut result = json!({"v":1,"relay":self.control.endpoint});
                if let Some(i) = params.get("installReqId") {
                    result["installStatus"]=self.control.request(json!({"type":"device-credential-install-status","v":1,"reqId":reqid(i)?,"relayDeviceId":self.device})).await?;
                }
                if let Some(i) = params.get("resumeConfirmReqId") {
                    ensure!(self.kind == "resume", "Resume required");
                    result["resumeConfirmation"]=self.control.request(json!({"type":"device-resume-confirm","v":1,"reqId":reqid(i)?,"basisConnId":self.conn})).await?;
                }
                return Ok(result);
            }
            _ => bail!("Invalid mobile relay RPC"),
        };
        self.control.request(frame).await
    }
}
fn reqid(v: &Value) -> Result<&str> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 128)
        .context("Invalid request ID")
}
fn read_jwt(path: &Path, host: &str) -> Result<(String, Value)> {
    let mut text = Zeroizing::new(String::new());
    let file = fs::File::open(path)?;
    ensure!(file.metadata()?.is_file(), "Expected a JWT file");
    file.take(8193).read_to_string(&mut text)?;
    ensure!(text.len() <= 8192, "JWT file too large");
    let token = text.trim();
    let pieces: Vec<_> = token.split('.').collect();
    ensure!(pieces.len() == 3, "Invalid JWT file");
    let c: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(pieces[1])?)?;
    ensure!(
        c["purpose"] == "host-control"
            && c["relayHostId"] == host
            && c["sub"].is_string()
            && c["prof"].is_string()
            && c["exp"].as_i64().is_some_and(|t| t > relay::now() / 1000),
        "JWT does not grant this host control"
    );
    Ok((token.to_owned(), c))
}
fn proof(
    ch: &Value,
    keys: &crypto_box::KeyPair,
    origin: &str,
    claims: &Value,
    epoch: u64,
) -> Result<Value> {
    ensure!(
        ch["type"] == "host-challenge",
        "Expected relay host challenge"
    );
    let id = reqid(&ch["challengeId"])?;
    let expires = ch["expiresAt"].as_i64().context("Invalid expiry")?;
    let decode = |f: &str| -> Result<Vec<u8>> {
        Ok(STANDARD.decode(ch[f].as_str().context("Missing challenge field")?)?)
    };
    let nonce: [u8; 24] = decode("nonceB64")?
        .try_into()
        .map_err(|_| anyhow::anyhow!("Invalid challenge nonce"))?;
    let eph = decode("relayEphemeralPublicKeyB64")?;
    let plain = Zeroizing::new(crypto_box::open(
        &decode("ciphertextB64")?,
        &crypto_box::Nonce::from_bytes_exact(nonce),
        &crypto_box::PublicKey::from_bytes(&eph)?,
        &keys.secret_key,
    )?);
    let data = plain
        .strip_prefix(b"orca-relay-host-challenge/v1\0")
        .context("Wrong relay challenge domain")?;
    let size = u32::from_be_bytes(data.get(..4).context("Empty transcript")?.try_into()?) as usize;
    ensure!(
        size <= 32 * 1024 && data.len() == size + 36,
        "Invalid relay challenge length"
    );
    let transcript = &data[4..4 + size];
    let mut rest = transcript;
    fn segment<'a>(rest: &mut &'a [u8]) -> Result<&'a [u8]> {
        let size = u32::from_be_bytes(
            rest.get(..4)
                .context("Missing transcript length")?
                .try_into()?,
        ) as usize;
        let payload = &rest[4..];
        let field = payload.get(..size).context("Incomplete transcript field")?;
        *rest = &payload[size..];
        Ok(field)
    }
    let mut fields = HashMap::new();
    while !rest.is_empty() {
        let name = std::str::from_utf8(segment(&mut rest)?)?;
        ensure!(
            fields.insert(name, segment(&mut rest)?).is_none(),
            "Duplicate challenge field"
        )
    }
    let issued = i64::from_be_bytes(
        (*fields.get("issuedAt").context("Missing challenge time")?).try_into()?,
    );
    let now = relay::now();
    ensure!(
        fields.len() == 16
            && issued >= 0
            && expires >= issued
            && expires - issued <= 10000
            && now >= issued.saturating_sub(30_000)
            && now <= expires.saturating_add(30_000),
        "Stale relay challenge"
    );
    let empty = b"".as_slice();
    let exp = expires.to_be_bytes();
    let epoch = epoch.to_be_bytes();
    let expected: [(&str, &[u8]); 15] = [
        ("protocol", b"orca-relay-host-proof/v1"),
        ("version", &[1]),
        ("relayOrigin", origin.as_bytes()),
        ("relayEphemeralPublicKey", &eph),
        ("challengeNonce", &nonce),
        ("challengeId", id.as_bytes()),
        ("expiresAt", &exp),
        ("userId", claims["sub"].as_str().unwrap().as_bytes()),
        ("profileId", claims["prof"].as_str().unwrap().as_bytes()),
        (
            "organizationId",
            claims["org"].as_str().unwrap_or("").as_bytes(),
        ),
        (
            "relayHostId",
            claims["relayHostId"].as_str().unwrap().as_bytes(),
        ),
        ("hostPublicKey", keys.public_key.as_bytes()),
        ("assignmentEpoch", &epoch),
        ("previousGeneration", empty),
        ("resumeRequested", &[0]),
    ];
    ensure!(
        expected.iter().all(|(k, v)| fields.get(k) == Some(v)),
        "Relay challenge did not match the assigned cell and host"
    );
    let key = hmac::Key::new(hmac::HMAC_SHA256, &data[4 + size..]);
    let mut mac = hmac::Context::with_key(&key);
    mac.update(b"orca-relay-host-proof/v1\0ack\0");
    mac.update(transcript);
    Ok(
        json!({"type":"host-challenge-ack","challengeId":id,"proofB64":STANDARD.encode(mac.sign().as_ref())}),
    )
}
struct Active {
    socket: Socket,
    endpoint: Value,
    generation: u64,
    claims: Value,
}
struct Config {
    director: String,
    preferred_region: Option<String>,
    jwt: PathBuf,
    host_id: String,
    http: reqwest::Client,
}
impl Config {
    async fn open(&self, host: &Host) -> Result<Active> {
        let (token, claims) = read_jwt(&self.jwt, &self.host_id)?;
        let mut request = json!({"v":1,"relayHostId":self.host_id});
        if let Some(region) = &self.preferred_region {
            request["preferredRegion"] = json!(region);
        }
        let mut response = self
            .http
            .post(format!("{}/v1/assign", self.director))
            .bearer_auth(&token)
            .json(&request)
            .send()
            .await?
            .error_for_status()?;
        let mut body = Vec::new();
        while let Some(b) = response.chunk().await? {
            ensure!(body.len() + b.len() <= 16 * 1024, "Assignment too large");
            body.extend(b)
        }
        let a: Value = serde_json::from_slice(&body)?;
        let cell = a["cellUrl"].as_str().context("Missing cell")?;
        relay::origin(cell)?;
        let epoch = a["assignmentEpoch"]
            .as_u64()
            .filter(|v| *v <= 9_007_199_254_740_991)
            .context("Invalid epoch")?;
        let lease = a["lease"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 8192)
            .context("Invalid lease")?;
        ensure!(a["v"] == 1, "Invalid assignment");
        let mut ws = relay::connect(cell, "/v1/host/control", Some(&token), Some(lease)).await?;
        send(&mut ws,&json!({"type":"host-hello","v":1,"relayHostId":self.host_id,"hostPublicKeyB64":STANDARD.encode(host.key.public_key.as_bytes()),"assignmentEpoch":epoch,"appVersion":env!("CARGO_PKG_VERSION")})).await?;
        let ch = read(&mut ws).await?;
        send(&mut ws, &proof(&ch, &host.key, cell, &claims, epoch)?).await?;
        let ack = read(&mut ws).await?;
        ensure!(
            ack["type"] == "host-hello-ack" && ack["v"] == 1,
            "Control refused"
        );
        let generation = ack["generation"].as_u64().context("Missing generation")?;
        Ok(Active {
            socket: ws,
            generation,
            claims,
            endpoint: json!({"v":1,"directorUrl":self.director,"cellUrl":cell,"assignmentEpoch":epoch,"relayHostId":self.host_id,"e2eeFraming":2}),
        })
    }
}
pub async fn start(
    host: Arc<Host>,
    director: String,
    jwt: PathBuf,
    preferred_region: Option<String>,
) -> Result<Control> {
    relay::origin(&director)?;
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut http = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10));
    if let Some(path) = std::env::var_os("ORCA_RELAY_CA_FILE") {
        http = http.tls_certs_only(reqwest::Certificate::from_pem_bundle(&fs::read(path)?)?)
    }
    let config = Config {
        director,
        preferred_region,
        jwt,
        host_id: relay::hash(host.key.public_key.as_bytes())[..16].into(),
        http: http.build()?,
    };
    let active = timeout(Duration::from_secs(20), config.open(&host)).await??;
    let (tx, mut rx) = mpsc::channel(16);
    let control = Control {
        tx,
        endpoint: active.endpoint.clone(),
    };
    let handle = control.clone();
    tokio::spawn(async move {
        let mut active = active;
        loop {
            let _ = drive(&mut active, &config, &handle, &mut rx, &host).await;
            loop {
                tokio::time::sleep(Duration::from_secs(3)).await;
                if let Ok(Ok(new)) = timeout(Duration::from_secs(20), config.open(&host)).await {
                    active = new;
                    break;
                }
            }
        }
    });
    Ok(control)
}
async fn drive(
    active: &mut Active,
    config: &Config,
    handle: &Control,
    rx: &mut mpsc::Receiver<Request>,
    host: &Arc<Host>,
) -> Result<()> {
    let mut pending: HashMap<String, oneshot::Sender<Value>> = HashMap::new();
    let data_slots = Arc::new(tokio::sync::Semaphore::new(8));
    let mut refresh = tokio::time::interval(Duration::from_secs(10));
    let mut last = Instant::now();
    loop {
        tokio::select! {
            _=tokio::time::sleep_until(last+Duration::from_secs(80))=>bail!("Relay disconnected"),
            _=refresh.tick()=>{
                if let Ok((token,c))=read_jwt(&config.jwt,&config.host_id) && c["exp"].as_i64()>active.claims["exp"].as_i64(){
                    ensure!(["sub","prof","org"].iter().all(|k|c[k]==active.claims[k]),"JWT identity changed");
                    send(&mut active.socket,&json!({"type":"auth-refresh","relayJwt":token})).await?;active.claims=c
                }
            }
            request=rx.recv()=>{
                let Some(request)=request else{return Ok(())};
                let id=reqid(&request.frame["reqId"])?;
                pending.retain(|_,reply|!reply.is_closed());
                if pending.len()>=32 || pending.contains_key(id){continue}
                pending.insert(id.into(),request.result);
                send(&mut active.socket,&request.frame).await?;
            }
            msg=read(&mut active.socket)=>{
                let msg=msg?;last=Instant::now();
                match msg["type"].as_str(){
                    Some("ping")=>send(&mut active.socket,&json!({"type":"pong","t":msg["t"]})).await?,
                    Some("conn-open")=>{
                        let Ok(slot)=data_slots.clone().try_acquire_owned() else{continue};
                        let id=reqid(&msg["connId"])?;
                        ensure!(id.bytes().all(|b|b.is_ascii_alphanumeric()||matches!(b,b'_'|b'-'|b'.')),"Invalid connection ID");
                        let ticket=msg["connTicket"].as_str().filter(|v|relay::credential(v)).context("Invalid ticket")?.to_owned();
                        let device=reqid(&msg["relayDeviceId"])?;
                        let kind=msg["kind"].as_str().filter(|k|matches!(*k,"invite"|"resume")).context("Invalid connection kind")?;
                        let cell=active.endpoint["cellUrl"].as_str().unwrap().to_string();let path=format!("/v1/host/data/{id}");
                        let mut control=handle.clone();control.endpoint=active.endpoint.clone();
                        let basis=Basis{control,conn:id.into(),kind:kind.into(),device:device.into()};let host=host.clone();let generation=active.generation;
                        tokio::spawn(async move{
                            let _slot=slot;
                            if let Ok(mut socket)=relay::connect(&cell,&path,None,None).await && send(&mut socket,&json!({"type":"host-data-auth","v":1,"generation":generation,"connTicket":ticket})).await.is_ok(){let _=serve_socket(socket,host,Some(basis)).await;}
                        });
                    },
                    Some("drain")=>return Ok(()),
                    _=>if let Some(id)=msg["reqId"].as_str() && let Some(reply)=pending.remove(id){let _=reply.send(msg);},
                }
            }
        }
    }
}

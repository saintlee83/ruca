use crate::{
    Cell,
    auth::{self, Claims, Hello, hash, millis, opaque, token, token_shape},
    store::{Install, Reservation},
};
use anyhow::{Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use hyper::upgrade::Upgraded;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::{Instant, timeout},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{Message, protocol::CloseFrame},
};
use uuid::Uuid;
pub type Socket = WebSocketStream<TokioIo<Upgraded>>;
pub struct Seat {
    generation: i64,
    expiry: i64,
    claims: Claims,
    resume_hash: String,
    control_id: Uuid,
    orphaned: Option<i64>,
    _control_life: watch::Sender<()>,
    events: mpsc::Sender<Value>,
    life: watch::Sender<()>,
    conns: HashMap<String, Conn>,
}
impl Seat {
    pub(super) fn connection_count(&self) -> usize {
        self.conns.len()
    }

    fn can_rebind(&self, claims: &Claims, h: &Hello) -> bool {
        self.claims.same(claims)
            && h.previous_generation == Some(self.generation)
            && self.orphaned.is_none_or(|t| millis() - t <= 30_000)
            && h.control_resume_secret.as_ref().is_some_and(|v| {
                libsodium_rs::utils::memcmp(
                    hash(v.as_bytes()).as_bytes(),
                    self.resume_hash.as_bytes(),
                )
            })
    }
}
fn can_rebind(s: &crate::State, c: &Claims, h: &Hello) -> Result<bool> {
    match s.seats.get(&c.host) {
        Some(seat) => Ok(seat.can_rebind(c, h)),
        None => s.store.remembered(
            c,
            h.previous_generation,
            h.control_resume_secret.as_deref(),
            s.boot,
        ),
    }
}
struct Conn {
    reservation: Reservation,
    ticket: String,
    attach: Option<oneshot::Sender<Socket>>,
    _life: watch::Sender<()>,
    deadline: i64,
}
struct Guard {
    cell: Arc<Cell>,
    host: String,
    generation: i64,
    conn: Option<String>,
    control_id: Option<Uuid>,
}
impl Drop for Guard {
    fn drop(&mut self) {
        let mut state = self.cell.state.lock().unwrap();
        if let Some(seat) = state.seats.get_mut(&self.host)
            && seat.generation == self.generation
        {
            if let Some(id) = &self.conn {
                seat.conns.remove(id);
            } else if self.control_id == Some(seat.control_id) {
                seat.orphaned = Some(millis());
                let control_id = seat.control_id;
                let _ = state.store.disconnect(&self.host, self.generation);
                let cell = Arc::downgrade(&self.cell);
                let host = self.host.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    if let Some(cell) = cell.upgrade() {
                        let mut s = cell.state.lock().unwrap();
                        if s.seats.get(&host).is_some_and(|seat| {
                            seat.control_id == control_id && seat.orphaned.is_some()
                        }) {
                            s.seats.remove(&host);
                        }
                    }
                });
            }
        }
        if let Some(id) = &self.conn {
            let _ = state.store.release(id);
        }
    }
}
pub fn fields(v: &Value, required: &[&str], optional: &[&str]) -> bool {
    v.as_object().is_some_and(|m| {
        required.iter().all(|k| m.contains_key(*k))
            && m.keys()
                .all(|k| required.contains(&k.as_str()) || optional.contains(&k.as_str()))
            && m.values().all(|v| !v.is_null())
    })
}
fn string<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v[key]
        .as_str()
        .filter(|s| opaque(s))
        .ok_or_else(|| anyhow::anyhow!("invalid_request"))
}
async fn send(ws: &mut Socket, v: &Value) -> Result<()> {
    timeout(
        Duration::from_secs(10),
        ws.send(Message::Text(v.to_string().into())),
    )
    .await??;
    Ok(())
}
async fn close(ws: &mut Socket, code: u16, reason: &'static str) {
    let _ = timeout(
        Duration::from_secs(1),
        ws.close(Some(CloseFrame {
            code: code.into(),
            reason: reason.into(),
        })),
    )
    .await;
}
async fn first(ws: &mut Socket, ms: u64) -> Result<Value> {
    timeout(Duration::from_millis(ms), async {
        loop {
            match ws.next().await.transpose()? {
                Some(Message::Text(t)) if t.len() <= 16 * 1024 => {
                    return Ok(serde_json::from_str(&t)?);
                }
                Some(Message::Ping(_) | Message::Pong(_)) => ws.flush().await?,
                _ => bail!("invalid first frame"),
            }
        }
    })
    .await?
}
pub async fn control(
    mut ws: Socket,
    cell: Arc<Cell>,
    mut claims: Claims,
    details: bool,
    proof_origin: &str,
) -> Result<()> {
    let intro = async {
        let value = first(&mut ws, 2000).await?;
        ensure!(
            fields(
                &value,
                &[
                    "type",
                    "v",
                    "relayHostId",
                    "assignmentEpoch",
                    "appVersion",
                    "hostPublicKeyB64"
                ],
                &["previousGeneration", "controlResumeSecret"]
            ),
            "invalid hello"
        );
        let hello: Hello = serde_json::from_value(value)?;
        {
            let state = cell.state.lock().unwrap();
            ensure!(
                state.store.assigned(&claims.host, &claims.sub)?
                    && hello.assignment_epoch == state.store.epoch(&claims.host)?,
                "wrong assignment"
            );
        }
        let rebind = can_rebind(&cell.state.lock().unwrap(), &claims, &hello)?;
        let (challenge, proof) = auth::challenge(proof_origin, &claims, &hello, rebind)?;
        send(&mut ws, &challenge).await?;
        let ack = first(&mut ws, 10_000).await?;
        ensure!(
            fields(&ack, &["type", "challengeId", "proofB64"], &[])
                && ack["type"] == "host-challenge-ack"
                && ack["challengeId"] == challenge["challengeId"]
                && millis() <= challenge["expiresAt"].as_i64().unwrap()
                && claims.exp > millis() / 1000,
            "invalid proof"
        );
        ensure!(
            libsodium_rs::utils::memcmp(
                &proof,
                &STANDARD.decode(ack["proofB64"].as_str().unwrap_or(""))?
            ),
            "invalid proof"
        );
        Ok::<_, anyhow::Error>((hello, rebind))
    }
    .await;
    let (hello, rebind) = match intro {
        Ok(v) => v,
        Err(e) => {
            let code = if e.to_string() == "wrong assignment" {
                4409
            } else {
                4401
            };
            close(&mut ws, code, "control handshake refused").await;
            return Ok(());
        }
    };
    let (events, mut outbound) = mpsc::channel(16);
    let (control_life, mut cancelled) = watch::channel(());
    let control_id = Uuid::new_v4();
    let lease = millis() + 6 * 3_600_000;
    let (generation, ack) = {
        let mut s = cell.state.lock().unwrap();
        if rebind && !can_rebind(&s, &claims, &hello)? {
            return Ok(());
        }
        let secret = if rebind {
            hello.control_resume_secret.unwrap()
        } else {
            token()
        };
        let generation = s.store.activate(&claims, &secret, rebind)?;
        let seat = if rebind && s.seats.contains_key(&claims.host) {
            let seat = s.seats.get_mut(&claims.host).unwrap();
            seat.events = events;
            seat._control_life = control_life;
            seat.orphaned = None;
            seat.expiry = claims.exp;
            seat.control_id = control_id;
            seat
        } else {
            let seat = Seat {
                generation,
                expiry: claims.exp,
                claims: claims.clone(),
                resume_hash: hash(secret.as_bytes()),
                control_id,
                orphaned: None,
                _control_life: control_life,
                events,
                life: watch::channel(()).0,
                conns: HashMap::new(),
            };
            s.seats
                .entry(claims.host.clone())
                .insert_entry(seat)
                .into_mut()
        };
        let mut active = Vec::new();
        let mut pending = Vec::new();
        for (id, c) in &seat.conns {
            if c.attach.is_none() {
                active.push(id)
            } else {
                let mut v = json!({"connId":id,"connTicket":c.ticket});
                if details {
                    v["kind"] = json!(if c.reservation.resume.is_some() {
                        "resume"
                    } else {
                        "invite"
                    });
                    v["relayDeviceId"] = json!(c.reservation.device)
                }
                pending.push(v);
            }
        }
        (
            seat.generation,
            json!({"type":"host-hello-ack","v":1,"generation":seat.generation,"controlResumeSecret":secret,"leaseExpiresAt":lease,"activeConnIds":active,"pendingConns":pending}),
        )
    };
    let _guard = Guard {
        cell: cell.clone(),
        host: claims.host.clone(),
        generation,
        conn: None,
        control_id: Some(control_id),
    };
    send(&mut ws, &ack).await?;
    let mut ping = tokio::time::interval_at(
        Instant::now() + Duration::from_secs(15),
        Duration::from_secs(15),
    );
    let mut last = Instant::now();
    loop {
        let v = tokio::select! {
            _=cancelled.changed()=>{close(&mut ws,4408,"control replaced").await;break}
            _=tokio::time::sleep_until(last+Duration::from_secs(75))=>{close(&mut ws,4408,"control silence").await;break}
            _=tokio::time::sleep(Duration::from_millis((lease-millis()).min(claims.exp.saturating_mul(1000)-millis()).max(0) as u64))=>{close(&mut ws,4408,"control lease expired").await;break}
            _=ping.tick()=>json!({"type":"ping","t":millis()}),
            msg=outbound.recv()=>{let Some(msg)=msg else{break};msg}
            msg=ws.next()=>{
                let Some(msg)=msg.transpose()? else{break}; last=Instant::now();
                let raw=match msg{Message::Text(raw)=>raw,Message::Ping(_)=>{ws.flush().await?;continue},Message::Close(_)=>{let _=ws.flush().await;break},_=>continue};
                let Ok(v)=serde_json::from_str::<Value>(&raw)else{close(&mut ws,4401,"invalid JSON").await;break};
                match v["type"].as_str(){
                    Some("pong")=>continue,Some("keepalive")=>json!({"type":"keepalive-ack"}),
                    Some("auth-refresh")=>{
                        let refreshed=v["relayJwt"].as_str().and_then(|s|cell.verifier.verify(s));
                        let Some(c)=refreshed.filter(|c|c.same(&claims)) else{close(&mut ws,4401,"refresh rejected").await;break};
                        if c.exp>claims.exp{claims=c;let mut s=cell.state.lock().unwrap();if let Some(seat)=s.seats.get_mut(&claims.host).filter(|s|s.control_id==control_id){seat.expiry=claims.exp}}continue
                    },
                    _=>command(&cell,&claims,control_id,&v).unwrap_or_else(|e|{
                        let code=e.to_string();let code=match code.as_str(){"invalid_request"|"unknown_control_message"|"invalid_relay_basis"|"invalid_direct_authorization"|"current_hash_mismatch"|"confirmation_not_active"|"rate_limit_exceeded"|"confirmation_tuple_mismatch"=>code.as_str(),_=>"temporarily_unavailable"};
                        let mut response=json!({"type":"control-error","code":code});if let Ok(req)=string(&v,"reqId"){response["reqId"]=json!(req)}response
                    })
                }
            }
        };
        send(&mut ws, &v).await?;
    }
    Ok(())
}
fn command(cell: &Cell, c: &Claims, control_id: Uuid, v: &Value) -> Result<Value> {
    let mut s = cell.state.lock().unwrap();
    let host = &c.host;
    let seat = s
        .seats
        .get(host)
        .filter(|s| s.control_id == control_id && s.expiry > millis() / 1000)
        .ok_or_else(|| anyhow::anyhow!("authorization_expired"))?;
    let ty = v["type"].as_str().unwrap_or("");
    let req = string(v, "reqId")?;
    if ty == "device-resume-confirm" {
        ensure!(
            fields(v, &["type", "v", "reqId", "basisConnId"], &[]) && v["v"] == 1,
            "invalid_request"
        );
        let id = string(v, "basisConnId")?;
        if let Some(r) = s.store.previous_confirmation(host, req, id)? {
            return Ok(r);
        }
        let r = seat
            .conns
            .get(id)
            .filter(|x| {
                x.attach.is_none() && x.deadline >= millis() && x.reservation.resume.is_some()
            })
            .map(|x| x.reservation.clone())
            .ok_or_else(|| anyhow::anyhow!("confirmation_not_active"))?;
        return s.store.confirm(host, req, id, &r);
    }
    let device = string(v, "relayDeviceId")?;
    match ty {
        "invite-create" | "device-revoke" => {
            ensure!(
                fields(v, &["type", "reqId", "relayDeviceId"], &[]),
                "invalid_request"
            );
            if ty == "invite-create" {
                ensure!(
                    s.admit(format!("invite:{}", c.sub), 30),
                    "rate_limit_exceeded"
                );
                return s.store.invite(host, device, req);
            }
            s.store.revoke(host, device)?;
            if let Some(seat) = s.seats.get_mut(host) {
                seat.conns
                    .retain(|_, conn| conn.reservation.device != device)
            }
            Ok(json!({"type":"device-revoked","reqId":req}))
        }
        "device-credential-install-status" => {
            ensure!(
                fields(v, &["type", "v", "reqId", "relayDeviceId"], &[]) && v["v"] == 1,
                "invalid_request"
            );
            let mut out = json!({"type":"device-credential-install-status-result","v":1,"reqId":req,"state":"not-found"});
            if let Some(prior) = s.store.status(host, device, req)? {
                out["state"] = json!("committed");
                out["result"] = prior
            }
            Ok(out)
        }
        "device-credential-install" => {
            ensure!(
                fields(
                    v,
                    &[
                        "type",
                        "v",
                        "reqId",
                        "relayDeviceId",
                        "newResumeTokenHash",
                        "authorization"
                    ],
                    &["expectedCurrentHash"]
                ) && v["v"] == 1,
                "invalid_request"
            );
            let new_hash = string(v, "newResumeTokenHash")?;
            let expected = v
                .get("expectedCurrentHash")
                .map(|_| string(v, "expectedCurrentHash"))
                .transpose()?;
            ensure!(
                token_shape(new_hash) && expected.is_none_or(token_shape),
                "invalid_request"
            );
            let a = &v["authorization"];
            let mode = string(a, "mode")?;
            let (basis, key) = match mode {
                "authenticated-direct" => (string(a, "directAuthId")?, "directAuthId"),
                "relay-basis" => (string(a, "basisConnId")?, "basisConnId"),
                _ => bail!("invalid_request"),
            };
            ensure!(fields(a, &["mode", key], &[]), "invalid_request");
            let mut result = if let Some(prior) = s.store.status(host, device, req)? {
                prior
            } else {
                if mode == "relay-basis" {
                    ensure!(
                        seat.conns.get(basis).is_some_and(|x| x.attach.is_none()
                            && x.reservation.device == device
                            && x.reservation.resume.is_none()
                            && x.deadline >= millis()),
                        "invalid_relay_basis"
                    )
                }
                s.store.install(
                    host,
                    Install {
                        req,
                        device,
                        new_hash,
                        expected,
                        mode,
                        basis,
                    },
                )?
            };
            result["type"] = json!("device-credential-installed");
            Ok(result)
        }
        _ => bail!("unknown_control_message"),
    }
}
struct Pending {
    guard: Guard,
    attach: oneshot::Receiver<Socket>,
    life: watch::Receiver<()>,
    control: watch::Receiver<()>,
    reservation: Reservation,
}
fn reserve(cell: &Arc<Cell>, host: &str, raw: &str) -> std::result::Result<Pending, u16> {
    let mut s = cell.state.lock().unwrap();
    let digest = hash(raw.as_bytes());
    if s.store.draining(host).map_err(|_| 4503u16)? {
        let valid = s
            .store
            .valid_invite(host, &digest)
            .and_then(|invite| {
                if invite {
                    Ok(true)
                } else {
                    Ok(s.store.resume(host, &digest)?.is_some())
                }
            })
            .map_err(|_| 4503u16)?;
        return Err(if valid { 4503 } else { 4401 });
    }
    let id = format!("{host}.0.{}", Uuid::new_v4());
    let ticket = token();
    let r = s
        .store
        .reserve(host, &digest, &id)
        .map_err(|_| 4503u16)?
        .ok_or(4401u16)?;
    let reject = match s.seats.get(host) {
        None => Some(4404),
        Some(seat) if seat.orphaned.is_some() || seat.expiry <= millis() / 1000 => Some(4404),
        Some(seat) if seat.conns.len() >= 8 => Some(4429),
        _ => None,
    };
    if let Some(code) = reject {
        let _ = s.store.release(&id);
        return Err(code);
    }
    let seat = s.seats.get_mut(host).unwrap();
    if seat.events.try_send(json!({"type":"conn-open","connId":id,"connTicket":ticket,"kind":if r.resume.is_some(){"resume"}else{"invite"},"relayDeviceId":r.device,"attachDeadlineMs":10000})).is_err(){let _=s.store.release(&id);return Err(4429)}
    let (tx, rx) = oneshot::channel();
    let (life, stopped) = watch::channel(());
    let control = seat.life.subscribe();
    let g = seat.generation;
    seat.conns.insert(
        id.clone(),
        Conn {
            ticket,
            reservation: r.clone(),
            attach: Some(tx),
            _life: life,
            deadline: millis() + 10000,
        },
    );
    Ok(Pending {
        guard: Guard {
            cell: cell.clone(),
            host: host.into(),
            generation: g,
            conn: Some(id),
            control_id: None,
        },
        attach: rx,
        life: stopped,
        control,
        reservation: r,
    })
}
pub async fn phone(mut ws: Socket, cell: Arc<Cell>, host: String, director: bool) -> Result<()> {
    let value = first(&mut ws, 2000).await.unwrap_or(Value::Null);
    let raw = value["credential"].as_str().unwrap_or("");
    let valid = fields(&value, &["type", "mode", "v", "credential"], &[])
        && value["type"] == "relay-auth"
        && value["mode"] == "connect"
        && value["v"] == 1
        && token_shape(raw);
    let pending = if !valid {
        Err(4401)
    } else if director {
        match cell
            .verified_origin(
                &host,
                &hash(raw.as_bytes()),
                crate::director::Credential::Invite,
            )
            .await
        {
            Ok(Some((origin, epoch))) => {
                send(
                    &mut ws,
                    &json!({"type":"relay-moved","v":1,"cellUrl":origin,"assignmentEpoch":epoch}),
                )
                .await?;
                close(&mut ws, 4503, "connect to assigned cell").await;
                return Ok(());
            }
            Ok(None) => Err(4401),
            Err(_) => Err(4503),
        }
    } else {
        reserve(&cell, &host, raw)
    };
    let mut p = match pending {
        Ok(p) => p,
        Err(code) => {
            send(
                &mut ws,
                &json!({"type":"relay-hello","ok":false,"code":code}),
            )
            .await?;
            close(&mut ws, code, "connection refused").await;
            return Ok(());
        }
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut peer = loop {
        tokio::select! {
            result=&mut p.attach=>match result{Ok(ws)=>break ws,Err(_)=>{close(&mut ws,4408,"peer dropped").await;return Ok(())}},
            _=tokio::time::sleep_until(deadline)=>{close(&mut ws,4408,"attach-timeout").await;return Ok(())}
            _=p.control.changed()=>{close(&mut ws,4408,"host offline").await;return Ok(())}
            _=p.life.changed()=>{close(&mut ws,4408,"connection revoked").await;return Ok(())}
            msg=ws.next()=>match msg{Some(Ok(Message::Ping(_)))=>ws.flush().await?,Some(Ok(Message::Pong(_)))=>{},_=>return Ok(())}
        }
    };
    send(&mut ws, &p.reservation.hello()).await?;
    // One message in flight per direction. A blocked peer cannot grow an unbounded queue.
    let mut last = Instant::now();
    loop {
        let (from_phone, msg) = tokio::select! {
            _=p.control.changed()=>break,
            _=p.life.changed()=>break,
            _=tokio::time::sleep_until(last+Duration::from_secs(600))=>break,
            msg=ws.next()=>(true,msg),msg=peer.next()=>(false,msg)
        };
        last = Instant::now();
        let (from, to) = if from_phone {
            (&mut ws, &mut peer)
        } else {
            (&mut peer, &mut ws)
        };
        match msg {
            Some(Ok(msg @ (Message::Binary(_) | Message::Text(_)))) => {
                if !matches!(
                    timeout(Duration::from_secs(10), to.send(msg)).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
            Some(Ok(Message::Ping(_))) => {
                if !matches!(
                    timeout(Duration::from_secs(5), from.flush()).await,
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
            Some(Ok(Message::Pong(_))) => {}
            Some(Ok(Message::Close(frame))) => {
                let _ = timeout(Duration::from_secs(1), to.close(frame)).await;
                let _ = timeout(Duration::from_secs(1), from.flush()).await;
                return Ok(());
            }
            _ => break,
        }
    }
    drop(p.guard);
    close(&mut ws, 4408, "peer dropped").await;
    close(&mut peer, 4408, "peer dropped").await;
    Ok(())
}
pub async fn data(mut ws: Socket, cell: Arc<Cell>, id: String) -> Result<()> {
    let v = first(&mut ws, 2000).await.unwrap_or(Value::Null);
    let sender = {
        let mut s = cell.state.lock().unwrap();
        let host = id.split('.').next().unwrap_or("");
        s.seats.get_mut(host).and_then(|seat| {
            let c = seat.conns.get_mut(&id)?;
            let ok = fields(&v, &["type", "v", "connTicket", "generation"], &[])
                && v["type"] == "host-data-auth"
                && v["v"] == 1
                && v["generation"] == seat.generation
                && seat.orphaned.is_none()
                && seat.expiry > millis() / 1000
                && c.deadline >= millis()
                && libsodium_rs::utils::memcmp(
                    c.ticket.as_bytes(),
                    v["connTicket"].as_str()?.as_bytes(),
                );
            if !ok {
                return None;
            }
            let send = c.attach.take()?;
            c.ticket.clear();
            c.deadline = if c.reservation.resume.is_some() {
                millis() + 30000
            } else {
                c.reservation.lease
            };
            Some(send)
        })
    };
    if let Some(sender) = sender {
        let _ = sender.send(ws);
    } else {
        close(&mut ws, 4401, "invalid host data ticket").await
    }
    Ok(())
}

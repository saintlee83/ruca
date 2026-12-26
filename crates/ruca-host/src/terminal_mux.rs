//! Runtime-only multiplexing. Every socket owns its stream IDs, input sequence
//! domains, output credit and viewport claims. The PTY remains owned by its worker.
use crate::{
    Host, Session, Socket,
    shares::{DENIED, Fault, INVALID},
    terminal_stream,
};
use anyhow::{Result, ensure};
use futures_util::SinkExt;
use ruca_sessions::{State, control::Control};
use ruca_transport::terminal::{self as wire, Frame};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

const LIMIT: usize = 4;
const WINDOW: u64 = 64 * 1024;
const IO: Fault = ("terminal_unavailable", "The terminal is unavailable");

#[derive(Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Client {
    id: String,
    #[serde(rename = "type", default)]
    kind: Option<String>,
}
impl Client {
    fn valid(&self) -> bool {
        !self.id.is_empty()
            && self.id.len() <= 128
            && !self.id.chars().any(char::is_control)
            && matches!(self.kind.as_deref(), None | Some("mobile" | "desktop"))
    }
}
#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct Size {
    rows: u16,
    cols: u16,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Subscription {
    stream_id: u32,
    terminal: String,
    client: Option<Client>,
    viewport: Option<Size>,
    input_session_id: Option<Uuid>,
    #[serde(default)]
    capabilities: Value,
}

struct Input {
    client: Client,
    terminal: String,
    applied: u64,
}
struct Slot {
    terminal: String,
    client: Option<Client>,
    input: Option<Uuid>,
    position: Option<u64>,
    /// The last clear it was told of.
    cleared: u64,
    outstanding: u64,
    credit: bool,
    pause_supported: bool,
    paused: bool,
    owner: String,
    restore: Option<Weak<Host>>,
    snapshot_request: Option<u64>,
}

fn control(host: &Host, terminal: &str, request: &str, action: Control<'_>) -> Result<(), Fault> {
    host.active_terminals.with_session(
        &host.store,
        [&host.terminal_controls, &host.terminal_controls],
        terminal,
        |mut session, share| {
            session
                .control(share.directory(), request, action)
                .map(|_| ())
                .map_err(|e| match e.kind() {
                    std::io::ErrorKind::PermissionDenied => DENIED,
                    std::io::ErrorKind::InvalidInput => INVALID,
                    std::io::ErrorKind::TimedOut => (
                        "terminal_delivery_unconfirmed",
                        "Worker did not confirm delivery",
                    ),
                    _ => IO,
                })
        },
    )
}
impl Drop for Slot {
    fn drop(&mut self) {
        let Some(host) = self.restore.take().and_then(|w| w.upgrade()) else {
            return;
        };
        let client = self.owner.clone();
        let terminal = self.terminal.clone();
        // Restore only if this stream still owns the override. A newer fit
        // invalidates the old client's restore transaction.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(move || {
                let _ = control(
                    &host,
                    &terminal,
                    &Uuid::new_v4().to_string(),
                    Control::Restore { client: &client },
                );
            });
        }
    }
}
impl Slot {
    async fn resize(&mut self, host: &Arc<Host>, size: Size, claim: bool) -> Result<(), Fault> {
        if self.client.is_none()
            || !(8..=200).contains(&size.rows)
            || !(20..=400).contains(&size.cols)
        {
            return Err(INVALID);
        }
        let token = self.owner.clone();
        let terminal = self.terminal.clone();
        let worker = host.clone();
        let result = tokio::task::spawn_blocking(move || {
            let Size { rows, cols } = size;
            let action = if claim {
                Control::Fit {
                    client: &token,
                    rows,
                    cols,
                }
            } else {
                Control::Adjust {
                    client: &token,
                    rows,
                    cols,
                }
            };
            control(&worker, &terminal, &Uuid::new_v4().to_string(), action)
        })
        .await
        .map_err(|_| IO)?;
        if matches!(result, Ok(()) | Err(("terminal_delivery_unconfirmed", _))) {
            self.restore = Some(Arc::downgrade(host));
        }
        result
    }
}

#[derive(Default)]
pub(super) struct Mux {
    request: Option<String>,
    slots: BTreeMap<u32, Slot>,
    inputs: BTreeMap<Uuid, Input>,
}
impl Mux {
    pub(super) fn active(&self) -> bool {
        !self.slots.is_empty()
    }
    pub(super) fn enabled(&self) -> bool {
        self.request.is_some()
    }
    pub(super) fn start(&mut self, id: &str, params: &Value) -> Result<(), Fault> {
        if self.enabled() || !params.as_object().is_some_and(|p| p.is_empty()) {
            return Err(INVALID);
        }
        self.request = Some(id.into());
        Ok(())
    }

    pub(super) async fn open_input(
        &mut self,
        host: &Arc<Host>,
        params: Value,
    ) -> Result<Value, Fault> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Open {
            terminal: String,
            client: Client,
        }
        let q: Open = serde_json::from_value(params).map_err(|_| INVALID)?;
        if !q.client.valid() || self.inputs.len() >= 16 {
            return Err(INVALID);
        }
        let worker = host.clone();
        let terminal = q.terminal.clone();
        tokio::task::spawn_blocking(move || {
            worker.active_terminals.with_session(
                &worker.store,
                [&worker.terminal_controls, &worker.terminal_controls],
                &terminal,
                |session, _| {
                    (session.info().map_err(|_| IO)?.state == State::Running)
                        .then_some(())
                        .ok_or(DENIED)
                },
            )
        })
        .await
        .map_err(|_| IO)??;
        let id = Uuid::new_v4();
        self.inputs.insert(
            id,
            Input {
                terminal: q.terminal,
                client: q.client,
                applied: 0,
            },
        );
        Ok(json!({"inputSessionId":id}))
    }

    pub(super) async fn viewport(
        &mut self,
        host: &Arc<Host>,
        params: Value,
    ) -> Result<Value, Fault> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct View {
            terminal: String,
            client: Client,
            viewport: Size,
            #[serde(default)]
            claim: bool,
        }
        let q: View = serde_json::from_value(params).map_err(|_| INVALID)?;
        let slot = self
            .slots
            .values_mut()
            .find(|s| s.terminal == q.terminal && s.client.as_ref() == Some(&q.client))
            .ok_or(DENIED)?;
        slot.resize(host, q.viewport, q.claim).await?;
        Ok(json!({"updated":true,"applied":true}))
    }

    async fn subscribe(&mut self, host: &Arc<Host>, q: Subscription) -> Result<(), Fault> {
        if q.stream_id == 0
            || self.slots.contains_key(&q.stream_id)
            || self.slots.len() >= LIMIT
            || q.client.as_ref().is_some_and(|c| !c.valid())
            || self
                .slots
                .values()
                .any(|s| s.terminal == q.terminal && s.client == q.client)
        {
            return Err(INVALID);
        }
        if let Some(id) = q.input_session_id {
            let input = self.inputs.get(&id).ok_or(DENIED)?;
            if q.capabilities["inputAck"] != 1
                || input.terminal != q.terminal
                || q.client.as_ref() != Some(&input.client)
            {
                return Err(DENIED);
            }
        }
        let mut slot = Slot {
            terminal: q.terminal,
            client: q.client,
            input: q.input_session_id,
            position: None,
            cleared: 0,
            outstanding: 0,
            credit: q.capabilities["ackOutput"] == 1,
            pause_supported: q.capabilities["outputPause"] == 1,
            paused: false,
            owner: format!("mux-{}", Uuid::new_v4()),
            restore: None,
            snapshot_request: None,
        };
        if let Some(size) = q.viewport
            && slot.input.is_some()
        {
            slot.resize(host, size, true).await?;
        }
        self.slots.insert(q.stream_id, slot);
        Ok(())
    }

    async fn input(
        &mut self,
        host: &Arc<Host>,
        frame: &Frame<'_>,
    ) -> Result<(u64, Vec<u8>), Fault> {
        let id = self
            .slots
            .get(&frame.stream)
            .and_then(|s| s.input)
            .ok_or(DENIED)?;
        let input = self.inputs.get_mut(&id).ok_or(DENIED)?;
        if frame.seq == 0 {
            return Err(INVALID);
        }
        if frame.seq <= input.applied {
            return Ok((input.applied, vec![]));
        }
        if frame.seq != input.applied + 1 {
            return Ok((input.applied, vec![2]));
        }
        let text = std::str::from_utf8(frame.payload)
            .map_err(|_| INVALID)?
            .to_owned();
        if !text.is_empty() {
            let request = format!("mux-{id}-{}", frame.seq);
            let worker = host.clone();
            let terminal = input.terminal.clone();
            let result = tokio::task::spawn_blocking(move || {
                control(&worker, &terminal, &request, Control::Input(&text))
            })
            .await
            .map_err(|_| IO)?;
            if let Err((code, _)) = result {
                if code == "terminal_delivery_unconfirmed" {
                    input.applied = frame.seq;
                    return Ok((input.applied, vec![1]));
                }
                return Ok((input.applied, vec![2]));
            }
        }
        input.applied = frame.seq;
        Ok((input.applied, vec![]))
    }

    pub(super) async fn receive(
        &mut self,
        ws: &mut Socket,
        channel: &mut Session,
        host: &Arc<Host>,
        raw: &[u8],
    ) -> Result<()> {
        let f = Frame::decode(raw)?;
        let mut stream = f.stream;
        if f.opcode == wire::SUBSCRIBE && stream == 0 {
            let q: Subscription = serde_json::from_slice(f.payload)?;
            stream = q.stream_id;
            ensure!(stream > 0, "Invalid stream ID");
            if let Err((_, message)) = self.subscribe(host, q).await {
                binary(ws, channel, wire::ERROR, stream, 0, message.as_bytes()).await?;
                if !self.slots.contains_key(&stream) {
                    self.end(ws, channel, host, stream).await?;
                }
            }
            return Ok(());
        }
        if f.opcode == wire::UNSUBSCRIBE {
            if self.slots.remove(&stream).is_some() {
                self.end(ws, channel, host, stream).await?
            }
            return Ok(());
        }
        if f.opcode == wire::INPUT {
            match self.input(host, &f).await {
                Ok((seq, payload)) => {
                    binary(ws, channel, wire::INPUT_ACK, stream, seq, &payload).await?
                }
                Err((_, msg)) => {
                    binary(ws, channel, wire::ERROR, stream, 0, msg.as_bytes()).await?
                }
            }
            return Ok(());
        }
        let Some(slot) = self.slots.get_mut(&stream) else {
            return Ok(());
        };
        match f.opcode {
            wire::ACK if slot.credit => {
                let v: Value = serde_json::from_slice(f.payload)?;
                let bytes = v["bytes"]
                    .as_u64()
                    .filter(|n| *n <= slot.outstanding)
                    .ok_or_else(|| anyhow::anyhow!("Unexpected output credit"))?;
                slot.outstanding -= bytes;
            }
            wire::PAUSE if slot.pause_supported => {
                let v: Value = serde_json::from_slice(f.payload)?;
                slot.paused = v["paused"]
                    .as_bool()
                    .ok_or_else(|| anyhow::anyhow!("Invalid pause request"))?;
            }
            wire::SNAPSHOT_REQUEST => {
                let v: Value = if f.payload.is_empty() {
                    json!({})
                } else {
                    serde_json::from_slice(f.payload)?
                };
                slot.snapshot_request = v["requestId"].as_u64();
                slot.position = None;
            }
            wire::RESIZE | wire::CLAIM_VIEWPORT => {
                let size: Size = serde_json::from_slice(f.payload)?;
                match slot
                    .resize(host, size, f.opcode == wire::CLAIM_VIEWPORT)
                    .await
                {
                    Ok(()) => {
                        binary(
                            ws,
                            channel,
                            wire::RESIZED,
                            stream,
                            0,
                            &serde_json::to_vec(&json!({"rows":size.rows,"cols":size.cols}))?,
                        )
                        .await?
                    }
                    Err((_, msg)) => {
                        binary(ws, channel, wire::ERROR, stream, 0, msg.as_bytes()).await?
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn end(
        &self,
        ws: &mut Socket,
        channel: &mut Session,
        host: &Host,
        stream: u32,
    ) -> Result<()> {
        terminal_stream::emit(
            ws,
            channel,
            &host.id,
            self.request.as_deref().expect("active mux"),
            json!({"type":"end","streamId":stream}),
        )
        .await
    }
    pub(super) async fn poll(
        &mut self,
        ws: &mut Socket,
        channel: &mut Session,
        host: &Arc<Host>,
    ) -> Result<()> {
        let request = self.request.as_deref().expect("active mux");
        let mut ended = Vec::new();
        for (&id, slot) in &mut self.slots {
            if slot.paused || slot.outstanding >= WINDOW {
                continue;
            }
            let worker = host.clone();
            let terminal = slot.terminal.clone();
            let after = slot.position.map(|at| (at, slot.cleared));
            let page = tokio::task::spawn_blocking(move || {
                worker.active_terminals.with_session(
                    &worker.store,
                    [&worker.terminals, &worker.terminal_controls],
                    &terminal,
                    |session, _| {
                        let state = session.info().map_err(|_| IO)?.state;
                        terminal_stream::page(&session, &state, after)
                    },
                )
            })
            .await?;
            let result = match page {
                Ok(value) => value,
                Err((_, msg)) => {
                    binary(ws, channel, wire::ERROR, id, 0, msg.as_bytes()).await?;
                    ended.push(id);
                    continue;
                }
            };
            let event = &result["event"];
            slot.position = result["position"].as_u64();
            slot.cleared = result["cleared"].as_u64().unwrap_or(0);
            if event["type"] == "scrollback" {
                let rows = &event["rows"];
                let cols = &event["cols"];
                if after.is_none() && slot.snapshot_request.is_none() {
                    let mut caps = json!({});
                    if slot.input.is_some() {
                        caps["inputAck"] = json!(1)
                    }
                    if slot.pause_supported {
                        caps["outputPause"] = json!(1)
                    }
                    if slot.credit {
                        caps["ackOutput"] = json!(1)
                    }
                    terminal_stream::emit(ws,channel,&host.id,request,json!({"type":"subscribed","streamId":id,"terminal":slot.terminal,"rows":rows,"cols":cols,"capabilities":caps})).await?;
                }
                let meta = json!({"kind":"scrollback","rows":rows,"cols":cols,"requestId":slot.snapshot_request.take(),"truncated":event["truncated"]});
                binary(
                    ws,
                    channel,
                    wire::SNAPSHOT_START,
                    id,
                    0,
                    &serde_json::to_vec(&meta)?,
                )
                .await?;
                let mut data = if let Some(ansi) = event["serialized"].as_str() {
                    ansi.to_owned()
                } else {
                    let lines = event["lines"]
                        .as_array()
                        .ok_or_else(|| anyhow::anyhow!("Missing terminal snapshot"))?;
                    lines
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\r\n")
                };
                while !data.is_empty() {
                    let n = data.floor_char_boundary(wire::MAX_PAYLOAD);
                    binary(
                        ws,
                        channel,
                        wire::SNAPSHOT_CHUNK,
                        id,
                        0,
                        &data.as_bytes()[..n],
                    )
                    .await?;
                    data.drain(..n);
                }
                binary(ws, channel, wire::SNAPSHOT_END, id, 0, &[]).await?;
            } else if let Some(text) = event["chunk"].as_str() {
                let mut remaining = text;
                while !remaining.is_empty() {
                    let end = remaining.floor_char_boundary(wire::MAX_PAYLOAD);
                    let bytes = &remaining.as_bytes()[..end];
                    remaining = &remaining[end..];
                    binary(ws, channel, wire::OUTPUT, id, 0, bytes).await?;
                    if slot.credit {
                        slot.outstanding += bytes.len() as u64
                    }
                }
            }
            if result["end"] == true {
                ended.push(id)
            }
        }
        for stream in ended {
            self.slots.remove(&stream);
            self.end(ws, channel, host, stream).await?;
        }
        Ok(())
    }
}
async fn binary(
    ws: &mut Socket,
    channel: &mut Session,
    opcode: u8,
    stream: u32,
    seq: u64,
    payload: &[u8],
) -> Result<()> {
    let data = Frame {
        opcode,
        stream,
        seq,
        payload,
    }
    .encode()?;
    tokio::time::timeout(
        Duration::from_secs(10),
        ws.send(Message::Binary(channel.seal_binary(&data)?.into())),
    )
    .await??;
    Ok(())
}

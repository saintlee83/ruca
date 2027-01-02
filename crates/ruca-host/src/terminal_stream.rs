//! Connection-owned desktop JSON subscriptions, using the existing terminal grants on every read.
use crate::{
    Host, Session, Socket, send,
    shares::{DENIED, Fault, INVALID},
    terminals,
};
use anyhow::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use ruca_sessions::{
    Session as Terminal, Snapshot, State,
    terminal_recovery::{ScreenChange, ScreenCursor},
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::time::timeout;

const UNAVAILABLE: Fault = (
    "terminal_unavailable",
    "Could not read the terminal journal",
);
pub(super) const PAGE: usize = 32 * 1024;

/// What follows `after`: the position and the last clear that the page before ended with.
pub(super) fn page(
    session: &Terminal,
    state: &State,
    after: Option<(u64, u64)>,
) -> Result<Value, Fault> {
    let running = matches!(state, State::Starting | State::Running);
    if let Some((after, cleared)) = after {
        // Read first: a clear that comes in between is told with the next page.
        let now = session.cleared_at().map_err(|_| UNAVAILABLE)?;
        let (start, bytes, end) = session.output_page(after, PAGE).map_err(|_| UNAVAILABLE)?;
        // What was cleared is dropped on the other side, too, with a new screen.
        if start == after && now == cleared {
            return Ok(data(after, cleared, &bytes, end, running));
        }
    }
    let screen = session.screen().map_err(|_| UNAVAILABLE)?;
    let cleared = screen.cleared_at.unwrap_or(0);
    let start = screen.position.saturating_sub(PAGE as u64).max(cleared);
    let (retained, bytes) = session
        .output_between(start, screen.position)
        .map_err(|_| UNAVAILABLE)?;
    Ok(scrollback(screen, retained, &bytes, after.is_some()))
}

fn data(after: u64, cleared: u64, bytes: &[u8], end: u64, running: bool) -> Value {
    let final_page = !running && after.saturating_add(bytes.len() as u64) >= end;
    // Incomplete UTF-8 at a read boundary is consumed with the next journal page.
    let used = if final_page {
        bytes.len()
    } else {
        complete_end(bytes)
    };
    let event =
        (used > 0).then(|| json!({"type":"data","chunk":String::from_utf8_lossy(&bytes[..used])}));
    json!({"position":after+used as u64,"cleared":cleared,"event":event,"end":final_page})
}

fn complete_end(bytes: &[u8]) -> usize {
    for i in bytes.len().saturating_sub(3)..bytes.len() {
        if bytes[i] >= 0xc2
            && std::str::from_utf8(&bytes[i..])
                .is_err_and(|e| e.valid_up_to() == 0 && e.error_len().is_none())
        {
            return i;
        }
    }
    bytes.len()
}

fn scrollback(screen: Snapshot, retained: u64, bytes: &[u8], reset: bool) -> Value {
    let cleared = screen.cleared_at.unwrap_or(0);
    let text = ruca_sessions::plain_transcript(bytes);
    let mut lines: Vec<_> = text.lines().rev().take(120).collect();
    lines.reverse();
    let mut event = json!({"type":"scrollback","lines":lines,"truncated":retained>cleared || text.lines().count()>120 || reset,"rows":screen.rows,"cols":screen.cols});
    if screen.revision > 0
        && let Ok(mut text) = String::from_utf8(screen.bytes)
    {
        if text.len() > PAGE {
            text = without_links(&text);
        }
        if text.len() <= PAGE {
            event["serialized"] = json!(text);
        }
    }
    json!({"position":screen.position,"cleared":cleared,"event":event,"end":false})
}

/// Only for a negotiated, already recovered screen. The snapshot already
/// covers any incomplete character, so its prefix is never sent as data.
pub(super) fn recovered_page(change: ScreenChange) -> Value {
    match change {
        ScreenChange::Scrollback {
            screen,
            first,
            bytes,
            reset,
        } => {
            let next = screen.position;
            let (complete, prefix) = bytes.split_at(complete_end(&bytes));
            let mut result = scrollback(screen, first, complete, reset);
            result["event"]["nextOffset"] = json!(next);
            if !prefix.is_empty() {
                result["event"]["utf8Prefix"] = json!(STANDARD.encode(prefix));
            }
            result
        }
        ScreenChange::Data {
            offset,
            bytes,
            end,
            running,
        } => {
            let next = offset + bytes.len() as u64;
            let event = (!bytes.is_empty()).then(|| {
                json!({
                    "type":"data","offset":offset,"nextOffset":next,"base64":STANDARD.encode(bytes)
                })
            });
            json!({"position":next,"event":event,"end":!running && next==end})
        }
    }
}

/// A formatted screen without the targets of its links, which can be longer than its text.
fn without_links(screen: &str) -> String {
    let mut parts = screen.split("\x1b]8;;");
    let first = parts.next().unwrap_or_default().to_owned();
    parts.fold(first, |text, part| {
        text + part.split_once("\x1b\\").map_or(part, |(_, rest)| rest)
    })
}

pub(super) fn byte_page(session: &Terminal, state: &State, after: u64) -> Result<Value, Fault> {
    let (start, bytes, end) = session.output_page(after, PAGE).map_err(|_| UNAVAILABLE)?;
    if start != after {
        return Err((
            "cursor_expired",
            "The requested terminal bytes have left the retained journal",
        ));
    }
    if after > end {
        return Err((
            "cursor_ahead",
            "The requested byte position exceeds the terminal journal",
        ));
    }
    let next = after + bytes.len() as u64;
    let event = (!bytes.is_empty()).then(|| {
        json!({
            "type":"bytes", "offset":after, "nextOffset":next, "base64":STANDARD.encode(bytes)
        })
    });
    let ended = !matches!(state, State::Starting | State::Running) && next == end;
    Ok(json!({"position":next,"event":event,"end":ended}))
}

struct Slot {
    request: String,
    key: String,
    terminal: String,
    position: Option<u64>,
    /// The last clear it was told of.
    cleared: u64,
    budget: Option<usize>,
    byte_stream: bool,
    /// Only a screen negotiated after recovery follows size changes.
    recovery_screen: Option<ScreenCursor>,
    acknowledged: bool,
    token: Option<String>,
    outstanding: usize,
}

#[derive(Default)]
pub(super) struct Streams {
    slots: Vec<Slot>,
    // At most the 32 selections approved at startup, for this connection only.
    recovered: std::collections::BTreeSet<String>,
}

pub(super) async fn emit(
    ws: &mut Socket,
    channel: &mut Session,
    runtime: &str,
    id: &str,
    result: Value,
) -> Result<()> {
    let reply =
        json!({"id":id,"ok":true,"streaming":true,"_meta":{"runtimeId":runtime},"result":result});
    timeout(Duration::from_secs(10), send(ws, channel, reply)).await??;
    Ok(())
}

impl Streams {
    pub(super) fn recovered(&mut self, handle: String) {
        self.recovered.insert(handle);
    }

    pub(super) fn active(&self) -> bool {
        !self.slots.is_empty()
    }

    pub(super) async fn subscribe(
        &mut self,
        ws: &mut Socket,
        channel: &mut Session,
        host: &Arc<Host>,
        id: &str,
        p: &Value,
        byte_stream: bool,
    ) -> Result<Option<Fault>> {
        let parsed = || -> Result<Slot, Fault> {
            let terminal = p["terminal"]
                .as_str()
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
                .ok_or(INVALID)?
                .to_string();
            let caps = &p["capabilities"];
            if p.get("resume").is_some()
                || p.get("viewport").is_some()
                || caps.get("terminalBinaryStream").is_some()
                || caps.get("mobileInputLeaseOnly").is_some()
            {
                return Err((
                    "unsupported_capability",
                    "This host supports read-only desktop JSON streams",
                ));
            }
            let client = if let Some(client) = p.get("client") {
                if client.get("type").is_some_and(|t| t != "desktop") {
                    return Err(DENIED);
                }
                Some(
                    client["id"]
                        .as_str()
                        .filter(|s| !s.is_empty() && s.len() <= 128)
                        .ok_or(INVALID)?,
                )
            } else {
                None
            };
            let key = client.map_or_else(|| terminal.clone(), |c| format!("{terminal}:{c}"));
            let budget = p
                .get("snapshotByteBudget")
                .map(|v| {
                    v.as_u64()
                        .filter(|n| *n > 0)
                        .map(|n| n.min(usize::MAX as u64) as usize)
                        .ok_or(INVALID)
                })
                .transpose()?;
            let position = if byte_stream {
                Some(
                    p["afterByte"]
                        .as_u64()
                        .filter(|n| *n <= i64::MAX as u64)
                        .ok_or(INVALID)?,
                )
            } else {
                None
            };
            let recovery_screen =
                (!byte_stream && self.recovered.contains(&terminal) && caps["recoveryScreen"] == 1)
                    .then(ScreenCursor::default);
            if recovery_screen.is_some() && caps["outputAck"] == 1 {
                return Err((
                    "unsupported_capability",
                    "Recovery screens do not support output acknowledgements",
                ));
            }
            Ok(Slot {
                request: id.to_owned(),
                key,
                terminal,
                position,
                cleared: 0,
                recovery_screen,
                byte_stream,
                acknowledged: false,
                token: (!byte_stream && caps["outputAck"] == 1)
                    .then(|| uuid::Uuid::new_v4().to_string()),
                outstanding: 0,
                budget,
            })
        };
        let slot = match parsed() {
            Ok(slot) => slot,
            Err(e) => return Ok(Some(e)),
        };
        if self.slots.iter().any(|s| s.request == id) {
            return Ok(Some(INVALID));
        }
        if let Some(i) = self.slots.iter().position(|s| s.key == slot.key) {
            let old = self.slots.remove(i);
            emit(ws, channel, &host.id, &old.request, json!({"type":"end"})).await?;
        }
        if self.slots.len() >= 4 {
            return Ok(Some((
                "stream_limit",
                "Four terminal streams are already active on this connection",
            )));
        }
        self.slots.push(slot);
        Ok(None)
    }

    pub(super) fn ack(&mut self, p: &Value) -> Result<Value, Fault> {
        if p.as_object().is_none_or(|o| o.len() != 2) {
            return Err(INVALID);
        }
        let token = p["streamToken"].as_str().ok_or(INVALID)?;
        let units = p["units"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| *n > 0)
            .ok_or(INVALID)?;
        let slot = self
            .slots
            .iter_mut()
            .find(|s| s.token.as_deref() == Some(token))
            .ok_or(DENIED)?;
        slot.outstanding = slot.outstanding.checked_sub(units).ok_or(INVALID)?;
        Ok(json!({"acknowledged":true}))
    }

    pub(super) async fn unsubscribe(
        &mut self,
        ws: &mut Socket,
        channel: &mut Session,
        host: &Host,
        p: &Value,
    ) -> Result<Result<Value, Fault>> {
        let Some(key) = p["subscriptionId"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 256)
        else {
            return Ok(Err(INVALID));
        };
        let slot = if let Some(id) = p.get("requestId") {
            let Some(id) = id.as_str().filter(|s| !s.is_empty() && s.len() <= 256) else {
                return Ok(Err(INVALID));
            };
            self.slots.iter().position(|s| s.request == id)
        } else {
            let with_client = p
                .get("client")
                .and_then(|c| c.get("id"))
                .and_then(Value::as_str)
                .map(|c| format!("{key}:{c}"));
            self.slots
                .iter()
                .position(|s| s.key == key || with_client.as_ref() == Some(&s.key))
        };
        if let Some(i) = slot {
            let old = self.slots.remove(i);
            emit(ws, channel, &host.id, &old.request, json!({"type":"end"})).await?;
        }
        Ok(Ok(json!({"unsubscribed":true})))
    }

    pub(super) async fn poll(
        &mut self,
        ws: &mut Socket,
        channel: &mut Session,
        host: &Arc<Host>,
    ) -> Result<()> {
        let mut i = 0;
        while i < self.slots.len() {
            let slot = &mut self.slots[i];
            if slot.outstanding >= 64 * 1024 {
                i += 1;
                continue;
            }
            let terminal = slot.terminal.clone();
            let recovered = self.recovered.contains(&terminal);
            let (bytes, position, cleared) = (slot.byte_stream, slot.position, slot.cleared);
            let mut screen = slot.recovery_screen;
            let worker = Arc::clone(host);
            let (result, screen) = tokio::task::spawn_blocking(move || {
                let result = if recovered {
                    worker.terminal_panes.page(
                        &worker.store,
                        &terminal,
                        bytes,
                        position,
                        cleared,
                        screen.as_mut(),
                    )
                } else {
                    let method = if bytes {
                        "terminal.subscribeBytes"
                    } else {
                        "terminal.subscribe"
                    };
                    let params = json!({"terminal":terminal,"position":position,"cleared":cleared});
                    terminals::query(
                        &worker.terminals,
                        &worker.terminal_controls,
                        &worker.store,
                        method,
                        &params,
                        "",
                    )
                    .map(Some)
                };
                (result, screen)
            })
            .await?;
            match result {
                Ok(None) => {
                    // No new screen yet, or the worker is still draining.
                    // Retry without advancing the cursor.
                    i += 1;
                    continue;
                }
                Ok(Some(mut result)) => {
                    let pos = result["position"].as_u64().expect("local journal position");
                    if let Some(token) = &slot.token
                        && !slot.acknowledged
                    {
                        let subscribed = json!({
                            "type":"subscribed","subscriptionId":slot.key,
                            "streamToken":token,"outputAck":true
                        });
                        emit(ws, channel, &host.id, &slot.request, subscribed).await?;
                        slot.acknowledged = true;
                    }
                    if slot.byte_stream && !slot.acknowledged {
                        emit(
                            ws,
                            channel,
                            &host.id,
                            &slot.request,
                            json!({"type":"cursor","offset":slot.position}),
                        )
                        .await?;
                        slot.acknowledged = true;
                    }
                    let mut event = result["event"].take();
                    if event["type"] == "scrollback"
                        && let Some(budget) = slot.budget
                    {
                        if serde_json::to_vec(&event)?.len() > budget {
                            event.as_object_mut().unwrap().remove("serialized");
                            event["truncated"] = true.into();
                            if slot.recovery_screen.is_none()
                                || serde_json::to_vec(&event)?.len() > budget
                            {
                                event["lines"] = json!([]);
                            }
                        }
                        if serde_json::to_vec(&event)?.len() > budget {
                            let fault = json!({"id":slot.request,"ok":false,"_meta":{"runtimeId":host.id},"error":{"code":"snapshot_too_large","message":"Snapshot budget is too small"}});
                            timeout(Duration::from_secs(10), send(ws, channel, fault)).await??;
                            self.slots.remove(i);
                            continue;
                        }
                    }
                    if slot.token.is_some()
                        && let Some(chunk) = event["chunk"].as_str()
                    {
                        slot.outstanding += chunk.encode_utf16().count();
                    }
                    if !event.is_null() {
                        emit(ws, channel, &host.id, &slot.request, event).await?;
                    }
                    slot.position = Some(pos);
                    slot.cleared = result["cleared"].as_u64().unwrap_or(0);
                    slot.recovery_screen = screen;
                    if result["end"] != true {
                        i += 1;
                        continue;
                    }
                    emit(ws, channel, &host.id, &slot.request, json!({"type":"end"})).await?;
                }
                Err((code, message)) => {
                    let fault = json!({"id":slot.request,"ok":false,"_meta":{"runtimeId":host.id},"error":{"code":code,"message":message}});
                    timeout(Duration::from_secs(10), send(ws, channel, fault)).await??;
                }
            }
            self.slots.remove(i);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recovery_prefix_is_counted_once_and_data_keeps_every_original_byte() {
        for split in 1..=3 {
            let character = "🙂".as_bytes();
            let mut bytes = b"ok".to_vec();
            bytes.extend_from_slice(&character[..split]);
            let offset = 10 + bytes.len() as u64;
            let page = recovered_page(ScreenChange::Scrollback {
                screen: Snapshot {
                    revision: 1,
                    position: offset,
                    reset_at: None,
                    cleared_at: Some(10),
                    keyboard_flags: None,
                    cell: None,
                    rows: 24,
                    cols: 80,
                    bytes: b"ok".to_vec(),
                },
                first: 10,
                bytes,
                reset: false,
            });
            let event = &page["event"];
            assert_eq!(event["lines"], json!(["ok"]));
            assert_eq!(event["nextOffset"], offset);
            assert_eq!(event["utf8Prefix"], STANDARD.encode(&character[..split]));
            let mut tail = character[split..].to_vec();
            // Invalid and incomplete bytes still advance the raw cursor.
            tail.extend_from_slice(&[0xff, 0xe2]);
            let end = offset + tail.len() as u64;
            let page = recovered_page(ScreenChange::Data {
                offset,
                bytes: tail.clone(),
                end,
                running: true,
            });
            assert_eq!(
                page["event"],
                json!({"type":"data","base64":STANDARD.encode(tail),
                "offset":offset,"nextOffset":end})
            );
            assert_eq!(page["position"], end);
            assert_eq!(page["end"], false);
            let closed = recovered_page(ScreenChange::Data {
                offset: end,
                bytes: vec![],
                end,
                running: false,
            });
            assert!(closed["event"].is_null());
            assert_eq!(closed["end"], true);
        }
        // The old JSON stream still defers an incomplete code point.
        let legacy = data(10, 0, b"ok\xe2", 13, true);
        assert_eq!(legacy["event"], json!({"type":"data","chunk":"ok"}));
        assert_eq!(legacy["position"], 12);
    }

    #[test]
    fn a_screen_without_its_links_has_the_same_text_and_colors() {
        let size = std::num::NonZeroU16::new(20).unwrap();
        let mut parser = ruca_terminal::Parser::new(size, size, 0);
        parser.process(b"\x1b[31ma\x1b]8;;https://example.org/\x07link\x1b[m\x1b]8;;\x07 end");
        let screen = parser.screen().state_formatted();
        let plain = without_links(&screen);
        assert!(screen.contains("example.org") && !plain.contains("\x1b]8"));
        let mut other = ruca_terminal::Parser::new(size, size, 0);
        other.process(plain.as_bytes());
        assert_eq!(without_links(&other.screen().state_formatted()), plain);
        assert_eq!(other.screen().contents(), "alink end");
    }
}

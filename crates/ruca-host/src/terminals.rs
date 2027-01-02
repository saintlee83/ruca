pub(crate) mod active;
pub(crate) mod fit;
pub(crate) mod launch;
pub(crate) mod policy;
pub(crate) mod recovery;
pub(crate) mod sleep;
pub(crate) mod stop_set;
use crate::shares::{DENIED, Fault, INVALID, Share, Shares};
use ruca_sessions::{Info, Session, State, Store as Sessions, Uuid};
use ruca_workspace::{Store, Workspace};
use serde_json::{Value, json};
use std::num::NonZeroU16;

const UNAVAILABLE: Fault = ("internal_error", "Could not read shared terminal state");
const PREVIEW_BYTES: usize = 32 * 1024;
const PAGE_BYTES: usize = 256 * 1024;

pub(super) fn stop_exact(shares: &Shares, store: &Store, params: &Value) -> Result<Value, Fault> {
    if shares.is_empty() {
        return Err(DENIED);
    }
    let p = params.as_object().ok_or(INVALID)?;
    if p.keys().any(|k| {
        !matches!(
            k.as_str(),
            "worktree" | "expectedPtyIds" | "targetOnly" | "keepHistory"
        )
    }) {
        return Err(INVALID);
    }
    let selector = params["worktree"].as_str().ok_or(INVALID)?;
    let share = shares
        .0
        .iter()
        .find(|s| s.matches(selector))
        .ok_or(DENIED)?;
    share.active(store)?;
    let ids = params["expectedPtyIds"]
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= 64)
        .ok_or(INVALID)?;
    let id = ids[0]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or(INVALID)?;
    if ids
        .iter()
        .any(|value| value.as_str().and_then(|s| Uuid::parse_str(s).ok()) != Some(id))
    {
        return Err((
            "terminal_exact_stop_requires_single_pty",
            "Select one interactive PTY",
        ));
    }
    if p.get("keepHistory").is_some_and(|v| !v.is_boolean()) {
        return Err(INVALID);
    }
    let target_only = p
        .get("targetOnly")
        .map(|v| v.as_bool().ok_or(INVALID))
        .transpose()?
        .unwrap_or(false);
    let stopped = Sessions::open_default()
        .map_err(|_| UNAVAILABLE)?
        .stop_exact(&share.session_cwd, share.directory(), id, target_only)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::InvalidInput => (
                "terminal_stop_pty_set_mismatch",
                "Live PTYs do not match the selection",
            ),
            std::io::ErrorKind::WouldBlock => (
                "terminal_liveness_unavailable",
                "The terminal inventory is changing",
            ),
            _ => (
                "terminal_exact_stop_failed",
                "Could not confirm the selected terminal stopped",
            ),
        })?;
    serde_json::to_value(stopped).map_err(|_| UNAVAILABLE)
}

pub(super) fn query(
    shares: &Shares,
    controls: &Shares,
    store: &Store,
    method: &str,
    params: &Value,
    request_id: &str,
) -> Result<Value, Fault> {
    let mutation = matches!(
        method,
        "terminal.send" | "terminal.resizeForClient" | "terminal.resetInputModes"
    );
    if controls.is_empty() && (mutation || shares.is_empty()) {
        return Err(DENIED);
    }
    let p = params.as_object().ok_or(INVALID)?;
    let selector = p
        .get("worktree")
        .map(|v| v.as_str().ok_or(INVALID))
        .transpose()?;
    let mut grants = Vec::new();
    for (share, control) in controls
        .0
        .iter()
        .map(|s| (s, true))
        .chain(shares.0.iter().map(|s| (s, false)))
    {
        if mutation && !control {
            continue;
        }
        if selector.is_none_or(|s| share.matches(s))
            && let Ok((workspace, _)) = share.active(store)
        {
            grants.push((share, workspace, control));
        }
    }
    if selector.is_some() && grants.is_empty() {
        return Err(DENIED);
    }
    let sessions = Sessions::open_default().map_err(|_| UNAVAILABLE)?;
    if method == "terminal.list" {
        let limit = limit(params, 200, 1000)?;
        let preview = p
            .get("includePreview")
            .map(|v| v.as_bool().ok_or(INVALID))
            .transpose()?
            .unwrap_or(true);
        let handles = p
            .get("handles")
            .map(|v| {
                let a = v.as_array().filter(|a| a.len() <= 64).ok_or(INVALID)?;
                a.iter()
                    .map(|v| {
                        v.as_str()
                            .filter(|s| !s.is_empty() && s.len() <= 256)
                            .ok_or(INVALID)
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        let mut total = 0;
        let mut rows = Vec::new();
        for info in sessions.list().map_err(|_| UNAVAILABLE)? {
            let Some((share, workspace, control)) =
                grants.iter().find(|(s, _, _)| s.session_cwd == info.cwd)
            else {
                continue;
            };
            let handle = info.id.to_string();
            if handles
                .as_ref()
                .is_some_and(|h| !h.contains(&handle.as_str()))
            {
                continue;
            }
            // It does not hide the others of its folder.
            if info.unread() {
                continue;
            }
            let session = match sessions.open(info.id) {
                Ok(session) => session,
                // Deleted with its workspace since it was listed.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return Err(UNAVAILABLE),
            };
            let binding = session
                .launch_directory_matches(share.directory())
                .map_err(|_| UNAVAILABLE)?;
            if binding == Some(false)
                || binding.is_none() && !shares.0.iter().any(|s| s.id == share.id)
            {
                continue;
            }
            total += 1;
            if rows.len() < limit {
                let writable = *control && info.state == State::Running && binding == Some(true);
                let mut row = summary(&info, share, workspace, writable);
                if preview {
                    row["preview"] = json!(preview_text(&session)?);
                }
                rows.push(row)
            }
        }
        return Ok(json!({"terminals":rows,"totalCount":total,"truncated":rows.len()<total}));
    }
    let scrollback = method == "session.readTerminalScrollback";
    let id = if scrollback {
        if selector.is_none() || p.len() != 2 {
            return Err(INVALID);
        }
        let reference = params["ref"]
            .as_str()
            .and_then(|s| s.strip_prefix("v1-"))
            .ok_or(INVALID)?;
        let id = Uuid::parse_str(reference).map_err(|_| INVALID)?;
        if id.simple().to_string() != reference {
            return Err(INVALID);
        }
        id
    } else {
        Uuid::parse_str(params["terminal"].as_str().ok_or(INVALID)?).map_err(|_| DENIED)?
    };
    let mut session = sessions.open(id).map_err(|_| DENIED)?;
    let info = session.info().map_err(|_| DENIED)?;
    let (share, workspace, control) = grants
        .iter()
        .find(|(s, _, _)| s.session_cwd == info.cwd)
        .ok_or(DENIED)?;
    if let Some(expected) = p.get("expectedIncarnationId")
        && expected.as_str() != Some(&id.to_string())
    {
        return Err(DENIED);
    }
    let binding = session
        .launch_directory_matches(share.directory())
        .map_err(|_| DENIED)?;
    if binding == Some(false)
        || binding.is_none() && (mutation || !shares.0.iter().any(|s| s.id == share.id))
    {
        return Err(DENIED);
    }
    if mutation {
        return mutate(&mut session, share, method, params, request_id);
    }
    if scrollback {
        let (first, bytes, _) = session.transcript_with_cursor().map_err(|_| UNAVAILABLE)?;
        let mut buffer = ruca_sessions::plain_transcript(&bytes);
        // A suffix keeps the latest output and leaves space for JSON escaping.
        let mut start = buffer.len().saturating_sub(1024 * 1024);
        while !buffer.is_char_boundary(start) {
            start += 1;
        }
        buffer.drain(..start);
        return Ok(json!({"buffer":buffer,"truncated":first!=0 || start!=0}));
    }
    if method == "terminal.subscribeBytes" {
        return super::terminal_stream::byte_page(
            &session,
            &info.state,
            p["position"].as_u64().ok_or(INVALID)?,
        );
    }
    if method == "terminal.subscribe" {
        let position = p["position"].as_u64();
        let after = position.map(|at| (at, p["cleared"].as_u64().unwrap_or(0)));
        return super::terminal_stream::page(&session, &info.state, after);
    }
    if method == "terminal.show" {
        let writable = *control && info.state == State::Running && binding == Some(true);
        let mut row = summary(&info, share, workspace, writable);
        row["preview"] = json!(preview_text(&session)?);
        row["paneRuntimeId"] = json!(0);
        row["rendererGraphEpoch"] = json!(0);
        return Ok(json!({"terminal":row}));
    }
    let screen = p
        .get("screen")
        .map(|v| v.as_bool().filter(|&v| v).ok_or(INVALID))
        .transpose()?
        .unwrap_or(false);
    let cursor = p
        .get("cursor")
        .map(|v| {
            v.as_u64()
                .filter(|&n| n <= 9_007_199_254_740_991)
                .ok_or(INVALID)
        })
        .transpose()?;
    if cursor.is_some() && screen {
        return Err(INVALID);
    }
    let limit = limit(params, if cursor.is_some() { 2000 } else { 120 }, 2000)?;
    let mut read = if screen {
        let screen = screen_text(&session)?;
        let content = screen.as_deref().unwrap_or_default();
        let lines: Vec<_> = content.lines().map(str::to_owned).collect();
        let count = lines.len();
        let mut tail = lines
            .into_iter()
            .skip(count.saturating_sub(limit))
            .collect();
        let clipped = trim_tail(&mut tail, PREVIEW_BYTES);
        json!({"tail":tail,"limited":count>limit || clipped,"truncated":false,"returnedLineCount":tail.len(),
            "source":if screen.is_some() {"screen"} else {"screen-unavailable"},"nextCursor":null})
    } else {
        transcript(&session, cursor, limit)?
    };
    read["handle"] = json!(id);
    read["status"] = json!(match info.state {
        State::Running => "running",
        State::Exited | State::Stopped => "exited",
        _ => "unknown",
    });
    Ok(json!({"terminal":read}))
}

fn limit(p: &Value, default: usize, max: usize) -> Result<usize, Fault> {
    p.get("limit")
        .map(|v| {
            v.as_u64()
                .map(|n| n.clamp(1, max as u64) as usize)
                .ok_or(INVALID)
        })
        .transpose()
        .map(|v| v.unwrap_or(default))
}
fn summary(info: &Info, share: &Share, workspace: &Workspace, writable: bool) -> Value {
    let live = info.state == State::Running;
    let mut row = json!({"scrollbackRef":format!("v1-{}",info.id.simple()),"handle":info.id,"incarnationId":info.id,"ptyId":live.then_some(info.id),"worktreeId":share.id,
        "worktreePath":share.path,"branch":workspace.branch.as_deref().unwrap_or(""),"tabId":info.id,"leafId":info.id,
        "title":info.title,"connected":live,"writable":writable,"lastOutputAt":null,"executionHostId":"local",
        "state":info.state });
    match (info.state, info.exit_code) {
        (State::Exited, Some(code)) => row["exitCause"] = json!({"kind":"exited","exitCode":code}),
        (State::Stopped, _) => row["exitCause"] = json!({"kind":"operator_close"}),
        _ => (),
    }
    row
}
fn screen_text(session: &Session) -> Result<Option<String>, Fault> {
    let s = session.screen().map_err(|_| UNAVAILABLE)?;
    if s.revision == 0 {
        return Ok(None);
    }
    let rows = NonZeroU16::new(s.rows)
        .filter(|n| n.get() <= 200)
        .ok_or(UNAVAILABLE)?;
    let cols = NonZeroU16::new(s.cols)
        .filter(|n| n.get() <= 400)
        .ok_or(UNAVAILABLE)?;
    let mut parser = ruca_terminal::Parser::new(rows, cols, 0);
    parser.process(&s.bytes);
    Ok(Some(parser.screen().contents()))
}
fn preview_text(session: &Session) -> Result<String, Fault> {
    let content = screen_text(session)?.unwrap_or_default();
    let mut lines: Vec<String> = content.lines().rev().take(6).map(str::to_owned).collect();
    lines.reverse();
    trim_tail(&mut lines, 300);
    Ok(lines.join("\n"))
}
// Drop oldest text first, preserving UTF-8 boundaries and accounting for line separators.
fn trim_tail(lines: &mut Vec<String>, budget: usize) -> bool {
    let mut remaining = budget;
    for i in (0..lines.len()).rev() {
        let line = &mut lines[i];
        if line.len() > remaining {
            let cut = line.ceil_char_boundary(line.len() - remaining);
            line.drain(..cut);
            lines.drain(..i);
            return true;
        }
        remaining -= line.len();
        if i > 0 && remaining == 0 {
            lines.drain(..i);
            return true;
        }
        remaining = remaining.saturating_sub(1);
    }
    false
}
fn transcript(session: &Session, cursor: Option<u64>, limit: usize) -> Result<Value, Fault> {
    let (first, data, completed) = session.transcript_with_cursor().map_err(|_| UNAVAILABLE)?;
    let mut bytes = &data[..];
    // A retained journal can begin in the middle of a multibyte character or terminal escape.
    if first != 0
        && let Some(i) = bytes.iter().position(|&b| b == b'\n')
    {
        bytes = &bytes[i + 1..];
    }
    let count = bytes.iter().filter(|&&b| b == b'\n').count();
    let oldest = completed.map(|n| n.saturating_sub(count as u64));
    let mut lines = bytes.split_inclusive(|&b| b == b'\n');
    let to_text = |raw: &[u8]| {
        let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
        ruca_sessions::plain_transcript(raw.strip_suffix(b"\r").unwrap_or(raw))
    };
    let (tail, truncated, limited, next) = if let Some(cursor) = cursor {
        let start = oldest.ok_or(("cursor_unavailable", "Legacy journal lost its oldest lines"))?;
        let latest = completed.ok_or(UNAVAILABLE)?;
        let begin = cursor.clamp(start, latest);
        let available = (latest - begin) as usize;
        let mut tail = Vec::new();
        let mut used = 0;
        let mut clipped = false;
        for raw in lines
            .by_ref()
            .skip((begin - start) as usize)
            .take(available.min(limit))
        {
            let mut line = to_text(raw);
            if used + line.len() > PAGE_BYTES {
                if !tail.is_empty() {
                    break;
                }
                line.truncate(line.floor_char_boundary(PAGE_BYTES));
                clipped = true;
            }
            used += line.len() + 1;
            tail.push(line);
        }
        let next = begin + tail.len() as u64;
        (
            tail,
            cursor < start || clipped,
            next < latest || clipped,
            Some(next),
        )
    } else {
        let total = count + usize::from(!bytes.is_empty() && !bytes.ends_with(b"\n"));
        let mut tail: Vec<_> = lines
            .skip(total.saturating_sub(limit))
            .map(to_text)
            .collect();
        // Cursor pages contain completed lines only, so a clipped partial cannot be replayed yet.
        let partial_clipped =
            !bytes.ends_with(b"\n") && tail.last().is_some_and(|line| line.len() > PREVIEW_BYTES);
        let clipped = trim_tail(&mut tail, PREVIEW_BYTES);
        (
            tail,
            first != 0 || partial_clipped,
            clipped || total > limit,
            completed,
        )
    };
    let mut result = json!({"source":"stream","tail":tail,"truncated":truncated,"limited":limited,"returnedLineCount":tail.len(),"nextCursor":next.map(|n|n.to_string())});
    if let Some(n) = oldest {
        result["oldestCursor"] = json!(n.to_string())
    }
    if let Some(n) = completed {
        result["latestCursor"] = json!(n.to_string())
    }
    Ok(result)
}

fn control_fault(e: std::io::Error) -> Fault {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::PermissionDenied => DENIED,
        ErrorKind::Unsupported => (
            "terminal_reset_unsupported",
            "Terminal worker does not support input mode reset",
        ),
        ErrorKind::AlreadyExists => (
            "request_conflict",
            "Request ID already bound to another operation",
        ),
        ErrorKind::InvalidInput => INVALID,
        ErrorKind::BrokenPipe => ("terminal_not_writable", "Terminal is not running"),
        ErrorKind::WouldBlock => ("terminal_busy", "Terminal input queue is full"),
        ErrorKind::TimedOut => (
            "terminal_delivery_unconfirmed",
            "Retry with the same request ID to check delivery",
        ),
        _ => ("internal_error", "Could not apply terminal control"),
    }
}

fn mutate(
    session: &mut Session,
    share: &Share,
    method: &str,
    p: &Value,
    request: &str,
) -> Result<Value, Fault> {
    use ruca_sessions::control::{Accepted, Control};
    let fields = p.as_object().ok_or(INVALID)?;
    let unsupported = |keys: &[&str]| fields.keys().any(|k| !keys.contains(&k.as_str()));
    let mut input = String::new();
    let action = if method == "terminal.resetInputModes" {
        if unsupported(&["terminal", "expectedIncarnationId"]) {
            return Err(INVALID);
        }
        Control::ResetInputModes
    } else if method == "terminal.send" {
        if unsupported(&[
            "terminal",
            "expectedIncarnationId",
            "text",
            "enter",
            "interrupt",
            "client",
        ]) {
            return Err(INVALID);
        }
        if let Some(client) = p.get("client") {
            let c = client.as_object().ok_or(INVALID)?;
            if c.keys().any(|k| !matches!(k.as_str(), "id" | "type"))
                || !c
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|v| !v.is_empty() && v.len() <= 128)
                || c.get("type").is_some_and(|v| v != "desktop")
            {
                return Err(INVALID);
            }
        }
        if let Some(text) = p.get("text") {
            input.push_str(text.as_str().ok_or(INVALID)?);
        }
        let flag = |key: &str| p.get(key).map(|v| v.as_bool().ok_or(INVALID)).transpose();
        if flag("enter")?.unwrap_or(false) {
            input.push('\r');
        }
        if flag("interrupt")?.unwrap_or(false) {
            input.push('\x03');
        }
        if input.is_empty() || input.len() > 128 * 1024 {
            return Err(INVALID);
        }
        Control::Input(&input)
    } else {
        let client = p["clientId"].as_str().ok_or(INVALID)?;
        match p["mode"].as_str() {
            Some("mobile-fit")
                if !unsupported(&[
                    "terminal",
                    "expectedIncarnationId",
                    "mode",
                    "rows",
                    "cols",
                    "clientId",
                ]) =>
            {
                let size = |k: &str, min: u16, max: u16| {
                    p[k].as_f64()
                        .filter(|n| n.is_finite() && *n > 0.)
                        .map(|n| n.round().clamp(min as f64, max as f64) as u16)
                        .ok_or(INVALID)
                };
                Control::Fit {
                    client,
                    rows: size("rows", 8, 200)?,
                    cols: size("cols", 20, 400)?,
                }
            }
            Some("restore")
                if !unsupported(&["terminal", "expectedIncarnationId", "mode", "clientId"]) =>
            {
                Control::Restore { client }
            }
            _ => return Err(INVALID),
        }
    };
    let result = session
        .control(share.directory(), request, action)
        .map_err(control_fault)?;
    let handle = session.id();
    Ok(match result {
        Accepted::NotRestored => return Err(DENIED),
        Accepted::ResetRequested => json!({"reset":{"handle":handle,"requested":true}}),
        Accepted::Input(bytes) => {
            json!({"send":{"handle":handle,"accepted":true,"bytesWritten":bytes}})
        }
        Accepted::Size {
            rows,
            cols,
            previous,
        } => json!({"terminal":{"handle":handle,"rows":rows,"cols":cols,
            "previousRows":previous.map(|p|p.0),"previousCols":previous.map(|p|p.1),"mode":if previous.is_some(){"mobile-fit"}else{"desktop-fit"}}}),
    })
}

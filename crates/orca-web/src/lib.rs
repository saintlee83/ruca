//! Read-only browser client for the paired runtime. The browser only transports
//! encrypted frames. Each connection owns its keys, counters and pending RPC.
use orca_transport::{
    catalog::{Query, Report, check_reply, display_reply, rpc_request},
    offer::ParsedOffer,
    paired::{ClientHandshake, Session, Transport},
};
use serde_json::{Value, json};
use zeroize::Zeroizing;

type Result<T> = std::result::Result<T, &'static str>;
const BAD_FRAME: &str = "The host returned an invalid or unauthenticated frame.";
const FRAME_LIMIT: usize = 6 * 1024 * 1024;
const LINK_LIMIT: usize = 129 * 1024;

enum Stage {
    ReadyFrame(ClientHandshake),
    AuthFrame(Session),
    Idle(Session),
    Reply(Session, Query, String),
}

struct Client {
    token: Zeroizing<String>,
    stage: Option<Stage>,
    next_id: u32,
    confirmed_runtime: bool,
}

impl Client {
    fn start(code: &str) -> Result<(Self, Value)> {
        let mut offer = ParsedOffer::runtime(code.as_bytes())
            .map_err(|_| "Use a direct runtime access link from your Orca host.")?;
        let query: Vec<_> = offer
            .endpoint
            .query_pairs()
            .into_owned()
            .filter(|(key, _)| key != "orca-client")
            .collect();
        offer
            .endpoint
            .query_pairs_mut()
            .clear()
            .extend_pairs(query)
            .append_pair("orca-client", "web");
        let client = ClientHandshake::start(offer.key, Transport::Direct)
            .map_err(|_| "Could not initialize encryption.")?;
        let command = json!({"endpoint":offer.endpoint.as_str(),"send":client.hello().to_string()});
        Ok((
            Self {
                token: Zeroizing::new(offer.token),
                stage: Some(Stage::ReadyFrame(client)),
                next_id: 0,
                confirmed_runtime: false,
            },
            command,
        ))
    }

    fn request(&mut self, mut session: Session, query: Query) -> Result<Value> {
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or("Reconnect to start a new request sequence.")?;
        let id = self.next_id.to_string();
        let request =
            Zeroizing::new(rpc_request(&id, query.method(), &self.token, None).to_string());
        let frame = session.seal_text(&request).map_err(|_| BAD_FRAME)?;
        self.stage = Some(Stage::Reply(session, query, id));
        Ok(json!({"send":frame}))
    }

    fn query(&mut self, name: &str) -> Result<Value> {
        let query = match name {
            "status" => Query::Status,
            "projects" => Query::Repositories,
            "worktrees" => Query::Worktrees,
            "activity" => Query::Activity,
            _ => return Err("Unknown catalog."),
        };
        if !self.confirmed_runtime {
            return Err("Connect to the host first.");
        }
        let Some(Stage::Idle(session)) = self.stage.take() else {
            return Err("Wait for the current request.");
        };
        self.request(session, query)
    }

    fn receive(&mut self, frame: &str) -> Result<Value> {
        if frame.len() > FRAME_LIMIT {
            return Err(BAD_FRAME);
        }
        match self.stage.take().ok_or(BAD_FRAME)? {
            Stage::ReadyFrame(client) => {
                if frame.len() > 16 * 1024 {
                    return Err(BAD_FRAME);
                }
                let reply = serde_json::from_str(frame).map_err(|_| BAD_FRAME)?;
                let mut session = client.accept_ready(&reply).map_err(|_| BAD_FRAME)?;
                let frame = session
                    .seal_token_auth(&self.token, false)
                    .map_err(|_| BAD_FRAME)?;
                self.stage = Some(Stage::AuthFrame(session));
                Ok(json!({"send":frame}))
            }
            Stage::AuthFrame(mut session) => {
                if frame.len() > 16 * 1024 {
                    return Err(BAD_FRAME);
                }
                session
                    .accept_token_auth(frame)
                    .map_err(|_| "The pinned host declined this runtime credential.")?;
                self.request(session, Query::Status)
            }
            Stage::Reply(mut session, query, id) => {
                let reply = open(&mut session, frame)?;
                if reply["_keepalive"] == true {
                    self.stage = Some(Stage::Reply(session, query, id));
                    return Ok(json!({}));
                }
                check_reply(&reply, &id).map_err(|_| BAD_FRAME)?;
                // Scope confirmation prevents a relabeled mobile invite being accepted here.
                if !self.confirmed_runtime
                    && (reply["ok"] != true || reply["result"]["deviceScope"] != "runtime")
                {
                    return Err("The host must confirm a runtime-scoped access link.");
                }
                let result = match display_reply(query, &reply) {
                    Ok(Report::Status(fields)) => json!({"title":"Runtime status","fields":fields}),
                    Ok(Report::Rows {
                        title,
                        rows,
                        total,
                        partial,
                    }) => json!({"title":title,"rows":rows,"total":total,"partial":partial}),
                    Err(message) => json!({"message":message}),
                };
                self.stage = Some(Stage::Idle(session));
                self.confirmed_runtime = true;
                Ok(json!({"report":result}))
            }
            Stage::Idle(_) => Err("Unexpected message from the host."),
        }
    }
}

fn open(session: &mut Session, frame: &str) -> Result<Value> {
    let plain = session.open_text(frame).map_err(|_| BAD_FRAME)?;
    serde_json::from_str(&plain).map_err(|_| BAD_FRAME)
}

fn dispatch(client: &mut Option<Client>, op: u32, bytes: &[u8]) -> Result<Value> {
    if op == 0 {
        *client = None;
        return Ok(json!({}));
    }
    let value = std::str::from_utf8(bytes).map_err(|_| BAD_FRAME)?;
    if op == 1 {
        *client = None;
        if bytes.len() > LINK_LIMIT {
            return Err("Access link is too long.");
        }
        let (next, command) = Client::start(value)?;
        *client = Some(next);
        return Ok(command);
    }
    let client = client.as_mut().ok_or("Connect to the host first.")?;
    match op {
        2 => client.receive(value),
        3 => client.query(value),
        _ => Err("Unknown browser action."),
    }
}

use std::{
    cell::RefCell,
    ffi::{CString, c_char},
};

thread_local! { static CLIENT: RefCell<Option<Client>> = const { RefCell::new(None) }; }

/// # Safety
/// The browser supplies a readable allocation of `length` bytes until this call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn orca_web_step(op: u32, input: *const u8, length: usize) -> *mut c_char {
    let reply = CLIENT.with_borrow_mut(|client| {
        let result = if length == 0 {
            dispatch(client, op, &[])
        } else if input.is_null() || length > FRAME_LIMIT {
            Err(BAD_FRAME)
        } else {
            dispatch(client, op, unsafe {
                std::slice::from_raw_parts(input, length)
            })
        };
        result.unwrap_or_else(|error| {
            *client = None;
            json!({"error":error})
        })
    });
    CString::new(reply.to_string())
        .expect("JSON escapes NUL")
        .into_raw()
}

/// # Safety
/// The pointer came from `orca_web_step` and is released exactly once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn orca_web_release(text: *mut c_char) {
    if !text.is_null() {
        drop(unsafe { CString::from_raw(text) });
    }
}

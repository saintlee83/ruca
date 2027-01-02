//! Recover only a terminal the owner selected within an existing output
//! grant. The metadata-only diagnostic grant remains independent.
use super::{DENIED, Fault, Grant, Grants, INVALID, Path, Result, Selection, Store, Uuid, Value};
use crate::{shares::Shares, terminal_stream};
use anyhow::{Context, ensure};
use ruca_sessions::{
    State,
    terminal_recovery::{Pane, ScreenCursor},
};
use serde::Deserialize;
use serde_json::json;
use std::time::{Duration, Instant};
use std::{collections::BTreeMap, io};

const UNAVAILABLE: Fault = (
    "terminal_not_recoverable",
    "Could not verify the original terminal or its history",
);

pub(crate) struct Panes(BTreeMap<String, (Grant, Pane)>);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    pane_key: String,
    worktree_id: String,
    expected_terminal: String,
}

fn fault(error: io::Error) -> Fault {
    match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => DENIED,
        _ => UNAVAILABLE,
    }
}

impl Panes {
    pub(crate) fn enabled(&self) -> bool {
        !self.0.is_empty()
    }

    pub(crate) fn open(
        store: &Store,
        args: &[String],
        credentials: &[Option<&Path>],
        shares: [&Shares; 2],
    ) -> Result<Self> {
        let mut selected = BTreeMap::new();
        for Selection { grant, id, target } in Grants::open(store, args, credentials)?.0 {
            let _held = grant.hold_registration(store)?;
            ensure!(
                shares
                    .iter()
                    .flat_map(|s| &s.0)
                    .any(|s| s.id == grant.share.id
                        && s.path == grant.share.path
                        && s.active(store).is_ok()),
                "Pane recovery needs --share-terminals or --control-terminals on the same worktree"
            );
            let pane = target
                .into_pane(store)
                .context("Choose a verified terminal or retained history")?;
            selected.insert(id.to_string(), (grant, pane));
        }
        Ok(Self(selected))
    }

    fn read<T>(
        &self,
        store: &Store,
        handle: &str,
        read: impl FnOnce(&Grant, &Pane) -> Result<T, Fault>,
    ) -> Result<T, Fault> {
        let (grant, pane) = self.0.get(handle).ok_or(DENIED)?;
        let _held = grant.hold_registration(store).map_err(fault)?;
        grant.active(store)?;
        let value = read(grant, pane)?;
        crate::files::check_root(&grant.share)?;
        Ok(value)
    }

    pub(crate) fn recover(&self, store: &Store, params: Value) -> Result<(String, Value), Fault> {
        if !params.is_object() {
            return Err(INVALID);
        }
        let request: Request = serde_json::from_value(params).map_err(|_| INVALID)?;
        let handle = request.expected_terminal;
        let id = Uuid::parse_str(&handle).map_err(|_| INVALID)?;
        if id.is_nil()
            || id.to_string() != handle
            || request.worktree_id.is_empty()
            || request.pane_key.is_empty()
        {
            return Err(INVALID);
        }
        // In Ruca's terminal.show, tab, leaf, incarnation and handle all
        // identify one immutable session. Never search by a display name.
        if request.pane_key != format!("{id}:{id}") {
            return Err(DENIED);
        }
        let until = Instant::now() + Duration::from_secs(5);
        let (state, history) = loop {
            let ready = self.read(store, &handle, |grant, pane| {
                if request.worktree_id != grant.share.id {
                    return Err(DENIED);
                }
                pane.describe(store).map_err(fault)
            })?;
            if let Some(snapshot) = ready {
                break snapshot;
            }
            // No PTY is attached until the worker's final state is known.
            if Instant::now() >= until {
                return Err(UNAVAILABLE);
            }
            std::thread::sleep(Duration::from_millis(40));
        };
        let live = state == State::Running;
        let result = json!({"terminal":{
            "handle":id, "tabId":id, "leafId":id, "incarnationId":id,
            "worktreeId":request.worktree_id, "executionHostId":"local",
            "connected":live, "ptyId":live.then_some(id), "writable":false,
            "state":state, "history":history, "scrollbackRef":format!("v1-{}",id.simple())
        }});
        Ok((handle, result))
    }

    /// A recovered connection must keep reading the pinned database. A
    /// lookup by UUID alone could follow a different journal after a move.
    pub(crate) fn page(
        &self,
        store: &Store,
        handle: &str,
        bytes: bool,
        position: Option<u64>,
        cleared: u64,
        screen: Option<&mut ScreenCursor>,
    ) -> Result<Option<Value>, Fault> {
        self.read(store, handle, |_, pane| {
            if let Some(cursor) = screen {
                return Ok(pane
                    .screen_page(store, cursor, terminal_stream::PAGE)
                    .map_err(fault)?
                    .map(terminal_stream::recovered_page));
            }
            pane.read(store, |session, state| {
                if bytes {
                    terminal_stream::byte_page(session, &state, position.ok_or(INVALID)?)
                } else {
                    terminal_stream::page(session, &state, position.map(|p| (p, cleared)))
                }
            })
            .map_err(fault)?
            .map(|(_, result)| result)
            .transpose()
        })
    }
}

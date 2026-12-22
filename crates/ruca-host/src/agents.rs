//! The agent catalog is projected from independently scoped chat and
//! terminal grants. A launch permission alone never grants transcript access.
mod waiting;
use crate::{
    Host,
    shares::{DENIED, Fault, INVALID, Share},
};
use ruca_remote::agents::{
    self,
    Command::{self, *},
    Surface,
};
use ruca_sessions::{State, Store as Sessions};
use serde_json::{Value, json};
use std::{cmp::Reverse, io};
use uuid::Uuid;
pub(super) use waiting::Waits;
pub(super) const MISSING: Fault = (
    "agent_launch_not_found",
    "No matching launch is available for replay",
);
const UNAVAILABLE: Fault = ("agent_unavailable", "Could not confirm the agent session");
pub(super) fn operation_error(error: io::Error) -> Fault {
    match error.kind() {
        io::ErrorKind::NotFound => MISSING,
        io::ErrorKind::AlreadyExists => (
            "request_conflict",
            "This launch UUID is bound to another target",
        ),
        io::ErrorKind::InvalidInput => INVALID,
        _ => UNAVAILABLE,
    }
}
// A chat grant does not share the host's absolute checkout path.
pub(super) fn workspace_id(share: &Share) -> String {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use ring::digest::{SHA256, digest};
    let key = digest(&SHA256, share.session_cwd.as_os_str().as_encoded_bytes());
    format!("worktree-{}", URL_SAFE_NO_PAD.encode(&key.as_ref()[..24]))
}
pub(super) fn matches(share: &Share, selector: &str) -> bool {
    share.matches(selector) || workspace_id(share) == selector
}
pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "terminal.resolvePane"
            | "terminal.agentId"
            | "agent.list"
            | "agent.show"
            | "agent.read"
            | "agent.send"
            | "agent.launch"
            | "agent.launchReplay"
    )
}
fn terminals(host: &Host) -> bool {
    !host.terminals.is_empty() || !host.terminal_controls.is_empty()
}
pub(super) fn capabilities(host: &Host) -> Vec<Value> {
    let mut out = Vec::new();
    if terminals(host) || host.agent_chats.as_ref().is_some_and(|g| g.has_chats()) {
        out.push(json!(agents::READ));
    }
    if host.agent_chats.as_ref().is_some_and(|g| g.can_create()) {
        out.push(json!(agents::CHAT));
    }
    if host
        .agent_chats
        .as_ref()
        .is_some_and(|g| g.has_agent_delivery())
    {
        out.push(json!(agents::DELIVERY));
    }
    if host
        .terminal_start
        .as_ref()
        .and_then(|g| g.agent())
        .is_some()
    {
        out.push(json!(agents::TERMINAL));
    }
    out
}
fn terminal(host: &Host, id: Uuid, limit: Option<u16>) -> Result<Value, Fault> {
    if !terminals(host) {
        return Err(DENIED);
    }
    host.active_terminals.with_session(&host.store,[&host.terminals,&host.terminal_controls],&id.to_string(),|session,share|{
        let inspection=session.inspect_process(false).map_err(|_|UNAVAILABLE)?;
        let agent=inspection.launch_agent.as_deref().ok_or(DENIED)?;
        if !inspection.verified || !inspection.is_running_agent {return Err(DENIED);}
        if let Some(n)=limit{
            let result=crate::terminals::query(&host.terminals,&host.terminal_controls,&host.store,"terminal.read",
                &json!({"terminal":id,"screen":true,"limit":n}),"agent-read")?;
            let screen=&result["terminal"];
            if screen["source"]!="screen"{return Err(("agent_no_transcript","No terminal screen is available"));}
            let entries=screen["tail"].as_array().ok_or(UNAVAILABLE)?.iter().map(|line|json!({"kind":"message","role":"terminal","text":line})).collect::<Vec<_>>();
            return Ok(json!({"orcaSessionId":id,"agent":agent,"kind":"terminal","source":"screen",
                "limited":screen["limited"],"entries":entries}));
        }
        // A verified running process does not prove whether its agent is still
        // working on a turn. Do not label its screen as an assistant message.
        Ok(json!({"orcaSessionId":id,"kind":"terminal","agent":agent,"state":"unknown","processState":"running",
            "paneKey":format!("{id}:{id}"),"updatedAt":session.info().map_err(|_|UNAVAILABLE)?.created_ms,"title":null,"lastAssistantMessage":null,
            "worktreeId":workspace_id(share)}))
    })
}
fn list(
    host: &Host,
    worktree: Option<String>,
    state: Option<agents::State>,
) -> Result<Value, Fault> {
    if !host.agent_chats.as_ref().is_some_and(|g| g.has_chats()) && !terminals(host) {
        return Err(DENIED);
    }
    if worktree
        .as_ref()
        .is_some_and(|s| s.is_empty() || s.len() > 128)
    {
        return Err(INVALID);
    }
    let mut rows = Vec::new();
    let mut truncated = false;
    let mut collect = |out: Result<Value, Fault>| -> Result<(), Fault> {
        let row = match out {
            Ok(v) => v,
            Err(DENIED) => return Ok(()),
            Err(e) => return Err(e),
        };
        if worktree.as_ref().is_none_or(|id| row["worktreeId"] == *id)
            && state.is_none_or(|s| row["state"] == json!(s))
        {
            rows.push(row);
        }
        Ok(())
    };
    if let Some(chats) = &host.agent_chats {
        for id in chats.shared_ids() {
            collect(chats.agent_record(&host.store, id, None))?;
        }
    }
    if terminals(host) {
        let sessions = Sessions::at(host.store.profile_dir()).map_err(|_| UNAVAILABLE)?;
        let mut checked = 0;
        for info in sessions.list().map_err(|_| UNAVAILABLE)? {
            if info.state != State::Running
                || !host
                    .terminals
                    .0
                    .iter()
                    .chain(&host.terminal_controls.0)
                    .any(|s| s.session_cwd == info.cwd)
            {
                continue;
            }
            if checked == 256 {
                truncated = true;
                break;
            }
            checked += 1;
            collect(terminal(host, info.id, None))?;
        }
    }
    rows.sort_by_key(|row| {
        Reverse((
            row["updatedAt"].as_u64(),
            row["orcaSessionId"].as_str().map(str::to_owned),
        ))
    });
    if rows.len() > 128 {
        rows.truncate(128);
        truncated = true;
    }
    Ok(json!({"agents":rows,"truncated":truncated}))
}
fn record(host: &Host, id: Uuid, limit: Option<u16>) -> Result<Value, Fault> {
    let chat = host
        .agent_chats
        .as_ref()
        .map_or(Err(DENIED), |g| g.agent_record(&host.store, id, limit));
    let pty = terminal(host, id, limit);
    match (chat, pty) {
        (Ok(_), Ok(_)) => Err((
            "agent_ambiguous",
            "Use the chat or terminal command for this ID",
        )),
        (Ok(value), Err(DENIED)) | (Err(DENIED), Ok(value)) => Ok(value),
        (Err(DENIED), Err(DENIED)) => Err(DENIED),
        _ => Err(UNAVAILABLE),
    }
}
pub(super) fn query(host: &Host, method: &str, params: Value) -> Result<Value, Fault> {
    let command: Command = serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
    match command {
        List { worktree_id, state } => list(host, worktree_id, state),
        Show { id } => {
            let row = record(host, id, None)?;
            Ok(json!({"orcaSessionId":id,"kind":row["kind"],"places":[row]}))
        }
        Read { id, limit } if (1..=100).contains(&limit) => record(host, id, Some(limit)),
        Read { .. } => Err(INVALID),
        Send {
            id,
            request_id,
            text,
            now,
        } => {
            if now {
                return Err((
                    "agent_unavailable",
                    "Live steering is not supported. Nothing was sent.",
                ));
            }
            host.agent_chats.as_ref().ok_or(DENIED)?.send_agent_message(
                &host.store,
                &host.id,
                id,
                request_id,
                &text,
            )
        }
        // Waits are registered on their owning socket before blocking dispatch.
        Wait { .. } => Err(INVALID),
        Pane {
            pane_key,
            worktree_id,
        }
        | TerminalId {
            pane_key,
            worktree_id,
        } => {
            if !terminals(host) {
                return Err(DENIED);
            }
            let (tab, leaf) = pane_key
                .split_once(':')
                .filter(|(a, b)| a == b)
                .ok_or(INVALID)?;
            let id: Uuid = tab.parse().map_err(|_| INVALID)?;
            if id.is_nil() || worktree_id.is_empty() || worktree_id.len() > 4096 {
                return Err(INVALID);
            }
            host.active_terminals.with_session(&host.store,[&host.terminals,&host.terminal_controls],leaf,|session,share|{
                if !matches(share,&worktree_id)||session.info().map_err(|_|UNAVAILABLE)?.state!=State::Running{return Err(DENIED);}
                if method=="terminal.agentId"{
                    let inspection=session.inspect_process(false).map_err(|_|UNAVAILABLE)?;
                    return Ok(json!({"orcaSessionId":(inspection.is_running_agent && inspection.verified).then_some(id)}));
                }
                Ok(json!({"terminal":{"handle":id,"tabId":id,"leafId":id,"ptyId":id,"connected":true,"worktreeId":workspace_id(share)}}))
            })
        }
        Launch {
            agent,
            operation_id,
            surface,
            target,
        }
        | Replay {
            agent,
            operation_id,
            surface,
            target,
        } => {
            if operation_id.is_nil()
                || agent.is_empty()
                || agent.len() > 128
                || target.worktree.is_empty()
                || target.worktree.len() > 4096
            {
                return Err(INVALID);
            }
            let replay = method == "agent.launchReplay";
            match surface {
                Surface::Chat => {
                    let receipt = host.agent_chats.as_ref().ok_or(DENIED)?.open_slot(
                        &host.store,
                        operation_id,
                        Some((&agent, &target.worktree)),
                        replay,
                        None,
                    )?;
                    Ok(
                        json!({"orcaSessionId":receipt["sessionId"],"agent":agent,"kind":"chat","operationId":operation_id}),
                    )
                }
                Surface::Terminal => host.terminal_start.as_ref().ok_or(DENIED)?.launch_agent(
                    &host.store,
                    &agent,
                    &target.worktree,
                    operation_id,
                    replay,
                ),
            }
        }
    }
}

//! Exact local bot and private Composio user grants. Tool selection does
//! not invoke tools, configure an MCP command or create an OAuth session.
use crate::{
    chat_store::Pinned,
    provider_pages::Pages,
    shares::{DENIED, Fault, INVALID},
};
use anyhow::{Context as _, Result, ensure};
use ruca_remote::bot_tools::Command::{self, *};
use ruca_workspace::composio::{
    Page, named_user,
    paired::{Binding, Read},
    tool_slug,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, IsTerminal, Read as _},
    path::Path,
};
use uuid::Uuid;
#[derive(clap::Args, Default)]
#[group(skip)]
pub(super) struct Options {
    /// Share one bot's saved tool list for this fixed Composio user.
    #[arg(long,num_args=2,value_names=["BOT","USER"],action=clap::ArgAction::Append)]
    share_bot_tools: Vec<String>,
    /// Allow selecting or deselecting this exact slug for the shared bot.
    #[arg(long,num_args=2,value_names=["BOT","SLUG"],action=clap::ArgAction::Append,requires="share_bot_tools")]
    edit_bot_tool: Vec<String>,
    /// Read Composio's public toolkit and tool catalog for this shared bot.
    #[arg(long,value_name="BOT",requires_all=["composio_key_stdin","share_bot_tools"])]
    share_composio_catalog: Vec<Uuid>,
    /// Show private toolkit connection states for the shared bot's user.
    #[arg(long,value_name="BOT",requires_all=["composio_key_stdin","share_bot_tools"])]
    share_composio_connections: Vec<Uuid>,
    /// Read one project key through a private pipe ending at EOF.
    #[arg(long,conflicts_with_all=["google_token_stdin","ssh_foreground_owner_key"],requires="share_bot_tools")]
    composio_key_stdin: bool,
}
struct Scope {
    user: String,
    nonce: Uuid,
    editable: BTreeSet<String>,
    catalog: bool,
    accounts: bool,
}
pub(super) struct Grants {
    scopes: BTreeMap<Uuid, Scope>,
    store: Pinned,
    binding: Option<Binding>,
    pages: Pages,
    slots: tokio::sync::Semaphore,
}
const FAILED: Fault = (
    "tool_unavailable",
    "Cannot read the selected tool or connection",
);
const CHANGED: Fault = ("tools_changed", "Review the current tool selection");
fn fault(error: io::Error) -> Fault {
    match error.kind() {
        io::ErrorKind::InvalidInput => INVALID,
        io::ErrorKind::AlreadyExists => CHANGED,
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound => DENIED,
        _ => FAILED,
    }
}
pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "bots.composio.status"
            | "bots.tools.list"
            | "bots.tools.context"
            | "bots.tools.add"
            | "bots.tools.remove"
            | "bots.tools.update"
            | "bots.composio.apps"
            | "bots.composio.app"
            | "bots.tools.details"
            | "bots.composio.connections"
    )
}
impl Scope {
    fn version(&self, tools: &[String]) -> String {
        let mut sha = ring::digest::Context::new(&ring::digest::SHA256);
        sha.update(self.nonce.as_bytes());
        for tool in tools {
            sha.update(tool.as_bytes());
            sha.update(&[0]);
        }
        sha.finish()
            .as_ref()
            .iter()
            .map(|v| format!("{v:02x}"))
            .collect()
    }
    fn view(&self, bot: Uuid, selected: &[String]) -> Value {
        json!({"botId":bot,"provider":"composio","tools":selected,"version":self.version(selected),"editable":self.editable})
    }
}
impl Grants {
    pub(super) fn open(profile: &Path, o: Options) -> Result<Option<Self>> {
        if o.share_bot_tools.is_empty() {
            return Ok(None);
        }
        ensure!(
            o.share_bot_tools.len() <= 128 && o.edit_bot_tool.len() <= 1024,
            "Choose up to 64 bots and 512 individual tool grants"
        );
        let mut store = Pinned::open(profile)?;
        let mut scopes = BTreeMap::new();
        for pair in o.share_bot_tools.chunks_exact(2) {
            let bot = pair[0].parse::<Uuid>()?;
            let user = named_user(&pair[1])?.to_owned();
            store.initial().composio_tools(bot, &user)?;
            let scope = Scope {
                user,
                nonce: Uuid::new_v4(),
                editable: Default::default(),
                catalog: false,
                accounts: false,
            };
            ensure!(
                scopes.insert(bot, scope).is_none(),
                "Select one Composio user per bot"
            );
        }
        for pair in o.edit_bot_tool.chunks_exact(2) {
            let scope = scopes
                .get_mut(&pair[0].parse::<Uuid>()?)
                .context("Select the bot's Composio user before editing tools")?;
            scope.editable.insert(tool_slug(&pair[1])?.to_string());
            ensure!(
                scope.editable.len() <= 100,
                "Choose up to 100 editable tools per bot"
            );
        }
        for id in &o.share_composio_catalog {
            scopes
                .get_mut(id)
                .context("Select a shared bot for catalog access")?
                .catalog = true;
        }
        for id in &o.share_composio_connections {
            scopes
                .get_mut(id)
                .context("Select a shared bot for connection access")?
                .accounts = true;
        }
        let binding = if o.composio_key_stdin {
            ensure!(
                !o.share_composio_catalog.is_empty() || !o.share_composio_connections.is_empty(),
                "Approve a Composio catalog or connection query"
            );
            ensure!(
                !io::stdin().is_terminal(),
                "Supply one Composio project key over a pipe"
            );
            let mut data = zeroize::Zeroizing::new(Vec::new());
            io::stdin().lock().take(8195).read_to_end(&mut data)?;
            let raw =
                std::str::from_utf8(&data).map_err(|_| anyhow::anyhow!("Invalid project key"))?;
            Some(Binding::capture(
                raw.strip_suffix("\r\n")
                    .or_else(|| raw.strip_suffix('\n'))
                    .unwrap_or(raw),
            )?)
        } else {
            None
        };
        Ok(Some(Self {
            scopes,
            store,
            binding,
            pages: Pages::default(),
            slots: tokio::sync::Semaphore::new(2),
        }))
    }
    pub(super) fn query(&self, method: &str, mut params: Value) -> Result<Value, Fault> {
        let bot = serde_json::from_value::<Uuid>(
            params
                .as_object_mut()
                .and_then(|p| p.remove("botId"))
                .ok_or(INVALID)?,
        )
        .map_err(|_| INVALID)?;
        let scope = self.scopes.get(&bot).ok_or(DENIED)?;
        let cursor = if let Some(raw) = params.as_object_mut().and_then(|p| p.remove("cursor")) {
            if !matches!(
                method,
                "bots.composio.apps" | "bots.composio.app" | "bots.composio.connections"
            ) {
                return Err(INVALID);
            }
            serde_json::from_value::<Option<Uuid>>(raw).map_err(|_| INVALID)?
        } else {
            None
        };
        let key = ring::digest::digest(
            &ring::digest::SHA256,
            &serde_json::to_vec(&(method, bot, &params)).map_err(|_| INVALID)?,
        );
        let cmd: Command = serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let chat = self.store.lock(FAILED)?;
        let selected = chat.composio_tools(bot, &scope.user).map_err(fault)?;
        match cmd {
            Status {} => {
                return Ok(
                    json!({"botId":bot,"selected":selected.len(),"canEdit":!scope.editable.is_empty(),"catalog":scope.catalog,"connections":scope.accounts}),
                );
            }
            List {} => return Ok(scope.view(bot, &selected)),
            Context {} => {
                let allowed = scope
                    .editable
                    .iter()
                    .filter(|t| !selected.contains(t))
                    .collect::<Vec<_>>();
                return Ok(
                    json!({"selected":selected,"availableToAdd":allowed,"version":scope.version(&selected),"execution":false}),
                );
            }
            Add { .. } | Remove { .. } | Update { .. } => {
                let mut replacement: BTreeSet<_> = selected.iter().cloned().collect();
                if scope.editable.is_empty() {
                    return Err(DENIED);
                }
                let version = match cmd {
                    Add { name, version } => {
                        if !scope.editable.contains(&name) {
                            return Err(DENIED);
                        }
                        replacement.insert(name);
                        version
                    }
                    Remove { name, version } => {
                        if !scope.editable.contains(&name) {
                            return Err(DENIED);
                        }
                        replacement.remove(&name);
                        version
                    }
                    Update {
                        tools,
                        version,
                        clear,
                    } => {
                        if tools.len() > 100 || clear != tools.is_empty() {
                            return Err(INVALID);
                        }
                        replacement.retain(|tool| !scope.editable.contains(tool));
                        for tool in tools {
                            if !scope.editable.contains(&tool) {
                                return Err(DENIED);
                            }
                            if !replacement.insert(tool) {
                                return Err(INVALID);
                            }
                        }
                        version
                    }
                    _ => unreachable!(),
                };
                if version != scope.version(&selected) {
                    return Err(CHANGED);
                }
                let now = chat
                    .change_composio_selection(
                        bot,
                        &scope.user,
                        &selected,
                        replacement.into_iter().collect(),
                    )
                    .map_err(fault)?;
                return Ok(scope.view(bot, &now));
            }
            Connections { .. } if !scope.accounts => return Err(DENIED),
            Apps { .. } | App { .. } | Details { .. } if !scope.catalog => return Err(DENIED),
            _ => (),
        }
        drop(chat);
        let cursor = self.pages.resolve(key, cursor)?;
        let page = |limit| Page {
            limit,
            cursor: cursor.as_deref(),
        };
        let request = match &cmd {
            Apps { search, limit, .. } => Read::Apps(search.as_deref(), page(*limit)),
            App {
                app, search, limit, ..
            } => Read::App(app, search.as_deref(), page(*limit)),
            Details { name } => Read::Tool(name),
            Connections { limit, .. } => Read::Accounts(&scope.user, page(*limit)),
            _ => return Err(INVALID),
        };
        let _permit = self
            .slots
            .try_acquire()
            .map_err(|_| ("tools_busy", "Try the catalog later"))?;
        let mut reply = self
            .binding
            .as_ref()
            .ok_or(DENIED)?
            .read(request)
            .map_err(fault)?;
        self.store.lock(FAILED)?.bot(bot).map_err(fault)?;
        self.pages.stash(key, &mut reply)?;
        Ok(reply)
    }
}

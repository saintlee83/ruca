//! `ruca plugin`'s worker commands: the plugins library, printed.

pub use ruca_plugins::{Action, Kind, workspace_created};
use ruca_workspace::Store;
use serde_json::Value;
use std::io;

fn shown(json_output: bool, field: &str, result: &Value) -> io::Result<()> {
    super::print(
        json_output,
        field,
        result,
        [serde_json::to_string_pretty(result)?],
    )
}

pub fn run(store: &Store, action: Action, json_output: bool) -> io::Result<()> {
    shown(json_output, "worker", &ruca_plugins::run(store, action)?)
}

pub fn status(store: &Store, id: &str, kind: Option<Kind>, json_output: bool) -> io::Result<()> {
    shown(
        json_output,
        "plugin",
        &ruca_plugins::status(store, id, kind)?,
    )
}

pub fn refresh(
    store: &Store,
    plugin: &str,
    approval: Option<&str>,
    json_output: bool,
) -> io::Result<()> {
    shown(
        json_output,
        "plugin",
        &ruca_plugins::refresh(store, plugin, approval)?,
    )
}

pub fn owner_logs(
    store: &Store,
    plugin: &str,
    after: Option<&str>,
    clear: bool,
    json_output: bool,
) -> io::Result<()> {
    shown(
        json_output,
        "logs",
        &ruca_plugins::owner_logs(store, plugin, after, clear)?,
    )
}

pub fn manage(
    store: &Store,
    target: &str,
    kind: Option<Kind>,
    change: Option<bool>,
    approval: Option<&str>,
    json_output: bool,
) -> io::Result<()> {
    let result = ruca_plugins::manage(store, target, kind, change, approval)?;
    shown(json_output, "plugin", &result)
}

//! A remote editor can change only an owner-selected bot and peer identity.
use crate::{
    Host,
    peer_box::public_key,
    shares::{DENIED, Fault, INVALID},
};
use anyhow::{Context, Result, ensure};
use libsodium_rs::crypto_box::PublicKey;
use orca_remote::Offer;
use orca_workspace::{Environment, Store};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) struct Edit {
    bot: Uuid,
    name: String,
    peer: Environment,
}

impl Edit {
    pub(crate) fn open(store: &Store, args: &[String], own: &PublicKey) -> Result<Vec<Self>> {
        if args.is_empty() {
            return Ok(Vec::new());
        }
        ensure!(
            args.len() <= 256 && args.len().is_multiple_of(2),
            "Choose up to 128 bot and environment pairs"
        );
        let bots = orca_sessions::Store::at(store.profile_dir())?.chats()?;
        let saved = store.environments()?;
        args.chunks_exact(2)
            .map(|pair| {
                let bot = pair[0].parse()?;
                bots.bot(bot).context("Select a registered local bot")?;
                let name = &pair[1];
                let peer = saved.get(name).context("Choose a saved environment")?;
                Offer::read_environment(peer)?;
                ensure!(
                    public_key(&peer.host_key)? != *own,
                    "Select a different host"
                );
                Ok(Self {
                    bot,
                    name: name.clone(),
                    peer: peer.clone(),
                })
            })
            .collect()
    }
}

pub(crate) fn query(host: &Host, method: &str, params: Value) -> Result<Value, Fault> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Select {
        bot_id: Uuid,
        environment_id: Option<String>,
        server_key: Option<String>,
    }

    let edits = &host.server_allowance_edits;
    let list = method == "pairedServerAsks.allowances";
    if !list && edits.is_empty() || list && host.share_server_allowances.is_empty() {
        return Err(DENIED);
    }
    let p: Select = serde_json::from_value(params).map_err(|_| INVALID)?;
    let bot = p.bot_id;
    let failure = (
        "server_allowance_unavailable",
        "Could not update or read the approved server list",
    );
    let check_bot = || {
        orca_sessions::Store::at(host.store.profile_dir())
            .and_then(|s| s.chats()?.bot(bot))
            .map(|_| ())
            .map_err(|_| DENIED)
    };
    if list {
        if p.environment_id.is_some() || p.server_key.is_some() {
            return Err(INVALID);
        }
        if !host.share_server_allowances.contains(&bot) {
            return Err(DENIED);
        }
        check_bot()?;
        let saved = host.store.environments().map_err(|_| failure)?;
        return host
            .devices
            .lock()
            .unwrap()
            .allowed_servers(bot, &saved)
            .map_err(|_| failure);
    }
    let allow = method == "pairedServerAsks.allow";
    let grant = match (allow, p.environment_id.as_deref(), p.server_key.as_deref()) {
        (true, Some(name), None) => edits.iter().find(|g| g.bot == bot && g.name == name),
        (false, None, Some(key)) => edits
            .iter()
            .find(|g| g.bot == bot && g.peer.host_key == key),
        _ => return Err(INVALID),
    }
    .ok_or(DENIED)?;
    check_bot()?;
    if allow {
        let saved = host.store.environments().map_err(|_| failure)?;
        if saved.get(&grant.name) != Some(&grant.peer)
            || Offer::read_environment(&grant.peer).is_err()
        {
            return Err(DENIED);
        }
    }
    host.devices
        .lock()
        .unwrap()
        .set_allowance(
            bot,
            &grant.peer.host_key,
            allow.then_some(grant.name.as_str()),
        )
        .map_err(|_| failure)?;
    Ok(if allow {
        json!({"allowed":true})
    } else {
        json!({"removed":true})
    })
}

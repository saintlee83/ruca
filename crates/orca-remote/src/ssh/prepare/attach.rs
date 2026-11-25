//! Register a runtime already managed by the GNU/Linux account owner.
use super::{Registration, foreground};
use crate::{Offer, Query, ssh};
use anyhow::{Context, Result, ensure};
use orca_workspace::{Environment, Store};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

pub async fn attach(
    store: &Store,
    name: &str,
    address: Option<&str>,
    pairing_out: &Path,
) -> Result<Value> {
    let previous = if address.is_some() {
        store.check_new_environment(name)?;
        None
    } else {
        Some(Registration::open(store, name)?)
    };
    let ssh = address
        .or_else(|| previous.as_ref()?.binding.1.ssh.as_deref())
        .context("Choose a saved SSH login")?;
    let file = foreground::Output::open(pairing_out)?;
    let (mut program, destination) = ssh::command(ssh)?;
    program.arg("-x");
    let mut program = ssh::fixed_destination(program, &destination);
    let reader = include_str!("attach.sh");
    program.arg(format!(
        "exec /bin/sh -c '{}'",
        reader.replace('\'', "'\"'\"'")
    ));
    let response = ssh::capture(program, &[], Duration::from_secs(20))
        .await
        .context(
            "Could not read the GNU/Linux owner's private ~/.ruca-host/runtime.link over SSH",
        )?;
    let link = std::str::from_utf8(&response)?
        .lines()
        .last()
        .and_then(|line| line.strip_prefix("RUCA-SSH-ATTACH/1 "))
        .filter(|line| line.len() <= 16 * 1024)
        .context("The SSH login did not return its runtime link")?;
    let offer = Offer::read(link.as_bytes()).context("Invalid remote runtime link")?;
    let endpoint = foreground::address(&offer)?;
    ensure!(
        offer.relay.is_none() && offer.paired_device_id.is_none(),
        "Expected a direct runtime link"
    );
    if let Some(old) = &previous {
        old.check()?;
        ensure!(
            old.offer.key == offer.key && foreground::address(&old.offer)? == endpoint,
            "The running host identity or endpoint differs from the saved registration"
        );
    }
    let expected_key = offer.pinned_host_key();
    let status = ssh::inspect_via_ssh(ssh, offer, Query::Status).await?;
    ensure!(
        status["ok"] == true && status["result"]["deviceScope"] == "runtime",
        "The running host did not authenticate the access link"
    );
    if let Some(old) = &previous {
        old.check()?;
    } else {
        store.check_new_environment(name)?;
    }
    let (path, _) = file.publish(link, &expected_key, None, endpoint)?;
    let saved = if let Some(old) = previous {
        store.renew_ssh_pairing(name, &old.binding, path.clone())
    } else {
        store.add_pinned_ssh_environment(
            name,
            Environment {
                pairing_file: path.clone(),
                host_key: expected_key,
                ssh: Some(ssh.to_owned()),
            },
        )
    };
    saved.with_context(|| {
        format!(
            "Could not register the verified private access link at {}",
            path.display()
        )
    })?;
    Ok(
        json!({"environment":name,"pairingFile":path,"listen":endpoint,"runtimeId":status["result"]["runtimeId"]}),
    )
}

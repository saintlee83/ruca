use super::*;
use orca_remote::RuntimeRequest;
use orca_workspace::Environment;
use serde_json::json;

#[tokio::test]
async fn registered_targets_are_read_through_the_runtime_grant() -> Result<()> {
    let temp = tempdir()?;
    let home = temp.path();
    let runtime = home.join("runtime.link");
    let mobile = home.join("mobile.link");
    let disabled = start(home, "127.0.0.1:0", &runtime, None, false, &[])?;
    for request in [RuntimeRequest::SshTargets, RuntimeRequest::HostWslDistros] {
        assert_eq!(
            inspect(Offer::read_file(&runtime)?, request).await?["error"]["code"],
            "permission_denied"
        );
    }
    drop(disabled);
    let store = Store::new(home.to_owned());
    for (name, dest) in [
        ("Dev", Some("ssh://alice@[::1]:2202")),
        ("Local", None),
        ("Office", Some("office-alias")),
    ] {
        store.add_environment(
            name,
            Environment {
                pairing_file: runtime.clone(),
                host_key: Offer::read_file(&runtime)?.pinned_host_key(),
                ssh: dest.map(str::to_owned),
            },
        )?;
    }
    let link = home.join("granted.link");
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.arg("--share-host-targets");
    let _host = start_command(command, home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let read = |req| inspect(Offer::read_file(&link).unwrap(), req);
    assert_eq!(
        read(RuntimeRequest::SshTargets).await?["result"]["targets"],
        json!([
            {"id":"Dev","label":"Dev","host":"::1","port":2202,"username":"alice"},
            {"id":"Office","label":"Office","host":"office-alias","port":22,"username":"","configHost":"office-alias"}
        ])
    );
    assert_eq!(
        read(RuntimeRequest::SshTargetSummaries).await?["result"]["targets"],
        json!([{"id":"Dev","label":"Dev"},{"id":"Office","label":"Office"}])
    );
    store.remove_environment("Office")?;
    assert_eq!(
        read(RuntimeRequest::SshTargetSummaries).await?["result"]["targets"],
        json!([{"id":"Dev","label":"Dev"}])
    );
    let availability = read(RuntimeRequest::HostWslAvailable).await?;
    let distributions = read(RuntimeRequest::HostWslDistros).await?;
    assert!(availability["result"].is_boolean(), "{availability}");
    assert!(distributions["result"].is_array(), "{distributions}");
    #[cfg(not(windows))]
    {
        assert_eq!(availability["result"], false);
        assert_eq!(distributions["result"], json!([]));
    }
    let code = fs::read_to_string(mobile)?;
    let mut offer: Value = serde_json::from_slice(
        &URL_SAFE_NO_PAD.decode(code.trim().strip_prefix("ruca://pair?code=").unwrap())?,
    )?;
    offer["scope"] = json!("runtime");
    let mobile_as_runtime = format!(
        "ruca://pair?code={}",
        URL_SAFE_NO_PAD.encode(offer.to_string())
    );
    for req in [RuntimeRequest::SshTargets, RuntimeRequest::HostWslAvailable] {
        assert_eq!(
            inspect(Offer::read(mobile_as_runtime.as_bytes())?, req).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}

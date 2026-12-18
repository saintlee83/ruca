use super::{peer::Peer, *};
use ruca_remote::RuntimeRequest;
use serde_json::json;

#[tokio::test]
async fn limit_updates_require_a_current_edition_and_an_editable_runtime() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("home");
    let sessions = ruca_sessions::Store::at(&profile)?;
    let serve = |name: &str, flag: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        command.arg(flag);
        start_command(
            command,
            &profile,
            "127.0.0.1:0",
            &profile.join(name),
            Some(&profile.join(format!("{name}-mobile"))),
            &[],
        )
    };
    let ro = profile.join("read");
    let rw = profile.join("edit");
    let _read = serve("read", "--share-terminal-limit")?;
    let editing = serve("edit", "--edit-terminal-limit")?;
    let mut reader = Peer::open(&ro).await?;
    let mut first = Peer::open(&rw).await?;
    let mut second = Peer::open(&rw).await?;
    let read = "terminalDaemon.limit";
    let write = "terminalDaemon.setLimit";
    let policy = reader.call(read, json!({})).await?["result"].clone();
    assert_eq!(policy["editable"], false);
    assert!(policy["maxTerminals"].is_null());
    assert!(policy.get("lost").is_none());
    let new =
        |policy: &Value, n: u16| json!({"daemonNonce":policy["daemonNonce"],"maxTerminals":n});
    assert_eq!(
        reader.call(write, new(&policy, 7)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        first.call(write, new(&policy, 7)).await?["error"]["code"],
        "terminal_limit_changed"
    );
    let private = ruca_transport::offer::ParsedOffer::read_for(
        fs::File::open(profile.join("edit-mobile"))?,
        "mobile",
    )?;
    let mut mobile = Peer::authenticate(private, false).await?;
    assert_eq!(
        mobile.call(read, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    let current =
        inspect(Offer::read_file(&rw)?, RuntimeRequest::TerminalLimit).await?["result"].clone();
    assert_eq!(current["editable"], true);
    for bad in [
        new(&current, 0),
        new(&current, 4097),
        json!({"maxTerminals":1}),
        json!({"daemonNonce":current["daemonNonce"],"maxTerminals":1,"force":true}),
    ] {
        assert_eq!(
            first.call(write, bad).await?["error"]["code"],
            "invalid_params"
        );
    }
    let (a, b) = tokio::join!(
        first.call(write, new(&current, 3)),
        second.call(write, new(&current, 4))
    );
    let (a, b) = (a?, b?);
    let (good, stale) = if a["ok"] == true { (a, b) } else { (b, a) };
    assert_eq!(stale["error"]["code"], "terminal_limit_changed");
    let max = good["result"]["maxTerminals"].as_u64().unwrap() as u16;
    assert_eq!(sessions.capacity(None)?.max_terminals, Some(max));
    sessions.capacity(Some(Some(9)))?;
    sessions.capacity(Some(Some(max)))?;
    assert_eq!(
        first.call(write, new(&good["result"], 8)).await?["error"]["code"],
        "terminal_limit_changed"
    );
    let fresh = first.call(read, json!({})).await?["result"].clone();
    let changed = inspect(
        Offer::read_file(&rw)?,
        RuntimeRequest::TerminalSetLimit {
            max_terminals: 8,
            daemon_nonce: fresh["daemonNonce"].as_str().unwrap().into(),
        },
    )
    .await?;
    assert_eq!(changed["result"]["available"], 8);
    drop(editing);
    let _restart = serve("restart", "--edit-terminal-limit")?;
    let mut restarted = Peer::open(&profile.join("restart")).await?;
    assert_eq!(
        restarted.call(write, new(&changed["result"], 1)).await?["error"]["code"],
        "terminal_limit_changed"
    );
    assert_eq!(
        restarted.call(read, json!({})).await?["result"]["maxTerminals"],
        8
    );
    Ok(())
}

use super::{bots::result, peer::Peer, *};
use ruca_remote::{RuntimeRequest, settings::Change};
use serde_json::json;

#[tokio::test]
async fn picker_mutations_compare_the_reviewed_state_and_preserve_local_changes() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    fs::create_dir(&profile)?;
    let runtime = profile.join("runtime");
    let mobile = profile.join("mobile");
    let reader = profile.join("reader");
    let store = Store::new(profile.clone());
    let open = |link: &Path, phone: Option<&Path>, flag: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        command.arg(flag);
        start_command(command, &profile, "127.0.0.1:0", link, phone, &[])
    };
    let _owner = open(&runtime, Some(&mobile), "--edit-agent-preferences")?;
    let _reader = open(&reader, None, "--share-agent-preferences")?;
    let mut peer = Peer::open(&runtime).await?;
    let mut viewer = Peer::open(&reader).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let get = "settings.getAgentLaunch";
    let set = "settings.mutateAgentLaunch";
    let first = result(&mut viewer, get, json!({})).await?;
    assert_eq!(first["writable"], false);
    let stale = json!({"type":"default","agent":"claude","revision":first["revision"]});
    assert_eq!(
        viewer.call(set, stale.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        phone.call(get, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    store.update_agent_preferences(Some("codex"), &[], &[], ruca_terminal::agents::supported)?;
    assert_eq!(
        peer.call(set, stale).await?["error"]["code"],
        "settings_changed"
    );
    let now = inspect(
        Offer::read_file(&runtime)?,
        RuntimeRequest::AgentSettings(None),
    )
    .await?;
    assert_eq!(now["result"]["settings"]["defaultTuiAgent"], "codex");
    let latest = now["result"]["revision"].as_str().unwrap().to_owned();
    for bad in [
        json!({"type":"default","agent":"../shell","revision":latest}),
        json!({"type":"permissions","mode":"manual","revision":latest}),
        json!({"type":"default","agent":"claude","argv":["extra"],"revision":latest}),
        json!({"type":"availability","agent":"codex","enabled":false}),
    ] {
        assert_eq!(peer.call(set, bad).await?["ok"], false);
    }
    assert_eq!(store.agent_preferences()?.revision(), latest);
    let disabled = inspect(
        Offer::read_file(&runtime)?,
        RuntimeRequest::AgentSettings(Some(Change::Availability {
            agent: "codex".into(),
            enabled: false,
            revision: latest,
        })),
    )
    .await?;
    let next = &disabled["result"];
    assert_eq!(next["settings"]["disabledTuiAgents"], json!(["codex"]));
    assert!(next["settings"]["defaultTuiAgent"].is_null());
    assert_eq!(
        peer.call(
            set,
            json!({"type":"default","agent":"codex","revision":next["revision"]})
        )
        .await?["ok"],
        false
    );
    let blank = result(
        &mut peer,
        set,
        json!({"type":"default","agent":"blank","revision":next["revision"]}),
    )
    .await?;
    assert_eq!(blank["settings"]["defaultTuiAgent"], "blank");
    assert_eq!(
        store.agent_preferences()?.default_tui_agent.as_deref(),
        Some("blank")
    );
    Ok(())
}

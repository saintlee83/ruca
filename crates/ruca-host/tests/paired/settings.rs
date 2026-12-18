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

#[tokio::test]
async fn quick_templates_bind_to_one_registration_and_never_dispatch() -> Result<()> {
    use ruca_sessions::chat::quick::{Mutation, Template};
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let root = tmp.path().join("project");
    let other = tmp.path().join("other");
    fs::create_dir(&root)?;
    fs::create_dir(&other)?;
    let catalog = Store::new(profile.clone());
    let project = catalog.add_as(&root, ProjectKind::Folder)?;
    catalog.add_as(&other, ProjectKind::Folder)?;
    let sessions = ruca_sessions::Store::at(&profile)?;
    let chats = sessions.chats()?;
    chats.quick_commands(
        None,
        Some(Mutation::Upsert {
            command: Template::TerminalCommand {
                id: "check".into(),
                label: "Global".into(),
                command: "echo global".into(),
                append_enter: true,
            },
            revision: None,
        }),
    )?;
    let run = |runtime: &Path, phone: Option<&Path>| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.arg("--share-quick-commands")
            .arg("--edit-project-commands")
            .arg(&root);
        start_command(cmd, &profile, "127.0.0.1:0", runtime, phone, &[])
    };
    let link = profile.join("runtime");
    let phone = profile.join("mobile");
    let _host = run(&link, Some(&phone))?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(phone)?, "mobile")?,
        false,
    )
    .await?;
    let get = "settings.getTerminalQuickCommands";
    let update = "settings.updateTerminalQuickCommands";
    let scope = json!({"repo":project.runtime_id()});
    assert_eq!(
        phone.call(get, scope.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let global = result(&mut peer, get, json!({})).await?;
    assert_eq!(
        global["terminalQuickCommands"][0]["command"]["label"],
        "Global"
    );
    assert_eq!(
        result(&mut peer, get, scope.clone()).await?["terminalQuickCommands"],
        json!([])
    );
    assert_eq!(
        peer.call(get, json!({"repo":other})).await?["error"]["code"],
        "permission_denied"
    );
    let mutation = json!({"type":"upsert","command":{"action":"terminal-command","id":"check","label":"Local","command":"echo not-executed","appendEnter":true}});
    assert_eq!(
        peer.call(update, json!({"mutation":mutation})).await?["error"]["code"],
        "permission_denied"
    );
    let selected = json!({"repo":root,"mutation":mutation});
    let saved = result(&mut peer, update, selected.clone()).await?;
    let version = saved["terminalQuickCommands"][0]["revision"].clone();
    assert!(version.is_string());
    assert!(!saved.to_string().contains("global"));
    assert_eq!(
        peer.call(update, selected).await?["error"]["code"],
        "settings_changed"
    );
    let change = RuntimeRequest::Quick {
        repo: Some(project.runtime_id()),
        mutation: Some(Mutation::Upsert {
            command: Template::AgentPrompt {
                id: "check".into(),
                label: "Review".into(),
                agent: "codex".into(),
                prompt: "Review\nthis draft".into(),
                append_enter: false,
            },
            revision: Some(serde_json::from_value(version.clone())?),
        }),
    };
    let reply = inspect(Offer::read_file(&link)?, change).await?;
    assert_eq!(
        reply["result"]["terminalQuickCommands"][0]["command"]["prompt"],
        "Review\nthis draft"
    );
    assert_eq!(
        peer.call(
            update,
            json!({"repo":root,"mutation":{"type":"delete","id":"check","revision":version}})
        )
        .await?["error"]["code"],
        "settings_changed"
    );
    assert_eq!(result(&mut peer, get, json!({})).await?, global);
    assert!(sessions.list()?.is_empty());
    assert!(chats.list()?.is_empty());
    catalog.remove(&root)?;
    catalog.add_as(&root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(get, scope.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let fresh = profile.join("fresh");
    let _fresh = run(&fresh, None)?;
    let mut viewer = Peer::open(&fresh).await?;
    assert_eq!(
        result(&mut viewer, get, scope).await?["terminalQuickCommands"],
        json!([])
    );
    Ok(())
}

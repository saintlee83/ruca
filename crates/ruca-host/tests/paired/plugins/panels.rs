use super::*;
use ruca_plugins::{Action, Kind, install_folder, manage, run};
use ruca_remote::plugins::{CAPABILITY, PANELS};

const READ: &str = "plugins.readPanelEntry";
const KEY: &str = "sample.tools";
const ID: &str = "review";
const MODULE: &str = r#"import { h, Stack, Text, Badge } from 'orca';
export default function Panel() {
    return h(Stack, null, h(Text, null, "Review this build"), h(Badge, {tone:"success"}, "Ready"));
}"#;

fn setup(package: &Path, store: &Store) -> Result<String> {
    fs::create_dir_all(package)?;
    let worker = json!({
        "manifestVersion":2,"execution":"trusted-worker","pluginApi":1,
        "publisher":"sample","id":"tools","name":"Private worker","version":"1","main":"main.js",
        "capabilities":[{"kind":"settings:own"},{"kind":"storage:own"},{"kind":"workspace:read"}],
        "contributes":{
            "settings":[{"key":"private","title":"Private setting","type":"string","secret":true}],
            "commands":[{"id":"unshared","title":"Private command"}],
            "panels":[
                {"id":ID,"title":"Build status","entry":"entry.js","ui":"components","icon":"check"},
                {"id":"other","title":"Private panel","entry":"other.js","ui":"components"},
                {"id":"dynamic","title":"Action","entry":"dynamic.js","ui":"components"},
                {"id":"web","title":"Web","entry":"page.html","ui":"html"}
            ]
        }
    });
    fs::write(package.join("orca-plugin.json"), worker.to_string())?;
    fs::write(
        package.join("main.js"),
        "throw Error('Private worker must never run'); export default () => {}",
    )?;
    fs::write(package.join("entry.js"), MODULE)?;
    fs::write(
        package.join("other.js"),
        MODULE.replace("Ready", "Private body"),
    )?;
    fs::write(
        package.join("dynamic.js"),
        format!("fetch('private');{MODULE}"),
    )?;
    fs::write(package.join("page.html"), "<script>doNotRun()</script>")?;
    let installed = install_folder(store, package)?;
    Ok(installed["snapshotId"].as_str().unwrap().to_owned())
}

fn enable(store: &Store, sha: &str) -> Result<()> {
    manage(store, KEY, Some(Kind::Worker), Some(true), Some(sha))?;
    Ok(())
}

fn shared(
    profile: &Path,
    link: &Path,
    phone: Option<&Path>,
    sha: &str,
    panel: &str,
) -> Result<Host> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.args(["--share-plugin-panel", KEY, sha, panel]);
    start_command(cmd, profile, "127.0.0.1:0", link, phone, &[])
}

#[tokio::test]
async fn a_panel_grant_has_no_inspection_execution_or_sibling_panel_rights() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let package = tmp.path().join("local-source");
    let store = Store::new(profile.clone());
    let sha = setup(&package, &store)?;
    let local = run(
        &store,
        Action::Panel {
            plugin: KEY.into(),
            panel_id: ID.into(),
        },
    )?;
    assert_eq!(
        local,
        json!({"panelId":ID,"title":"Build status","content":{"type":"Stack","children":[
            {"type":"Text","text":"Review this build"},{"type":"Badge","tone":"success","text":"Ready"}
        ]}})
    );
    assert!(shared(&profile, &profile.join("disabled"), None, &sha, ID).is_err());
    assert_eq!(
        ruca_plugins::status(&store, KEY, Some(Kind::Worker))?["enabled"],
        false
    );
    enable(&store, &sha)?;
    for (i, (fingerprint, panel)) in [
        ("wrong", ID),
        (sha.as_str(), "unknown"),
        (sha.as_str(), "dynamic"),
        (sha.as_str(), "web"),
    ]
    .into_iter()
    .enumerate()
    {
        assert!(
            shared(
                &profile,
                &profile.join(format!("bad-{i}")),
                None,
                fingerprint,
                panel
            )
            .is_err()
        );
    }
    let link = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _host = shared(&profile, &link, Some(&mobile), &sha, ID)?;
    let metadata = profile.join("metadata");
    let _other = start(
        &profile,
        "127.0.0.1:0",
        &metadata,
        None,
        false,
        &[("--share-plugin", Path::new(KEY))],
    )?;
    let mut peer = Peer::open(&link).await?;
    let mut viewer = Peer::open(&metadata).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    for (who, panels, workers) in [
        (&mut peer, true, false),
        (&mut viewer, false, true),
        (&mut phone, false, false),
    ] {
        let status = result(who, "status.get", json!({})).await?;
        let caps = status["capabilities"].as_array().unwrap();
        assert_eq!(caps.contains(&json!(PANELS)), panels);
        assert_eq!(caps.contains(&json!(CAPABILITY)), workers);
    }
    let body = json!({"pluginKey":KEY,"panelId":ID});
    for who in [&mut phone, &mut viewer] {
        assert_eq!(
            who.call(READ, body.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    let db = rusqlite::Connection::open(profile.join("plugin-workers.sqlite3"))?;
    db.execute(
        "UPDATE workers SET state='{\"private\":\"Hidden state\"}'",
        [],
    )?;
    db.execute("INSERT INTO worker_settings(worker_id,overrides) VALUES(?,'{\"private\":\"Hidden setting\"}')",[KEY])?;
    fs::write(
        package.join("entry.js"),
        "throw Error('Original source replaced')",
    )?;
    let request = RuntimeRequest::Plugin(Box::new(Plugin::Panel {
        plugin_key: KEY.into(),
        panel_id: ID.into(),
    }));
    let selected = inspect(Offer::read_file(&link)?, request).await?;
    assert_eq!(selected["result"], local, "{selected}");
    assert_eq!(result(&mut peer, READ, body.clone()).await?, local);
    for (method, params) in [
        (READ, json!({"pluginKey":KEY,"panelId":"other"})),
        (READ, json!({"pluginKey":KEY,"panelId":"../entry.js"})),
        (READ, json!({"pluginKey":"other","panelId":ID})),
        ("plugins.list", json!({})),
        ("plugins.devInspect", json!({"pluginKey":KEY})),
        ("plugins.getLogs", json!({"pluginKey":KEY})),
        (
            "plugins.setEnabled",
            json!({"pluginKey":KEY,"enabled":false,"approvalFingerprint":sha}),
        ),
        (
            "plugins.invokeCommand",
            json!({"pluginKey":KEY,"command":"unshared","requestId":Uuid::new_v4()}),
        ),
    ] {
        let refused = peer.call(method, params).await?;
        assert_eq!(refused["error"]["code"], "permission_denied", "{method}");
        assert!(!refused.to_string().contains("Private"));
    }
    for key in ["path", "entry", "source", "sessionToken", "command", "html"] {
        let mut params = body.clone();
        params[key] = json!("do not use");
        assert_eq!(
            peer.call(READ, params).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(
        peer.call(READ, json!([KEY, ID])).await?["error"]["code"],
        "invalid_params"
    );
    let count: i64 = db.query_row("SELECT count(*) FROM worker_logs", [], |r| r.get(0))?;
    assert_eq!(count, 0);
    let state: String =
        db.query_row("SELECT state FROM workers WHERE id=?", [KEY], |r| r.get(0))?;
    assert!(state.contains("Hidden state"));
    store.set_plugin_system_enabled(false)?;
    assert_eq!(
        peer.call(READ, body.clone()).await?["error"]["code"],
        "permission_denied"
    );
    store.set_plugin_system_enabled(true)?;
    manage(&store, KEY, Some(Kind::Worker), Some(false), None)?;
    assert_eq!(
        peer.call(READ, body).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[tokio::test]
async fn a_changed_reverted_or_reinstalled_panel_needs_a_new_grant() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let package = tmp.path().join("package");
    let store = Store::new(profile.clone());
    let sha = setup(&package, &store)?;
    enable(&store, &sha)?;
    let link = profile.join("before");
    let _host = shared(&profile, &link, None, &sha, ID)?;
    let mut peer = Peer::open(&link).await?;
    let body = json!({"pluginKey":KEY,"panelId":ID});
    let reviewed = result(&mut peer, READ, body.clone()).await?;
    fs::write(package.join("entry.js"), MODULE.replace("Ready", "Changed"))?;
    let changed = install_folder(&store, &package)?;
    let next = changed["snapshotId"].as_str().unwrap();
    assert_ne!(next, sha);
    enable(&store, next)?;
    assert_eq!(
        peer.call(READ, body.clone()).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(setup(&package, &store)?, sha);
    enable(&store, &sha)?;
    assert_eq!(
        peer.call(READ, body.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let link = profile.join("after");
    let _new = shared(&profile, &link, None, &sha, ID)?;
    let mut reader = Peer::open(&link).await?;
    assert_eq!(result(&mut reader, READ, body.clone()).await?, reviewed);
    for _ in 0..2 {
        ruca_plugins::remove(&store, KEY)?;
        assert_eq!(setup(&package, &store)?, sha);
        enable(&store, &sha)?;
        assert_eq!(
            reader.call(READ, body.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}

use super::{bots::result, peer::Peer, *};
use ruca_remote::{RuntimeRequest, plugins::Command as Plugin};
use serde_json::json;
use uuid::Uuid;

fn fixture(dir: &Path, catalog: bool) -> Result<()> {
    fs::create_dir_all(dir)?;
    let mut capabilities = vec![json!({"kind":"storage:own"})];
    if catalog {
        capabilities.push(json!({"kind":"workspace:read"}));
    }
    let doc = json!({"manifestVersion":2,"execution":"trusted-worker","pluginApi":1,
        "id":"counter","name":"Counter","version":"1.0","main":"main.mjs","capabilities":capabilities,
        "localOnly":"NOT_VISIBLE",
        "contributes":{"commands":[{"id":"increment","title":"Count"},{"id":"fail","title":"Fail"},{"id":"unshared","title":"Other"}],
            "events":[{"on":"note.added"}]}});
    fs::write(dir.join("orca-plugin.json"), doc.to_string())?;
    fs::write(
        dir.join("main.mjs"),
        r#"
      export default function activate(orca) {
        orca.events.on('note.added',async data => {await orca.storage.set('value',data);});
        orca.commands.register('increment',async data=>{
          const n=(await orca.storage.get("value")||0)+1;
          await orca.storage.set("value",n);
          orca.log(data);
          return n;
        });
        orca.commands.register('fail',async data=>{await orca.storage.set("value",500);throw Error(data);});
        orca.commands.register('unshared',()=>42);
      }
    "#,
    )?;
    Ok(())
}
#[tokio::test]
async fn worker_actions_have_independent_grants_atomic_receipts_and_redacted_logs() -> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let package = tmp.path().join("plugin");
    let store = Store::new(profile.clone());
    fixture(&package, false)?;
    let installed = ruca_plugins::install_folder(&store, &package)?;
    let sha = installed["snapshotId"].as_str().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command.args([
        "--manage-plugin",
        "counter",
        sha,
        "--allow-plugin-command",
        "counter",
        sha,
        "increment",
        "--allow-plugin-command",
        "counter",
        sha,
        "fail",
        "--allow-plugin-event",
        "counter",
        sha,
        "note.added",
        "--share-plugin-logs",
        "counter",
        "--control-plugin-system",
    ]);
    let runtime = profile.join("runtime");
    let mobile = profile.join("mobile");
    let _owner = start_command(
        command,
        &profile,
        "127.0.0.1:0",
        &runtime,
        Some(&mobile),
        &[],
    )?;
    let readonly = profile.join("readonly");
    let _reader = start(
        &profile,
        "127.0.0.1:0",
        &readonly,
        None,
        false,
        &[("--share-plugin", Path::new("counter"))],
    )?;
    let mut peer = Peer::open(&runtime).await?;
    let mut viewer = Peer::open(&readonly).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(mobile)?, "mobile")?,
        false,
    )
    .await?;
    let list = "plugins.list";
    let execute = "plugins.invokeCommand";
    let logs = "plugins.getLogs";
    let row = json!({"pluginKey":"counter"});
    let entries = result(&mut viewer, list, json!({})).await?;
    assert_eq!(entries["plugins"][0]["enabled"], false);
    let detail = result(&mut viewer, "plugins.devInspect", row.clone()).await?;
    assert_eq!(detail["approvalFingerprint"], sha);
    assert!(
        !detail.to_string().contains("NOT_VISIBLE") && !detail.to_string().contains("main.mjs")
    );
    assert_eq!(
        phone.call(list, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        viewer.call(logs, row.clone()).await?["error"]["code"],
        "permission_denied"
    );
    let request = |name: &str| json!({"pluginKey":"counter","command":name,"requestId":Uuid::new_v4(),"args":"PRIVATE BODY"});
    let first = request("increment");
    for untrusted in [&mut viewer, &mut phone, &mut peer] {
        assert_eq!(
            untrusted.call(execute, first.clone()).await?["error"]["code"],
            "permission_denied"
        );
    }
    let consent = "plugins.consent";
    assert_eq!(
        peer.call(
            consent,
            json!({"pluginKey":"counter","decision":"enable","approvalFingerprint":"old"})
        )
        .await?["ok"],
        false
    );
    result(
        &mut peer,
        consent,
        json!({"pluginKey":"counter","decision":"enable","approvalFingerprint":sha}),
    )
    .await?;
    assert_eq!(
        peer.call(execute, request("unshared")).await?["error"]["code"],
        "permission_denied"
    );
    let once = result(&mut peer, execute, first.clone()).await?;
    assert_eq!(once["value"], 1, "{once}");
    assert!(!once.to_string().contains("PRIVATE"));
    assert_eq!(
        result(&mut peer, execute, first.clone()).await?["replayed"],
        true
    );
    let mut other = first.clone();
    other["args"] = json!("changed");
    assert_eq!(
        peer.call(execute, other).await?["error"]["code"],
        "plugin_conflict"
    );
    let failed = peer.call(execute, request("fail")).await?;
    assert_eq!(failed["ok"], false);
    assert!(!failed.to_string().contains("PRIVATE"));
    assert_eq!(
        result(&mut peer, execute, request("increment")).await?["value"],
        2
    );
    let event = RuntimeRequest::Plugin(Box::new(Plugin::Emit {
        plugin_key: "counter".into(),
        event: "note.added".into(),
        request_id: Uuid::new_v4(),
        payload: json!(8),
    }));
    assert_eq!(
        inspect(Offer::read_file(&runtime)?, event).await?["result"]["completed"],
        true
    );
    assert_eq!(
        result(&mut peer, execute, request("increment")).await?["value"],
        9
    );
    let report = result(&mut peer, logs, row.clone()).await?;
    assert!(!report.to_string().contains("PRIVATE"));
    assert_eq!(report["lines"].as_array().unwrap().len(), 5);
    assert_eq!(
        result(
            &mut peer,
            logs,
            json!({"pluginKey":"counter","after":report["cursor"]})
        )
        .await?["lines"],
        json!([])
    );
    assert_eq!(
        peer.call(
            "plugins.uninstall",
            json!({"pluginKey":"counter","approvalFingerprint":sha})
        )
        .await?["ok"],
        false
    );
    let disable = json!({"expected":true,"enabled":false});
    result(&mut peer, "plugins.setSystemEnabled", disable.clone()).await?;
    assert_eq!(
        peer.call("plugins.setSystemEnabled", disable).await?["error"]["code"],
        "plugin_conflict"
    );
    assert_eq!(
        peer.call(execute, request("increment")).await?["error"]["code"],
        "permission_denied"
    );
    store.set_plugin_system_enabled(true)?;
    // Same key and identical code still represent a different installation.
    ruca_plugins::remove(&store, "counter")?;
    ruca_plugins::install_folder(&store, &package)?;
    assert_eq!(
        result(&mut peer, list, json!({})).await?["plugins"],
        json!([])
    );
    assert_eq!(
        peer.call(execute, request("increment")).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[test]
fn workspace_catalog_read_requires_a_separate_approval_and_code_changes_retire_grants() -> Result<()>
{
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    let package = tmp.path().join("fixture");
    let store = Store::new(profile);
    fixture(&package, true)?;
    let result = ruca_plugins::install_folder(&store, &package)?;
    let sha = result["snapshotId"].as_str().unwrap();
    let worker = ruca_plugins::paired::Worker::capture(&store, "counter")?;
    worker.set_enabled(&store, true, sha)?;
    let call = || ruca_plugins::paired::Call {
        event: false,
        name: "increment",
        payload: json!(null),
        request_id: "attempt",
        allow_catalog: false,
    };
    assert!(worker.invoke(&store, call()).is_err());
    fs::write(
        package.join("main.mjs"),
        "export default function activate(){}",
    )?;
    let new = ruca_plugins::install_folder(&store, &package)?;
    assert_ne!(new["snapshotId"], sha);
    assert!(worker.inspect(&store).is_err());
    assert!(worker.set_enabled(&store, true, sha).is_err());
    assert!(worker.uninstall(&store, sha).is_err());
    assert_eq!(ruca_plugins::installed(&store)?, vec!["counter".to_owned()]);
    Ok(())
}

#[tokio::test]
async fn candidate_install_and_update_recheck_the_source_and_never_authorize_execution()
-> Result<()> {
    let tmp = tempdir()?;
    let profile = tmp.path().join("profile");
    fs::create_dir(&profile)?;
    let package = tmp.path().join("source");
    let store = Store::new(profile.clone());
    fixture(&package, false)?;
    let source = package.join("main.mjs");
    let checked = fs::read(&source)?;
    let hash = || -> Result<String> {
        let info = ruca_plugins::manage(
            &store,
            package.to_str().unwrap(),
            Some(ruca_plugins::Kind::Worker),
            None,
            None,
        )?;
        Ok(info["approvalFingerprint"].as_str().unwrap().into())
    };
    let old = hash()?;
    let runtime = profile.join("install");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.arg("--install-plugin-source").arg(&package).arg(&old);
    let _host = start_command(cmd, &profile, "127.0.0.1:0", &runtime, None, &[])?;
    let mut cli = Peer::open(&runtime).await?;
    let summary = result(&mut cli, "plugins.list", json!({})).await?;
    assert_eq!(summary["sources"][0]["approvalFingerprint"], old);
    assert!(!summary.to_string().contains("main.mjs"));
    let action = json!({"pluginKey":"counter","approvalFingerprint":old});
    fs::write(&source, "export default function activate(){}")?;
    assert_eq!(
        cli.call("plugins.install", action.clone()).await?["ok"],
        false
    );
    assert!(ruca_plugins::installed(&store)?.is_empty());
    fs::write(&source, &checked)?;
    let mut forged = action.clone();
    forged["source"] = json!(tmp.path());
    assert_eq!(
        cli.call("plugins.install", forged).await?["error"]["code"],
        "invalid_params"
    );
    assert_eq!(
        result(&mut cli, "plugins.refresh", json!({"pluginKey":"counter"})).await?["update"],
        false
    );
    let receipt = result(&mut cli, "plugins.install", action.clone()).await?;
    assert_eq!(receipt["enabled"], false);
    assert_eq!(receipt["snapshotId"], old);
    assert_eq!(
        cli.call("plugins.install", action.clone()).await?["ok"],
        false
    );
    assert_eq!(
        result(&mut cli, "plugins.list", json!({})).await?["sources"],
        json!([])
    );
    let approved = ruca_plugins::paired::Worker::capture(&store, "counter")?;
    approved.set_enabled(&store, true, &old)?;
    let update = profile.join("update");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    fs::write(&source, "export default function activate(){}")?;
    let new = hash()?;
    cmd.args(["--update-plugin-source", "counter", &old, &new]);
    let _updater = start_command(cmd, &profile, "127.0.0.1:0", &update, None, &[])?;
    let mut updater = Peer::open(&update).await?;
    let request = json!({"pluginKey":"counter","approvalFingerprint":new});
    assert_eq!(
        updater.call("plugins.install", request.clone()).await?["ok"],
        false
    );
    assert_eq!(
        updater.call("plugins.update", action.clone()).await?["ok"],
        false
    );
    let result = result(&mut updater, "plugins.update", request).await?;
    assert_eq!(result["enabled"], false);
    assert!(approved.inspect(&store).is_err());
    let installed = ruca_plugins::paired::Worker::capture(&store, "counter")?;
    assert_eq!(installed.fingerprint(), new);
    assert_eq!(installed.inspect(&store)?["enabled"], false);
    installed.uninstall(&store, &new)?;
    fs::write(&source, &checked)?;
    assert_eq!(cli.call("plugins.install", action).await?["ok"], false);
    assert!(ruca_plugins::installed(&store)?.is_empty());
    Ok(())
}

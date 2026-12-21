use super::{peer::Peer, *};
use ruca_remote::{RuntimeRequest, mcp_servers::Command as QueryMcp};
use serde_json::{Value, json};
use std::path::PathBuf;

const LIST: &str = "mcpServers.list";
const DETAIL: &str = "mcpServers.details";
const CHECK: &str = "ruca.mcpServers.configProblems";
const PASTE: &str = "mcpServers.previewPaste";

struct Fixture {
    _tmp: tempfile::TempDir,
    store: Store,
    root: PathBuf,
    home: PathBuf,
    link: PathBuf,
    mobile: PathBuf,
}
impl Fixture {
    fn new() -> Result<Self> {
        let tmp = tempdir()?;
        let home = tmp.path().join("profile");
        let root = tmp.path().join("approved");
        fs::create_dir(&root)?;
        let store = Store::new(home.clone());
        store.add_as(&root, ProjectKind::Folder)?;
        Ok(Self {
            _tmp: tmp,
            root,
            store,
            link: home.join("runtime"),
            mobile: home.join("mobile"),
            home,
        })
    }
    fn start(&self, user: bool, preview: bool) -> Result<Host> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
        cmd.env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.home.join("empty"))
            .arg("--share-mcp-servers")
            .arg(&self.root);
        if user {
            cmd.arg("--share-user-mcp-servers");
        }
        if preview {
            cmd.arg("--allow-mcp-paste-preview");
        }
        start_command(
            cmd,
            &self.home,
            "127.0.0.1:0",
            &self.link,
            Some(&self.mobile),
            &[],
        )
    }
    fn config(&self) -> PathBuf {
        self.root.join(".mcp.json")
    }
    fn list_file(&self) -> PathBuf {
        self.home.join("mcp-servers/.orca/bot-tools.json")
    }
    fn check_redacted(&self, v: &Value) {
        let text = v.to_string();
        for hidden in [
            "fixture-secret",
            "private.invalid",
            "PRIVATE_KEY",
            "Authorization",
            "credential",
            "raw-id-12345",
            "unshared-child",
            "outside-root",
            self.root.to_str().unwrap(),
            self.home.to_str().unwrap(),
        ] {
            assert!(
                !text.contains(hidden),
                "unexpected private data in MCP response"
            );
        }
    }
    async fn inspect(&self, cmd: QueryMcp) -> Result<Value> {
        let reply = inspect(
            Offer::read_file(&self.link)?,
            RuntimeRequest::McpServers(cmd),
        )
        .await?;
        self.check_redacted(&reply);
        Ok(reply)
    }
}

#[tokio::test]
async fn mcp_servers_inventory_is_scoped_redacted_and_never_launches_commands() -> Result<()> {
    let f = Fixture::new()?;
    let marker = f.root.join("must-not-run");
    let user = f.list_file();
    fs::create_dir_all(user.parent().unwrap())?;
    fs::write(&user,json!({"servers":[{"name":"catalog","id":"raw-id-12345","url":"https://private.invalid/fixture-secret",
        "credential":"fixture-secret","agentsOff":["codex"],"workspaces":{"on":["outside-root"],"off":[],"later":false}}],
        "agentFiles":{"cursor":true}}).to_string())?;
    let config=json!({"mcpServers":{
        "local":{"command":"touch","args":[marker,"fixture-secret"],"env":{"PRIVATE_KEY":"fixture-secret"}},
        "service":{"type":"http","url":"https://private.invalid/?key=fixture-secret","headers":{"Authorization":"fixture-secret"}}
    }}).to_string();
    fs::write(f.config(), &config)?;
    let nested = f.root.join("nested");
    fs::create_dir(&nested)?;
    f.store.add_as(&nested, ProjectKind::Folder)?;
    fs::write(
        nested.join(".mcp.json"),
        r#"{"mcpServers":{"unshared-child":{"command":"x"}}}"#,
    )?;
    let _host = f.start(true, true)?;
    let list = f.inspect(QueryMcp::List).await?;
    let rows = list["result"]["servers"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["scope"], "user");
    assert_eq!(rows[0]["agentsOff"], json!(["codex"]));
    assert_eq!(rows[1]["name"], "local");
    assert_eq!(rows[2]["name"], "service");
    assert_eq!(list["result"]["agentFiles"]["cursor"], true);
    assert_eq!(list["result"]["complete"], true);
    for row in rows {
        let id = row["id"].as_str().unwrap().to_owned();
        let details = f.inspect(QueryMcp::Details { id }).await?;
        assert_eq!(&details["result"]["server"], row);
        assert_eq!(details["result"]["readOnly"], true);
        assert_eq!(details["result"]["version"].as_str().unwrap().len(), 64);
    }
    let preview = f
        .inspect(QueryMcp::PreviewPaste {
            source: config.clone(),
        })
        .await?;
    assert_eq!(preview["result"]["servers"][0]["name"], "local-2");
    assert_eq!(preview["result"]["servers"][1]["name"], "service-2");
    assert_eq!(f.inspect(QueryMcp::List).await?["result"], list["result"]);
    assert!(!marker.exists());
    assert_eq!(fs::read_to_string(f.config())?, config);
    let mut peer = Peer::open(&f.link).await?;
    for (method, p) in [
        (LIST, json!({"path":nested})),
        (DETAIL, json!({"id":rows[0]["id"],"env":true})),
        (CHECK, json!({"agent":"claude"})),
        (PASTE, json!({"source":"x","name":"extra"})),
    ] {
        assert_eq!(
            peer.call(method, p).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(
        peer.call(DETAIL, json!({"id":"raw-id-12345"})).await?["error"]["code"],
        "mcp_server_gone"
    );
    let ticket =
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&f.mobile)?, "mobile")?;
    let mut mobile = Peer::authenticate(ticket, false).await?;
    for method in [LIST, DETAIL, CHECK, PASTE] {
        assert_eq!(
            mobile.call(method, json!({})).await?["error"]["code"],
            "permission_denied"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mcp_servers_configuration_errors_are_local_and_do_not_infer_live_health() -> Result<()> {
    let f = Fixture::new()?;
    fs::write(
        f.config(),
        r#"{"mcpServers":{"safe":{"command":"example"},"secret":{"url":"https://owner:fixture-secret@private.invalid/"},"broken":{"command":"x","url":"https://private.invalid/"}}}"#,
    )?;
    let _host = f.start(false, true)?;
    let list = f.inspect(QueryMcp::List).await?;
    assert_eq!(list["result"]["complete"], false);
    assert_eq!(list["result"]["servers"].as_array().unwrap().len(), 1);
    let issues = f.inspect(QueryMcp::ConfigProblems).await?;
    assert_eq!(issues["result"]["runtimeChecked"], false);
    assert_eq!(issues["result"]["problems"].as_array().unwrap().len(), 2);
    let mut peer = Peer::open(&f.link).await?;
    assert_eq!(
        peer.call(PASTE, json!({"source":"example"})).await?["error"]["code"],
        "mcp_inventory_incomplete"
    );
    Ok(())
}

#[tokio::test]
async fn mcp_servers_preview_and_user_metadata_require_separate_grants_and_registration()
-> Result<()> {
    let f = Fixture::new()?;
    fs::create_dir_all(f.list_file().parent().unwrap())?;
    fs::write(
        f.list_file(),
        r#"{"servers":[{"name":"private","command":"tool","args":[]}]}"#,
    )?;
    let _host = f.start(false, false)?;
    let mut peer = Peer::open(&f.link).await?;
    assert_eq!(
        peer.call(LIST, json!({})).await?["result"]["servers"],
        json!([])
    );
    assert!(!f.config().exists());
    assert_eq!(
        peer.call(PASTE, json!({"source":"example"})).await?["error"]["code"],
        "permission_denied"
    );
    f.store.remove(&f.root)?;
    f.store.add_as(&f.root, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(LIST, json!({})).await?["error"]["code"],
        "permission_denied"
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn mcp_servers_refuse_replaced_sources_links_and_hardlinks() -> Result<()> {
    use std::os::unix::fs::symlink;
    for change in ["replace", "symlink", "hardlink", "edit", "profile"] {
        let f = Fixture::new()?;
        let content = r#"{"mcpServers":{"original":{"command":"tool"}}}"#;
        fs::write(f.config(), content)?;
        fs::create_dir_all(f.list_file().parent().unwrap())?;
        fs::write(f.list_file(), r#"{"servers":[]}"#)?;
        let _host = f.start(true, true)?;
        let mut peer = Peer::open(&f.link).await?;
        let id = peer.call(LIST, json!({})).await?["result"]["servers"][0]["id"].clone();
        assert!(id.is_string());
        let old = f.root.join("old");
        match change {
            "replace" => {
                fs::rename(f.config(), &old)?;
                fs::write(f.config(), content)?;
            }
            "symlink" => {
                fs::rename(f.config(), &old)?;
                symlink(&old, f.config())?;
            }
            "hardlink" => fs::hard_link(f.config(), &old)?,
            "edit" => fs::write(f.config(), content.replace("original", "modified"))?,
            _ => {
                let dir = f.home.join("mcp-servers/.orca");
                let other = f.home.join("moved");
                fs::rename(&dir, &other)?;
                symlink(&other, &dir)?;
            }
        }
        for (method, p) in [
            (LIST, json!({})),
            (DETAIL, json!({"id":id})),
            (CHECK, json!({})),
            (PASTE, json!({"source":"example"})),
        ] {
            assert_eq!(
                peer.call(method, p).await?["error"]["code"],
                "permission_denied",
                "{change}"
            );
        }
    }
    Ok(())
}

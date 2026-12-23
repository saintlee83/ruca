use super::*;
use ruca_remote::{
    RuntimeRequest,
    preflight::{Agent, AgentModels, CAPABILITY},
};
use ruca_sessions::chat::{CLAUDE_MODELS, GEMINI_MODELS, codex};
use std::{os::unix::fs::PermissionsExt, path::PathBuf};

const MODELS: &str = "preflight.agentModels";

fn binary(dir: &Path, name: &str) -> Result<PathBuf> {
    let file = dir.join(name);
    fs::write(
        &file,
        "#!/bin/sh\necho invoked > \"$PREFLIGHT_FIXTURE_MARK\"\nexit 7\n",
    )?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o700))?;
    Ok(file)
}

fn host(bin: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    command
        .env("PATH", bin)
        .env("HOME", bin)
        .env("PREFLIGHT_FIXTURE_MARK", bin.join("ran"))
        .env("CODEX_HOME", bin.join("never-open-codex-home"))
        .env("CLAUDE_CONFIG_DIR", bin.join("never-open-claude-home"))
        .env("RUCA_OMP_FRESH_CONFIG", bin.join("never-open-omp-config"));
    command
}

fn models(id: &str, agent: Agent) -> RuntimeRequest {
    RuntimeRequest::AgentModels(AgentModels {
        agent,
        worktree_id: id.into(),
        worktree_host_id: "local".into(),
    })
}

fn request(id: &str, agent: &str) -> Value {
    json!({"worktreeId":id,"agent":agent,"worktreeHostId":"local"})
}

#[tokio::test]
async fn agent_models_require_both_grants_and_the_original_registration() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let bin = tmp.path().join("bin");
    let work = tmp.path().join("workspace");
    let other = tmp.path().join("other");
    let catalog = Store::new(home.clone());
    fs::create_dir(&bin)?;
    for path in [&work, &other] {
        fs::create_dir(path)?;
        catalog.add_as(path, ProjectKind::Folder)?;
    }
    let folder = |dir: &Path| -> Result<String> {
        Ok(format!(
            "folder:{}",
            catalog.folder_registration(dir)?.folder_workspace_id
        ))
    };
    let id = folder(&work)?;
    let foreign = folder(&other)?;
    binary(&bin, "codex")?;
    for (name, flag, shared) in [("host-only", true, false), ("workspace-only", false, true)] {
        let mut command = host(&bin);
        if flag {
            command.arg("--share-host-diagnostics");
        }
        if shared {
            command.arg("--diagnose-workspace").arg(&work);
        }
        let link = home.join(name);
        let _host = start_command(command, &home, "127.0.0.1:0", &link, None, &[])?;
        let mut peer = Peer::open(&link).await?;
        assert_eq!(
            peer.call(MODELS, request(&id, "codex")).await?["error"]["code"],
            "permission_denied"
        );
        assert!(
            inspect(Offer::read_file(&link)?, models(&id, Agent::Codex))
                .await
                .is_err()
        );
    }

    let link = home.join("runtime");
    let mobile = home.join("phone");
    let mut command = host(&bin);
    command
        .arg("--share-host-diagnostics")
        .arg("--diagnose-workspace")
        .arg(&work);
    let _host = start_command(command, &home, "127.0.0.1:0", &link, Some(&mobile), &[])?;
    let mut peer = Peer::open(&link).await?;
    let mut phone = Peer::authenticate(
        ruca_transport::offer::ParsedOffer::read_for(fs::File::open(&mobile)?, "mobile")?,
        false,
    )
    .await?;
    assert_eq!(
        phone.call(MODELS, request(&id, "codex")).await?["error"]["code"],
        "permission_denied"
    );
    assert!(
        !phone
            .call("status.get", json!({}))
            .await?
            .to_string()
            .contains(CAPABILITY)
    );
    assert!(
        peer.call("status.get", json!({}))
            .await?
            .to_string()
            .contains(CAPABILITY)
    );
    let project = catalog.get(&work)?;
    let tree = format!("{}::{}", project.runtime_id(), project.path.display());
    let granted = peer.call(MODELS, request(&id, "codex")).await?;
    assert_eq!(granted["ok"], true, "{granted}");
    for representation in [tree.clone(), format!("worktree:{tree}")] {
        assert_eq!(
            peer.call(MODELS, request(&representation, "codex")).await?["result"],
            granted["result"]
        );
    }
    for (params, code) in [
        (request(&foreign, "codex"), "permission_denied"),
        (
            request(work.to_str().unwrap(), "codex"),
            "permission_denied",
        ),
        (
            request("global-floating-terminal", "codex"),
            "invalid_params",
        ),
        (request(&id, "unknown"), "invalid_params"),
        (json!({"agent":"codex","worktreeId":id}), "invalid_params"),
        (
            json!({"agent":"codex","worktreeHostId":"local"}),
            "invalid_params",
        ),
        (
            json!({"agent":"codex","worktreeId":id,"worktreeHostId":"ssh:unrelated"}),
            "worktree_execution_host_unresolved",
        ),
        (
            json!({"agent":"codex","worktreeId":id,"worktreeHostId":"runtime:unrelated"}),
            "worktree_execution_host_unresolved",
        ),
        (
            json!({"agent":"codex","worktreeId":id,"worktreeHostId":"local","account":"other"}),
            "invalid_params",
        ),
        (
            json!({"agent":"codex","worktreeId":id,"worktreeHostId":"local","repoId":project.runtime_id()}),
            "invalid_params",
        ),
    ] {
        assert_eq!(
            peer.call(MODELS, params.clone()).await?["error"]["code"],
            code,
            "{params}"
        );
    }
    let old = tmp.path().join("old");
    fs::rename(&work, &old)?;
    fs::create_dir(&work)?;
    assert_eq!(
        peer.call(MODELS, request(&id, "codex")).await?["error"]["code"],
        "permission_denied"
    );
    fs::remove_dir(&work)?;
    fs::rename(&old, &work)?;
    catalog.remove(&work)?;
    catalog.add_as(&work, ProjectKind::Folder)?;
    assert_eq!(
        peer.call(MODELS, request(&tree, "codex")).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!bin.join("ran").exists());
    Ok(())
}

#[tokio::test]
async fn model_catalog_follows_current_installation_and_picker_without_account_or_shell_probes()
-> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let bin = tmp.path().join("bin");
    let work = tmp.path().join("workspace");
    fs::create_dir(&bin)?;
    fs::create_dir(&work)?;
    let store = Store::new(home.clone());
    store.add_as(&work, ProjectKind::Folder)?;
    let id = format!(
        "folder:{}",
        store.folder_registration(&work)?.folder_workspace_id
    );
    let codex_cli = binary(&bin, "codex")?;
    let shell = binary(&bin, "bash")?;
    let mut command = host(&bin);
    command
        .arg("--share-host-diagnostics")
        .arg("--diagnose-workspace")
        .arg(&work)
        .arg("--agent-login-shell")
        .arg(&shell);
    let link = home.join("runtime");
    let _host = start_command(command, &home, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let snapshot = fs::read(home.join("projects.json"))?;
    let chat_db = home.join("sessions/chats.sqlite3");
    let existing = chat_db.exists();
    let result = inspect(Offer::read_file(&link)?, models(&id, Agent::Codex)).await?;
    let info = &result["result"];
    assert_eq!(info["origin"], "unknown", "{result}");
    assert_eq!(info["source"], "built-in");
    assert_eq!(
        info["models"].as_array().unwrap().len(),
        codex::MODELS.len()
    );
    let get = |key: &str| {
        info["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == key)
            .unwrap()
    };
    for &(key, label) in codex::MODELS {
        let row = get(key);
        assert_eq!(row["label"], label);
        let levels = row["efforts"].as_array().unwrap();
        assert_eq!(levels.len(), codex::efforts(Some(key)).len());
        for (level, &(id, label)) in levels.iter().zip(codex::efforts(Some(key))) {
            assert_eq!(level["value"], id);
            assert_eq!(level["label"], label);
        }
    }
    assert!(!info.to_string().contains(bin.to_str().unwrap()));
    assert!(!info.to_string().contains(work.to_str().unwrap()));
    assert!(!info.to_string().contains("never-open"));
    let claude = request(&id, "claude");
    assert_eq!(
        peer.call(MODELS, claude.clone()).await?["error"]["code"],
        "agent_unconfigured"
    );
    binary(&bin, "claude")?;
    let reply = peer.call(MODELS, claude).await?;
    let rows = reply["result"]["models"].as_array().unwrap();
    assert_eq!(rows.len(), CLAUDE_MODELS.len());
    for (model, &(key, label)) in rows.iter().zip(CLAUDE_MODELS) {
        assert_eq!(model["id"], key);
        assert_eq!(model["name"], label);
        assert_eq!(model["efforts"], json!([]));
    }
    binary(&bin, "gemini")?;
    let gemini = peer.call(MODELS, request(&id, "gemini")).await?;
    assert_eq!(gemini["result"]["origin"], "unknown");
    let rows = gemini["result"]["models"].as_array().unwrap();
    assert!(
        rows.iter()
            .map(|m| &m["id"])
            .eq(GEMINI_MODELS.iter().map(|m| m.0))
    );
    assert_eq!(fs::read(home.join("projects.json"))?, snapshot);
    assert_eq!(chat_db.exists(), existing);

    let selected = request(&id, "codex");
    store.update_agent_preferences(
        None,
        &[],
        &["codex".into()],
        ruca_terminal::agents::supported,
    )?;
    let disabled = peer.call(MODELS, selected.clone()).await?;
    assert_eq!(disabled["error"]["code"], "agent_unconfigured");
    assert!(
        disabled["error"]["message"]
            .as_str()
            .unwrap()
            .contains("disabled")
    );
    store.update_agent_preferences(
        None,
        &["codex".into()],
        &[],
        ruca_terminal::agents::supported,
    )?;
    assert_eq!(peer.call(MODELS, selected.clone()).await?["result"], *info);
    fs::remove_file(codex_cli)?;
    let missing = peer.call(MODELS, selected).await?;
    assert_eq!(missing["error"]["code"], "agent_unconfigured");
    for name in [
        "ran",
        "never-open-codex-home",
        "never-open-claude-home",
        "never-open-omp-config",
    ] {
        assert!(!bin.join(name).exists(), "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn model_grant_for_a_linked_worktree_does_not_cover_its_primary_checkout() -> Result<()> {
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let bin = tmp.path().join("bin");
    let primary = tmp.path().join("repo");
    let peer_path = tmp.path().join("linked");
    fs::create_dir(&bin)?;
    fs::create_dir(&primary)?;
    let git =
        ruca_workspace::diagnostics::locate("git", &ruca_workspace::diagnostics::search_path()?)
            .expect("The worktree fixture requires Git");
    std::os::unix::fs::symlink(&git, bin.join("git"))?;
    binary(&bin, "codex")?;
    for args in [
        vec!["init", "-b", "main"],
        vec!["commit", "--allow-empty", "-m", "fixture"],
        vec![
            "worktree",
            "add",
            "-b",
            "linked",
            peer_path.to_str().unwrap(),
        ],
    ] {
        let output = Command::new(&git)
            .current_dir(&primary)
            .env("HOME", &bin)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args([
                "-c",
                "user.name=Ruca fixture",
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(&args)
            .output()?;
        anyhow::ensure!(
            output.status.success(),
            "Git fixture {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let store = Store::new(home.clone());
    let project = store.add_as(&primary, ProjectKind::Git)?;
    let id = |path: &Path| -> Result<String> {
        Ok(format!(
            "{}::{}",
            project.runtime_id(),
            ruca_workspace::canonical_path(path)?.display()
        ))
    };
    let selected = id(&peer_path)?;
    let excluded = id(&primary)?;
    let link = home.join("runtime");
    let mut command = host(&bin);
    command
        .arg("--share-host-diagnostics")
        .arg("--diagnose-workspace")
        .arg(&peer_path);
    let _host = start_command(command, &home, "127.0.0.1:0", &link, None, &[])?;
    let mut peer = Peer::open(&link).await?;
    let approved = peer.call(MODELS, request(&selected, "codex")).await?;
    assert_eq!(approved["ok"], true, "{approved}");
    assert_eq!(
        peer.call(MODELS, request(&excluded, "codex")).await?["error"]["code"],
        "permission_denied"
    );
    store.set_archived(&project, &peer_path, true)?;
    assert_eq!(
        peer.call(MODELS, request(&selected, "codex")).await?["error"]["code"],
        "permission_denied"
    );
    assert!(!bin.join("ran").exists());
    Ok(())
}

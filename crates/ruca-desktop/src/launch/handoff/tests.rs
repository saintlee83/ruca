use super::*;
#[cfg(unix)]
use crate::tabs::Tab;
use crate::tests::window;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::chat::Provider;
use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

fn conversation(h: &Desktop, dir: &Path) -> io::Result<Uuid> {
    let transcript = dir.join("demo.jsonl");
    let session = Uuid::new_v4();
    let mut contents = String::new();
    for turn in 1..=12 {
        for kind in ["user", "assistant"] {
            let event = serde_json::json!({
                "sessionId":session, "type":kind, "timestamp":"2026-12-15T09:01:00Z",
                "message":{"role":kind,"content":format!("{kind} message {turn:02}")}
            });
            contents.push_str(&event.to_string());
            contents.push('\n');
        }
    }
    fs::write(&transcript, contents)?;
    h.sessions.chats()?.import(
        &transcript,
        Some(Provider::Claude),
        None,
        h.workspace.as_ref().unwrap(),
    )
}

fn snapshots(path: &Path) -> Vec<PathBuf> {
    fs::read_dir(path.join("state/sessions/handoffs"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
        .collect()
}

fn wait_for(h: &mut Harness<'_, Desktop>, label: &str) {
    let end = Instant::now() + Duration::from_secs(10);
    while h.query_by_label(label).is_none() {
        h.run_steps(3);
        assert!(Instant::now() < end, "Missing {label}");
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(2);
}

#[cfg(unix)]
fn install_fixtures(h: &mut Desktop, root: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join("bin");
    fs::create_dir(&bin)?;
    for id in ["claude", "codex"] {
        let path = bin.join(id);
        fs::write(&path, "#!/bin/sh\nexit 99\n")?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    }
    h.agents = ruca_terminal::agents::installed_on(bin.as_os_str());
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_recent_preview_can_be_changed_to_full_then_sent_only_to_the_new_composer() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let id = conversation(h.state(), root.path())?;
    install_fixtures(h.state_mut(), root.path())?;
    h.state_mut().activity = crate::right_sidebar::Activity::Agents;
    h.state_mut().settings.agents_open_as = "chat".into();
    let original = h.state().sessions.chats()?.history(id, None, 100)?;
    wait_for(&mut h, "1 of 1 sessions");
    let title = h.state().agent_list.rows[0]
        .title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    h.get_by_label(&title).click_secondary();
    h.run_steps(3);
    h.get_by_label("Hand off to agent").click();
    h.run_steps(3);
    h.get_by_label("Hand off to another agent");
    h.get_by_label("Destination · project");
    h.get_by_label("Latest status");
    assert!(snapshots(root.path()).is_empty());
    let flow = h
        .state_mut()
        .agent_launch
        .as_mut()
        .unwrap()
        .handoff
        .as_mut()
        .unwrap();
    assert_eq!(flow.destination, Some("codex"));
    assert_eq!(flow.turns, 8);
    flow.turns = 2;
    h.get_by_label("Review prompt").click();
    wait_for(&mut h, "Configure codex");
    h.get_by_label("Destination · project");
    let first = snapshots(root.path());
    assert_eq!(first.len(), 1);
    let data: serde_json::Value = serde_json::from_slice(&fs::read(&first[0])?)?;
    assert_eq!(data["turns"].as_array().unwrap().len(), 2);
    assert_eq!(
        data["omitted_older_turns"].as_u64(),
        Some((original.len() - 2) as u64)
    );
    h.get_by_label("Back").click();
    h.run_steps(3);
    h.get_by_label("Full transcript").click();
    h.run_steps(3);
    h.get_by_label("Review prompt").click();
    wait_for(&mut h, "Configure codex");
    let all = snapshots(root.path());
    assert_eq!(all.len(), 1);
    assert!(!first[0].exists());
    let data: serde_json::Value = serde_json::from_slice(&fs::read(&all[0])?)?;
    assert_eq!(data["turns"].as_array().unwrap().len(), original.len());
    assert_eq!(data["omitted_older_turns"].as_u64(), Some(0));
    let prompt = h.state().agent_launch_prompt().unwrap().to_owned();
    assert!(prompt.contains(all[0].to_str().unwrap()));
    assert!(h.state().sessions.list()?.is_empty());
    h.get_by_label("Launch chat").click();
    h.run_steps(3);
    let Some(Tab::Draft(key)) = h.state().front_tab() else {
        panic!("no chat draft")
    };
    let path = h.state().workspace.as_ref().unwrap();
    assert_eq!(h.state().benches[path].chat_drafts[key].composer(), prompt);
    assert!(all[0].is_file());
    let chats = h.state().sessions.chats()?;
    assert_eq!(chats.history(id, None, 100)?.len(), original.len());
    assert_eq!(chats.list()?.len(), 1);
    assert!(h.state().sessions.list()?.is_empty());
    Ok(())
}

#[cfg(unix)]
#[test]
fn cancel_on_either_step_removes_the_unlaunched_snapshot() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let id = conversation(h.state(), root.path())?;
    install_fixtures(h.state_mut(), root.path())?;
    let path = h.state().workspace.clone().unwrap();
    for review in [false, true] {
        h.state_mut()
            .open_handoff(path.clone(), id, "claude".into(), "Example".into());
        h.run_steps(3);
        if review {
            h.get_by_label("Review prompt").click();
            wait_for(&mut h, "Configure codex");
            assert_eq!(snapshots(root.path()).len(), 1);
            h.key_press(egui::Key::Escape);
        } else {
            h.get_by_label("Cancel").click();
        }
        h.run_steps(3);
        assert!(h.state().agent_launch.is_none());
        assert!(snapshots(root.path()).is_empty());
    }
    Ok(())
}

#[test]
fn no_destinations_cannot_prepare_or_start_a_handoff() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let id = conversation(h.state(), root.path())?;
    h.state_mut().agents.clear();
    h.state_mut()
        .open_handoff(path, id, "claude".into(), "Example".into());
    wait_for(&mut h, "No other enabled agent can receive a prompt.");
    assert!(snapshots(root.path()).is_empty());
    assert!(h.state().agent_launch.as_ref().unwrap().chosen.is_none());
    Ok(())
}

#[test]
fn cancelling_a_preview_never_removes_a_replacement_file() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let h = window(root.path())?;
    let id = conversation(h.state(), root.path())?;
    let snapshot = h
        .state()
        .sessions
        .chats()?
        .handoff_snapshot(id, HandoffScope::Recent(1))?;
    let file = snapshot.snapshot.clone();
    let preview = Preview::new(snapshot);
    fs::rename(&file, file.with_extension("original"))?;
    fs::write(&file, b"replacement")?;
    drop(preview);
    assert_eq!(fs::read(file)?, b"replacement");
    Ok(())
}

#[cfg(unix)]
#[test]
fn empty_history_reports_an_error_without_leaving_the_picker() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    install_fixtures(h.state_mut(), root.path())?;
    let path = h.state().workspace.clone().unwrap();
    let id = h
        .state()
        .sessions
        .chats()?
        .create(&path, Provider::Claude)?;
    h.state_mut()
        .open_handoff(path, id, "claude".into(), "Empty chat".into());
    h.run_steps(3);
    h.get_by_label("Review prompt").click();
    wait_for(&mut h, "No eligible turns are available to hand off");
    assert!(h.state().agent_launch.as_ref().unwrap().chosen.is_none());
    assert!(snapshots(root.path()).is_empty());
    assert!(h.state().sessions.list()?.is_empty());

    let launch = h.state_mut().agent_launch.as_mut().unwrap();
    launch.handoff.as_mut().unwrap().error = Some("The chat could not be read. ".repeat(40));
    h.set_size(egui::vec2(640.0, 400.0));
    h.run_steps(4);
    let cancel = h.get_by_label("Cancel").rect();
    assert!(h.ctx.screen_rect().contains_rect(cancel) && cancel.height() > 14.0);
    Ok(())
}

#[test]
fn a_long_folder_path_keeps_its_destination_name_in_view() {
    let path = PathBuf::from("parent".repeat(128)).join("작업");
    let mut h = Harness::builder()
        .with_size(egui::vec2(370.0, 96.0))
        .build_ui_state(|ui, path: &mut PathBuf| destination(ui, path), path);
    h.run_steps(3);
    assert!(h.get_by_label("Destination · 작업").rect().right() <= 370.0);
}

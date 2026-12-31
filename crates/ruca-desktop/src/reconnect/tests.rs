use super::*;
use crate::{
    chat::drafts::tests::move_fixture,
    document::kept::Format,
    state::{Saved, SavedTab, SavedTabs},
};
use ruca_sessions::{Uuid, chat::Provider};
use ruca_workspace::{ProjectKind, canonical_path};

fn paths(root: &Path) -> io::Result<(Store, Project, PathBuf)> {
    let root = canonical_path(root)?;
    let store = Store::new(root.join("state"));
    let from = root.join("작업");
    fs::create_dir(&from)?;
    let project = store.add_as(&from, ProjectKind::Folder)?;
    Ok((store, project, root.join("new place")))
}

#[test]
fn reconnect_carries_only_the_reviewed_history_tabs_notes_and_kept_text() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (store, project, target) = paths(dir.path())?;
    let profile = store.profile_dir();
    let chats = Sessions::at(profile)?.chats()?;
    let id = chats.create(&project.path, Provider::Codex)?;
    let tab = Uuid::new_v4();
    let primary = move_fixture(profile, &project.path, Some(id), None, Some("승인 전"));
    let extra = move_fixture(profile, &project.path, None, Some(tab), Some("other tab"));
    let blank = move_fixture(profile, &project.path, None, None, Some("new message"));
    assert!(primary.is_some() && extra.is_some() && blank.is_some());
    let mut saved = Saved::default();
    let old = project.path.to_str().unwrap();
    let new = target.to_str().unwrap();
    saved.workspaces.insert(
        old.into(),
        SavedTabs {
            tabs: vec![
                SavedTab::Conversation(id, "Title".into()),
                SavedTab::Draft(tab),
                SavedTab::File("note".into()),
            ],
            front: 1,
            ..Default::default()
        },
    );
    saved.collapsed.push(old.into());
    saved.settings.muted_workspaces.push(old.into());
    saved.settings.quick_commands = vec![
        state::QuickCommand {
            project: Some(old.into()),
            text: "project command".into(),
            ..Default::default()
        },
        state::QuickCommand {
            text: "global command".into(),
            ..Default::default()
        },
    ];
    saved
        .settings
        .setup_scripts
        .insert(old.into(), "approval".into());
    saved
        .settings
        .local_setup
        .insert(old.into(), "saved choice".into());
    saved.store(profile)?;
    let txt = "글을 저장하지 않고 닫기\n2";
    let unsaved = ruca_sessions::owner_directory(&profile.join("unsaved-files"))?.join("draft.txt");
    let header = serde_json::json!({
        "format":1,"workspace":old,"path":"note","text": Format::default(),
        "base":null,"replaces":[],"written_ms":15,"sha256":digest(txt.as_bytes())
    });
    fs::write(&unsaved, format!("{header}\n{txt}"))?;
    fs::write(project.path.join("note"), "original")?;
    fs::rename(&project.path, &target)?;
    let request = Request::review(&store, &project, &target)?;
    request.queue(profile)?;
    let approval = fs::read_to_string(profile.join(REQUEST))?;
    assert!(!approval.contains(txt) && !approval.contains("승인 전"));
    assert!(resume(&store)?.is_some());
    assert!(resume(&store)?.is_none());
    assert_eq!(store.get(&target)?.name, project.name);
    assert_eq!(chats.info(id)?.cwd, target.canonicalize()?);
    let (saved, damaged) = Saved::load(profile);
    assert!(!damaged);
    assert!(!saved.workspaces.contains_key(old));
    assert_eq!(saved.workspaces[new].tabs.len(), 3);
    assert_eq!(saved.workspaces[new].front, 1);
    assert_eq!(saved.collapsed, [new]);
    assert_eq!(saved.settings.muted_workspaces, [new]);
    assert!(saved.settings.setup_scripts.is_empty());
    assert_eq!(
        saved.settings.quick_commands[0].project.as_deref(),
        Some(new)
    );
    assert!(saved.settings.quick_commands[1].project.is_none());
    assert_eq!(saved.settings.local_setup[new], "saved choice");
    assert_eq!(
        move_fixture(profile, &target, Some(id), None, None),
        primary
    );
    assert_eq!(move_fixture(profile, &target, None, Some(tab), None), extra);
    assert_eq!(move_fixture(profile, &target, None, None, None), blank);
    assert!(move_fixture(profile, &project.path, Some(id), None, None).is_none());
    let bytes = fs::read_to_string(unsaved)?;
    let (header, kept) = bytes.split_once('\n').unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(header)?["workspace"],
        new
    );
    assert_eq!(kept, txt);
    assert_eq!(fs::read_to_string(target.join("note"))?, "original");
    Ok(())
}

#[test]
fn other_drafts_survive_and_a_refused_move_preserves_the_entire_source() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (store, project, target) = paths(dir.path())?;
    let profile = store.profile_dir();
    let chats = Sessions::at(profile)?.chats()?;
    let id = chats.create(&project.path, Provider::Codex)?;
    let before = project.path.canonicalize()?;
    let old = move_fixture(profile, &project.path, None, None, Some("mine"));
    let other = move_fixture(profile, &target, None, None, Some("existing"));
    let mut state = Saved::default();
    state
        .collapsed
        .push(project.path.to_string_lossy().to_string());
    state.store(profile)?;
    fs::rename(&project.path, &target)?;
    let pending = Request::review(&store, &project, &target)?;
    pending.queue(profile)?;
    assert!(resume(&store).is_err());
    assert!(resume(&store)?.is_none());
    assert_eq!(chats.info(id)?.cwd, before);
    assert_eq!(store.list()?, std::slice::from_ref(&project));
    assert_eq!(Saved::load(profile).0.collapsed, state.collapsed);
    assert_eq!(move_fixture(profile, &project.path, None, None, None), old);
    assert_eq!(move_fixture(profile, &target, None, None, None), other);
    Ok(())
}

#[test]
fn replacing_the_directory_after_review_prevents_reconnection() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (store, project, target) = paths(dir.path())?;
    fs::rename(&project.path, &target)?;
    let request = Request::review(&store, &project, &target)?;
    request.queue(store.profile_dir())?;
    fs::rename(&target, dir.path().join("moved again"))?;
    fs::create_dir(&target)?;
    assert!(resume(&store).is_err());
    assert_eq!(store.list()?, [project]);
    Ok(())
}

#[test]
fn a_restart_can_finish_an_interrupted_move_without_overwriting_other_edits() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (store, project, target) = paths(dir.path())?;
    let profile = store.profile_dir();
    let chats = Sessions::at(profile)?.chats()?;
    let id = chats.create(&project.path, Provider::Codex)?;
    let old = project.path.canonicalize()?;
    let mut saved = Saved::default();
    saved
        .workspaces
        .insert(project.path.display().to_string(), SavedTabs::default());
    saved.store(profile)?;
    fs::rename(&project.path, &target)?;
    let mut request = Request::review(&store, &project, &target)?;
    let mut edit = state::reconnect_layout(
        profile,
        &request.plan,
        &request.plan.session_paths(&store)?,
        &request.chats,
        false,
        |_, edit| Ok(edit.unwrap()),
    )?;
    // Stop between installing the new layout and committing the chat transaction.
    let hashes = [(edit.path.file_name(), digest(&edit.after))];
    request.receipt = Some(digest(&serde_json::to_vec(&([(); 0], hashes))?));
    request.queue(profile)?;
    let unmodified = std::mem::take(&mut edit.after);
    let path = edit.path.clone();
    fs::write(&path, b"{}")?;
    assert!(edit.apply().is_err());
    assert!(before_window(&store, true).is_err());
    assert_eq!(fs::read(&path)?, b"{}");
    assert_eq!(chats.info(id)?.cwd, old);
    assert_eq!(store.list()?, [project]);
    fs::write(&path, unmodified)?;
    assert!(before_window(&store, false).is_err());
    assert!(before_window(&store, true)?.is_some());
    assert_eq!(chats.info(id)?.cwd, target.canonicalize()?);
    assert!(before_window(&store, true)?.is_none());
    Ok(())
}

#[test]
fn a_directory_with_only_an_unrelated_bot_is_not_a_free_destination() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (store, project, target) = paths(dir.path())?;
    let profile = store.profile_dir();
    let sessions = Sessions::at(profile)?;
    let chats = sessions.chats()?;
    let id = chats.create(&project.path, Provider::Codex)?;
    let old = project.path.canonicalize()?;
    fs::rename(&project.path, &target)?;
    let request = Request::review(&store, &project, &target)?;
    request.queue(profile)?;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3"))
        .map_err(io::Error::other)?;
    let destination = serde_json::to_vec(target.canonicalize()?.as_os_str())?;
    db.execute(
        "INSERT INTO bots(id,cwd,provider,role,created) VALUES(?,?,'codex','{}',1)",
        rusqlite::params![Uuid::new_v4().to_string(), destination],
    )
    .map_err(io::Error::other)?;
    assert!(resume(&store).is_err());
    assert_eq!(chats.info(id)?.cwd, old);
    assert!(store.get(&target).is_err());
    Ok(())
}

#[test]
fn a_preview_does_not_queue_the_move_and_requires_an_explicit_choice() -> io::Result<()> {
    use crate::egui;
    use egui_kittest::{Harness, kittest::Queryable};
    let dir = tempfile::tempdir()?;
    let (store, project, target) = paths(dir.path())?;
    fs::rename(&project.path, &target)?;
    let page = store.clone();
    let mut h = Harness::builder()
        .with_size(egui::vec2(530., 540.))
        .build_state(
            move |ctx, form: &mut Form| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if form.show(ui, &page) {
                        ui.label("Ready to reconnect");
                    }
                });
            },
            Form::new(project.clone()),
        );
    h.run_steps(2);
    h.get_by_label("New folder").click();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(egui::Event::Text(target.display().to_string()));
    h.run_steps(2);
    h.get_by_label("Check folder").click_accesskit();
    crate::job::calm::settle(&mut h);
    h.get_by_label("Verified new folder");
    h.get_by_label("No personal chats need to move.");
    assert!(h.query_by_label("Ready to reconnect").is_none());
    h.get_by_label("Use this folder for the project")
        .click_accesskit();
    h.run_steps(3);
    h.get_by_label("Ready to reconnect");
    h.get_by_label("Choose another folder").click_accesskit();
    h.run_steps(3);
    assert!(h.query_by_label("Ready to reconnect").is_none());
    assert!(!store.profile_dir().join(REQUEST).exists());
    assert_eq!(store.list()?, [project]);
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn the_project_and_its_nested_checkout_keep_distinct_chats_and_local_changes() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = canonical_path(dir.path())?;
    let from = root.join("project");
    let nested = from.join(".ruca/worktrees/inside");
    let to = root.join("new project");
    let relocated = to.join(".ruca/worktrees/inside");
    let outer = root.join("next to it");
    fs::create_dir(&from)?;
    let git = |cwd: &Path, args: &[&str]| -> io::Result<()> {
        let output = std::process::Command::new("git")
            .current_dir(cwd)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", root.join("unused"))
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()?;
        assert!(output.status.success(), "{args:?}: {output:?}");
        Ok(())
    };
    git(&from, &["init", "-q", "-b", "main"])?;
    git(&from, &["commit", "-qm", "base", "--allow-empty"])?;
    git(
        &from,
        &["worktree", "add", "-qb", "topic", nested.to_str().unwrap()],
    )?;
    git(
        &from,
        &["worktree", "add", "-qb", "side", outer.to_str().unwrap()],
    )?;
    fs::write(nested.join("pending.txt"), "local-only")?;

    let store = Store::new(root.join("state"));
    let profile = store.profile_dir();
    let project = store.add(&from)?;
    let checkouts = store.workspaces(&project, false)?;
    store.remember_project_directory(&project, checkouts.iter())?;
    let selected = checkouts.iter().find(|w| w.path == nested).unwrap();
    store.select_workspace(&project, selected)?;
    store.save_workspace_notes(&project, selected, "", "child note".into())?;
    let chats = Sessions::at(profile)?.chats()?;
    let first = chats.create(&from, Provider::Codex)?;
    let second = chats.create(&nested, Provider::Codex)?;
    let third = chats.create(&outer, Provider::Codex)?;
    let kept = move_fixture(profile, &nested, Some(second), None, Some("child draft"));
    let mut saved = Saved::default();
    for (workspace, id) in [(&from, first), (&nested, second), (&outer, third)] {
        saved.workspaces.insert(
            workspace.display().to_string(),
            SavedTabs {
                tabs: vec![SavedTab::Conversation(id, "Selected".into())],
                ..Default::default()
            },
        );
    }
    saved.store(profile)?;
    fs::rename(&from, &to)?;
    let request = Request::review(&store, &project, &to)?;
    assert_eq!(request.chats.len(), 2);
    assert_eq!(request.plan.linked().len(), 2);
    assert!(
        request
            .plan
            .connection_files()
            .contains(&outer.join(".git"))
    );
    request.queue(profile)?;
    assert!(
        before_window(&store, true)?
            .unwrap()
            .starts_with("Reconnected ")
    );
    let project = store.get(&to)?;
    assert_eq!(store.selected_workspace()?.1.path, relocated);
    assert_eq!(
        store.project_metadata(&project)?[&relocated].comment,
        "child note"
    );
    assert_eq!(chats.info(first)?.cwd, to);
    assert_eq!(chats.info(second)?.cwd, relocated);
    assert_eq!(chats.info(third)?.cwd, outer);
    assert_eq!(
        move_fixture(profile, &relocated, Some(second), None, None),
        kept
    );
    let (restored, bad) = Saved::load(profile);
    assert!(!bad);
    assert_eq!(restored.workspaces.len(), 3);
    assert!(
        restored
            .workspaces
            .contains_key(relocated.to_str().unwrap())
    );
    assert!(!restored.workspaces.contains_key(nested.to_str().unwrap()));
    assert_eq!(
        fs::read_to_string(relocated.join("pending.txt"))?,
        "local-only"
    );
    for workspace in [&to, &relocated, &outer] {
        git(workspace, &["status", "--porcelain"])?;
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_physically_archived_nested_worktree_keeps_its_chat_and_draft_through_restore() -> io::Result<()>
{
    let dir = tempfile::tempdir()?;
    let root = canonical_path(dir.path())?;
    let from = root.join("project");
    let to = root.join("renamed project");
    fs::create_dir(&from)?;
    for args in [
        ["init", "-q", "-b", "main"],
        ["commit", "-qm", "base", "--allow-empty"],
    ] {
        let output = std::process::Command::new("git")
            .current_dir(&from)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgSign=false",
            ])
            .args(args)
            .output()?;
        assert!(output.status.success(), "{args:?}: {output:?}");
    }
    let store = Store::new(root.join("state"));
    let profile = store.profile_dir();
    let project = store.add(&from)?;
    let folder = Path::new(".ruca/worktrees");
    store.set_worktree_folder(&from, Some(&from.join(folder)))?;
    let checkout = store.create_worktree(&project, "topic", None)?;
    let old = &checkout.path;
    let new = to.join(folder).join("topic");
    assert_eq!(old, &from.join(folder).join("topic"));
    // The sidebar saw the live checkout before Git removed it.
    store.remember_project_directory(&project, store.workspaces(&project, false)?.iter())?;
    store.save_workspace_notes(&project, &checkout, "", "review later".into())?;
    let chats = Sessions::at(profile)?.chats()?;
    let id = chats.create(old, Provider::Codex)?;
    let draft = move_fixture(profile, old, Some(id), None, Some("보관 전 초안")).unwrap();
    assert_eq!(draft.2, b"attached");
    store.archive_checkout(&project, old, checkout.head.as_deref().unwrap())?;
    assert!(!old.try_exists()?);
    fs::rename(&from, &to)?;

    let request = Request::review(&store, &project, &to)?;
    assert!(request.plan.linked().is_empty());
    assert!(request.plan.connection_files().is_empty());
    assert_eq!(request.chats.len(), 1);
    assert_eq!(request.chats[0].id, id);
    request.queue(profile)?;
    assert_eq!(chats.info(id)?.cwd, *old);
    assert!(
        before_window(&store, true)?
            .unwrap()
            .starts_with("Reconnected ")
    );
    let project = store.get(&to)?;
    assert!(!new.try_exists()?);
    let status = store.checkout_archive_status(&project, &new)?;
    assert_eq!(status["phase"], "archived");
    assert_eq!(status["path"], serde_json::json!(new));
    assert_eq!(store.workspaces(&project, true)?[0].path, new);
    assert!(move_fixture(profile, old, Some(id), None, None).is_none());
    let check_history = || -> io::Result<()> {
        assert_eq!(chats.info(id)?.cwd, new);
        assert_eq!(
            move_fixture(profile, &new, Some(id), None, None).unwrap(),
            draft
        );
        assert_eq!(
            store.project_metadata(&project)?[&new].comment,
            "review later"
        );
        Ok(())
    };
    check_history()?;
    let restored = store.restore_checkout(&project, &new)?;
    assert_eq!(restored.path, new);
    assert_eq!(restored.head, checkout.head);
    assert_eq!(restored.branch, checkout.branch);
    assert!(new.join(".git").is_file());
    assert!(store.workspaces(&project, true)?.is_empty());
    check_history()
}

#[test]
fn adding_a_known_folder_at_its_new_name_opens_review_instead_of_registering_it_twice()
-> io::Result<()> {
    use egui_kittest::kittest::Queryable;
    let tmp = tempfile::tempdir()?;
    let root = canonical_path(tmp.path())?;
    let mut window = crate::tests::window(&root)?;
    let store = window.state().store.clone();
    let from = root.join("second");
    let to = root.join("renamed");
    fs::create_dir(&from)?;
    let project = store.add_as(&from, ProjectKind::Folder)?;
    let chats = Sessions::at(store.profile_dir())?.chats()?;
    let id = chats.create(&from, Provider::Codex)?;
    let previous_cwd = chats.info(id)?.cwd;
    fs::rename(&from, &to)?;
    let ctx = window.ctx.clone();
    window.state_mut().add_project(&ctx, to.clone());
    crate::job::calm::settle(&mut window);
    window.get_by_label("Locate moved project");
    window.get_by_label("Verified new folder");
    window.get_by_label("1 personal chat will follow this project.");
    assert!(window.query_by_label("Reconnect and restart").is_none());
    window
        .get_by_label("Use this folder for the project")
        .click_accesskit();
    window.run_steps(3);
    window.get_by_label("Reconnect and restart");
    window.get_by_label("Cancel").click_accesskit();
    window.run_steps(3);
    assert!(window.state().prompt.is_none());
    assert_eq!(store.get(&from)?, project);
    assert_eq!(chats.info(id)?.cwd, previous_cwd);
    assert!(store.get(&to).is_err());
    assert!(!store.profile_dir().join(REQUEST).exists());
    Ok(())
}

#[test]
fn only_a_reopened_owner_can_apply_the_move_approved_in_the_add_dialog() -> io::Result<()> {
    use crate::single_instance::{Claim, claim};
    use egui_kittest::kittest::Queryable;
    let tmp = tempfile::tempdir()?;
    let root = canonical_path(tmp.path())?;
    let mut h = crate::tests::window(&root)?;
    let store = h.state().store.clone();
    let profile = store.profile_dir();
    let owner = || -> io::Result<_> {
        let Claim::Owner(instance) =
            claim(profile, None, ruca_sessions::desktop::ANSWER_LIMIT, false)?
        else {
            panic!("expected exclusive access to the test profile");
        };
        Ok(instance)
    };
    h.state_mut().instance = Some(*owner()?);
    let from = root.join("original");
    let to = root.join("new place");
    fs::create_dir(&from)?;
    let project = store.add_as(&from, ProjectKind::Folder)?;
    let chats = Sessions::at(profile)?.chats()?;
    let id = chats.create(&from, Provider::Codex)?;
    let previous = chats.info(id)?.cwd;
    crate::chat::drafts::tests::written(h.state());
    let pending = move_fixture(profile, &from, Some(id), None, Some("보내기 전"));
    assert!(pending.is_some());
    fs::rename(&from, &to)?;
    let ctx = h.ctx.clone();
    h.state_mut().add_project(&ctx, to.clone());
    crate::job::calm::settle(&mut h);
    h.get_by_label("Use this folder for the project")
        .click_accesskit();
    h.run_steps(4);
    h.get_by_label("Reconnect and restart").click_accesskit();
    h.run_steps(4);

    // The test restart closes the harness without spawning a native window.
    assert!(profile.join(REQUEST).is_file(), "{:?}", h.state().error);
    assert_eq!(chats.info(id)?.cwd, previous);
    assert_eq!(store.get(&from)?, project);
    assert!(before_window(&store, false).is_err());
    eframe::App::on_exit(h.state_mut(), None);
    drop(h);

    let _replacement = owner()?;
    assert!(before_window(&store, true)?.is_some());
    assert_eq!(store.get(&to)?.name, project.name);
    assert_eq!(chats.info(id)?.cwd, to.canonicalize()?);
    assert_eq!(move_fixture(profile, &to, Some(id), None, None), pending);
    assert!(!profile.join(REQUEST).exists());
    assert!(before_window(&store, true)?.is_none());
    Ok(())
}

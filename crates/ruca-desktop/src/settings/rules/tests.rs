use super::*;
use crate::{
    Tab,
    review::custom_command::CHOICE,
    sidebar::Prompt,
    tests::{project_saved, window},
};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::groups::policy::{CommandSource, RunPolicy};
use std::process::Command;

type Window = Harness<'static, Desktop>;

fn repository(h: &mut Window, root: &Path, name: &str) -> io::Result<Project> {
    let folder = root.join(name);
    std::fs::create_dir(&folder)?;
    let made = Command::new("git")
        .args(["init", "-q"])
        .current_dir(&folder)
        .status()?;
    assert!(made.success());
    let project = h.state().store.add(&folder)?;
    h.state_mut().projects.push(project.clone());
    Ok(project)
}

fn open(h: &mut Window, project: &Project) {
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.state_mut().open_project_page(&ctx, project.clone());
    h.run_steps(3);
}

fn own(h: &mut Window) -> &mut Editor {
    &mut h.state_mut().settings_project.as_mut().unwrap().own
}

fn save(h: &mut Window) {
    h.get_by_label("Save").click();
    project_saved(h);
    assert_eq!(h.state().error, None);
}

fn close(h: &mut Window) {
    h.get_by_label("Close settings").click();
    project_saved(h);
    assert_eq!(h.state().error, None);
}

#[test]
fn a_project_s_own_values_come_first_and_the_general_ones_stand_for_the_rest() -> io::Result<()> {
    let mut settings: Settings = serde_json::from_str(
        r#"{"source_control_agent": "claude", "source_control_model": "opus",
            "source_control_command": "all {prompt}", "pull_as_draft": true,
            "action_recipes": {"fixChecks": "general"}}"#,
    )?;
    let (one, two) = (Path::new("/clones/one"), Path::new("/clones/two"));
    let writer = |settings: &Settings, path: Option<&Path>| {
        let writer = settings.writer(path);
        [writer.agent, writer.model, writer.command].map(str::to_owned)
    };
    let general = ["claude", "opus", "all {prompt}"].map(str::to_owned);
    assert_eq!(writer(&settings, Some(one)), general);

    let own = r#"{"agent": "codex", "recipes": {"fixChecks": ""}, "draft": false,
        "later": {"kept": [1]}}"#;
    let own: Rules = serde_json::from_str(own)?;
    settings.project_rules.insert("/clones/one".into(), own);
    // Another agent does not know the general one's model.
    assert_eq!(writer(&settings, Some(one)), ["codex", "", "all {prompt}"]);
    assert_eq!(settings.recipe(Some(one), "fixChecks"), Some(""));
    assert_eq!(settings.recipe(Some(one), "fixPushFailure"), None);
    assert_eq!(settings.pull_defaults(Some(one)), (false, false));
    // Another clone of the repository is another project.
    for path in [None, Some(two)] {
        assert_eq!(writer(&settings, path), general);
        assert_eq!(settings.recipe(path, "fixChecks"), Some("general"));
        assert_eq!(settings.pull_defaults(path), (true, false));
    }
    // What a newer Ruca wrote is kept.
    let saved = serde_json::to_value(&settings)?;
    let later = &saved["project_rules"]["/clones/one"]["later"]["kept"];
    assert_eq!(later, &serde_json::json!([1]));
    let read: Settings = serde_json::from_value(saved)?;
    assert!(read == settings);
    settings.forget_rules(one);
    assert_eq!(writer(&settings, Some(one)), general);
    Ok(())
}

#[test]
fn what_is_chosen_on_the_page_is_used_in_that_project_s_workspaces_alone() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = repository(&mut h, root.path(), "repo")?;
    let folder = h.state().project.clone().unwrap();
    h.set_size(egui::vec2(1280.0, 6000.0));
    open(&mut h, &project);
    h.get_by_label("Pull request defaults");
    h.get_all_by_label("On").next().unwrap().click();
    h.run_steps(2);
    let mut texts = h.get_all_by_label("Own");
    texts.next().unwrap().click();
    drop(texts);
    h.run_steps(2);
    let field = h.get_by(|node| {
        node.label().as_deref() == Some(MODEL) && node.role() == egui::accesskit::Role::TextInput
    });
    field.focus();
    h.run_steps(1);
    h.input_mut()
        .events
        .push(egui::Event::Text("a-model".into()));
    h.run_steps(2);
    assert_eq!(own(&mut h).rules.draft, Some(true));
    assert_eq!(own(&mut h).rules.model.as_deref(), Some("a-model"));
    // Nothing is in use before it is saved.
    assert!(h.state().settings.project_rules.is_empty());
    save(&mut h);
    assert!(!own(&mut h).dirty());
    let settings = &h.state().settings;
    assert_eq!(settings.pull_defaults(Some(&project.path)), (true, false));
    assert_eq!(settings.pull_defaults(Some(&folder.path)), (false, false));
    assert_eq!(settings.writer(Some(&project.path)).model, "a-model");

    // The window lends what its open project has, and each action takes its workspace's.
    let settings = &mut h.state_mut().settings;
    settings.source_control_agent = CHOICE.into();
    settings.source_control_command = "general".into();
    let own: Rules = serde_json::from_str(
        r#"{"command": "of the repository", "recipes": {"reviewNotes": "Own. {basePrompt}"}}"#,
    )?;
    let key = project.path.to_string_lossy().into_owned();
    settings.project_rules.insert(key, own);
    let command = |h: &Window| {
        let agent = h.state().review.commit_agent.clone();
        agent.unwrap().command.unwrap()
    };
    let prompt = |h: &mut Window, workspace: &Path| {
        let app = h.state_mut();
        app.open_agent_action(workspace.to_owned(), "reviewNotes", "Notes");
        let prompt = app.agent_launch_prompt().unwrap().to_owned();
        app.agent_launch = None;
        prompt
    };
    h.state_mut().page = crate::Page::Workbench;
    h.run_steps(2);
    assert_eq!(command(&h), "general");
    assert_eq!(prompt(&mut h, &folder.path), "Notes");
    let next = crate::Navigation::Open(project.clone(), project.path.clone());
    h.state_mut().next = Some(next);
    h.run_steps(4);
    assert_eq!(h.state().workspace.as_ref(), Some(&project.path));
    assert_eq!(command(&h), "of the repository");
    assert_eq!(prompt(&mut h, &project.path), "Own. Notes");
    // A chat is named by the agent of the workspace it is open in.
    let chat = ruca_sessions::Uuid::new_v4();
    let tabs = h.state_mut().benches.entry(project.path.clone());
    tabs.or_default()
        .reveal(Tab::Conversation(chat, String::new()));
    assert_eq!(h.state().chat_project(chat), Some(&*project.path));
    assert_eq!(h.state().chat_project(ruca_sessions::Uuid::new_v4()), None);
    Ok(())
}

#[test]
fn a_local_script_and_command_are_kept_and_trusted_only_as_they_were_read() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = repository(&mut h, root.path(), "repo")?;
    let store = h.state().store.clone();
    let yaml = |archive: &str| {
        let text = format!("issueCommand: shared\nscripts:\n  archive: {archive}\n");
        std::fs::write(project.path.join("orca.yaml"), text)
    };
    yaml("echo bye")?;
    let key = &*project.path.to_string_lossy();
    open(&mut h, &project);
    assert_eq!(own(&mut h).archive.text(), Some("echo bye"));
    assert_eq!(own(&mut h).issue.text(), Some("shared"));
    // As ticking Always for this script does. The CLI sets a command meanwhile.
    (own(&mut h).archive.always, own(&mut h).archive.dirty) = (true, true);
    (own(&mut h).issue.always, own(&mut h).issue.dirty) = (true, true);
    store.set_issue_command(&project.path, Some("of the CLI".into()))?;
    close(&mut h);
    let settings = &h.state().settings;
    assert_eq!(settings.archive_scripts[key], "echo bye");
    assert!(settings.local_archive.is_empty());
    assert_eq!(settings.issue_commands[key], "shared");
    // Only what was edited on the page was written, and what was not read is not trusted.
    let command = |h: &Window| {
        let command = h.state().store.repo_settings(&project.path);
        command.unwrap().issue_command
    };
    assert_eq!(command(&h).as_deref(), Some("of the CLI"));
    open(&mut h, &project);
    assert_eq!(own(&mut h).issue.text(), Some("of the CLI"));
    assert!(own(&mut h).archive.always && !own(&mut h).issue.always);
    let ctx = h.ctx.clone();
    h.state_mut().leave_project_page(&ctx);
    yaml("echo other")?;
    open(&mut h, &project);
    assert!(!own(&mut h).archive.always);

    own(&mut h).archive.local = Some(" ".into());
    own(&mut h).archive.dirty = true;
    h.get_by_label("Save").click();
    h.run_steps(2);
    let said = h.state_mut().error.take().unwrap_or_default();
    assert!(said.contains("Enter a local script"), "{said}");
    own(&mut h).archive.local = Some("echo local\n".into());
    own(&mut h).issue.local = Some("own {{artifact_url}}".into());
    (own(&mut h).issue.dirty, own(&mut h).issue.typed) = (true, true);
    save(&mut h);
    assert_eq!(h.state().settings.local_archive[key], "echo local");
    assert!(h.state().settings.archive_scripts.is_empty());
    assert!(h.state().settings.issue_commands.is_empty());
    assert_eq!(command(&h).as_deref(), Some("own {{artifact_url}}"));

    // A project that is removed leaves nothing for one that is added there later.
    h.state_mut().prompt = Some(Prompt::RemoveProject(project.clone()));
    h.run_steps(2);
    h.get_by_label("Remove").click();
    h.run_steps(3);
    assert!(h.state().prompt.is_none());
    assert_eq!(h.state().error, None);
    let settings = &h.state().settings;
    assert!(settings.local_archive.is_empty() && settings.project_rules.is_empty());
    store.add(&project.path)?;
    assert_eq!(command(&h), None);
    Ok(())
}

#[test]
fn the_searches_find_every_row_of_a_project_s_page_and_land_on_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    h.set_size(egui::vec2(1280.0, 900.0));
    let project = repository(&mut h, root.path(), "repo")?;
    let team = ruca_workspace::canonical_path(root.path())?;
    let group = h.state().store.create_group("Team", None, Some(&team))?;
    let store = h.state().store.clone();
    store.move_group_project(&project.path, Some(&group.id), None)?;
    h.state_mut().groups = store.groups()?;
    let found = |h: &Window, project: &Project, wanted: &str| {
        let mut found = found(wanted);
        found.retain(|(of, _)| of.has(h.state(), project));
        found.into_iter().map(|(_, name)| name).collect::<Vec<_>>()
    };
    let ctx = h.ctx.clone();
    // A plain folder has no more than it can use.
    let folder = h.state().projects[0].clone();
    let whole = FOR_ALL.len() + FOR_GIT.len() + 1;
    for (project, count) in [(&project, whole), (&folder, FOR_ALL.len())] {
        let rows: Vec<_> = rows(h.state(), project).collect();
        assert_eq!(rows.len(), count);
        for (name, _) in rows {
            let app = h.state_mut();
            app.open_project_setting(&ctx, project.clone(), name);
            h.run_steps(2);
            let landed = matches!(&h.state().settings_target, Some((_, Some(_))));
            assert!(landed, "{name}");
            assert!(found(&h, project, &name.to_lowercase()).contains(&name));
        }
    }
    assert!(found(&h, &folder, "draft by default").is_empty());
    assert_eq!(found(&h, &folder, "source control agent"), [AGENT]);
    assert!(found(&h, &project, "").is_empty());

    h.state_mut().open_settings(&ctx, None);
    h.state_mut().leave_project_page(&ctx);
    h.state_mut().settings_search = "archive".into();
    h.run_steps(3);
    h.get_by_label(ARCHIVE_TITLE).click();
    h.run_steps(3);
    let page = h.state().settings_project.as_ref().unwrap();
    assert_eq!(page.project.path, project.path);
    Ok(())
}

#[test]
fn a_save_that_is_refused_changes_nothing_and_keeps_what_was_edited() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = repository(&mut h, root.path(), "repo")?;
    open(&mut h, &project);
    let page = own(&mut h);
    (page.rules.draft, page.dirty) = (Some(true), true);
    page.issue.local = Some("own".into());
    (page.issue.dirty, page.issue.typed, page.issue.always) = (true, true, true);
    let base = |h: &mut Window, base: &str| {
        h.state_mut().settings_project.as_mut().unwrap().base = base.into();
        h.get_by_label("Save").click();
        project_saved(h);
        h.state_mut().error.take()
    };
    assert!(base(&mut h, "no-such-branch").is_some());
    let command = |h: &Window| {
        let command = h.state().store.repo_settings(&project.path);
        command.unwrap().issue_command
    };
    let settings = &h.state().settings;
    assert!(settings.project_rules.is_empty() && settings.issue_commands.is_empty());
    assert_eq!(command(&h), None);
    assert!(own(&mut h).dirty && own(&mut h).issue.dirty && own(&mut h).issue.typed);
    assert_eq!(base(&mut h, ""), None);
    let settings = &h.state().settings;
    assert_eq!(settings.pull_defaults(Some(&project.path)), (true, false));
    assert_eq!(
        settings.issue_commands.values().collect::<Vec<_>>(),
        ["own"]
    );
    assert_eq!(command(&h).as_deref(), Some("own"));
    Ok(())
}

#[test]
fn a_group_s_setup_is_the_group_s_and_its_review_this_window_s() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = repository(&mut h, root.path(), "repo")?;
    let team = ruca_workspace::canonical_path(root.path())?;
    std::fs::write(team.join("orca.yaml"), "scripts:\n  setup: echo shared\n")?;
    let store = h.state().store.clone();
    let id = store.create_group("Team", None, Some(&team))?.id;
    store.move_group_project(&project.path, Some(&id), None)?;
    h.state_mut().groups = store.groups()?;
    let offered = |h: &Window| {
        let setup = GroupSetup::read(&h.state().store, &h.state().settings, &id);
        let choice = setup.unwrap().choice();
        choice.map(|choice| (choice.script, choice.run))
    };
    assert_eq!(offered(&h), Some(("echo shared".to_owned(), false)));
    h.set_size(egui::vec2(1280.0, 6000.0));
    open(&mut h, &project);
    h.get_by_label("Both").click();
    h.run_steps(2);
    let field = h.get_by_label("Local folder group setup");
    field.focus();
    h.run_steps(1);
    let typed = egui::Event::Text("echo local".into());
    h.input_mut().events.push(typed);
    h.run_steps(2);
    save(&mut h);
    let both = "echo shared\n\necho local".to_owned();
    assert_eq!(offered(&h), Some((both.clone(), false)));
    // Only the review: a script that the CLI sets meanwhile stays, and is asked about.
    let always = h.get_all_by_label("Always for this script").last().unwrap();
    always.click();
    h.run_steps(2);
    let group = own(&mut h).group.as_ref().unwrap();
    assert!(group.dirty && !group.typed);
    save(&mut h);
    assert_eq!(offered(&h), Some((both, true)));
    let other = Some((CommandSource::LocalOnly, "of the CLI"));
    store.set_group_setup(&id, other, RunPolicy::RunByDefault)?;
    assert_eq!(offered(&h), Some(("of the CLI".to_owned(), false)));
    Ok(())
}

/// The CLI and a paired device can write both, and a text field draws nothing for these.
#[test]
fn a_local_text_shows_the_characters_its_field_hides() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = repository(&mut h, root.path(), "repo")?;
    let store = h.state().store.clone();
    store.set_issue_command(&project.path, Some("echo \u{202e}bye".into()))?;
    h.set_size(egui::vec2(1280.0, 6000.0));
    open(&mut h, &project);
    h.get_by_label("This command has hidden characters:");
    h.get_by_label("echo ⟨U+202E⟩bye");
    own(&mut h).issue.local = Some("echo bye\r\nagain".into());
    h.run_steps(2);
    assert!(h.query_by_label_contains("hidden characters").is_none());
    Ok(())
}

#[test]
fn trust_and_unsaved_edits_end_with_a_project_that_the_cli_removed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let project = repository(&mut h, root.path(), "repo")?;
    let key = project.path.to_string_lossy().into_owned();
    let app = h.state_mut();
    let settings = &mut app.settings;
    for trusted in [
        &mut settings.setup_scripts,
        &mut settings.archive_scripts,
        &mut settings.issue_commands,
    ] {
        trusted.insert(key.clone(), "echo".into());
    }
    let group = crate::settings::scripts::group_key("team");
    settings.setup_scripts.insert(group.clone(), "echo".into());
    let page = app.project_page(project.clone());
    app.unsaved_projects.push(page);
    app.refresh(None);
    assert_eq!(app.settings.setup_scripts.len(), 2);
    assert_eq!(app.settings.issue_commands.len(), 1);
    assert_eq!(app.unsaved_projects.len(), 1);

    app.store.remove(&project.path)?;
    app.refresh(None);
    let settings = &app.settings;
    assert_eq!(settings.setup_scripts.keys().collect::<Vec<_>>(), [&group]);
    assert!(settings.archive_scripts.is_empty() && settings.issue_commands.is_empty());
    assert!(app.unsaved_projects.is_empty());
    Ok(())
}

use super::*;
use crate::chat::Chat;
use egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::chat::codex::Selection;
use std::{fs, io, os::unix::fs::PermissionsExt, path::Path};

type Window = Harness<'static, Chat>;

/// A program that stands in for an agent and runs `script` in the profile.
pub(crate) fn agent(path: &Path, script: &str) -> io::Result<Program> {
    fs::write(path, format!("#!/bin/sh\n{script}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    Ok(Program {
        executable: path.to_owned(),
        env: vec![],
    })
}

/// macOS can take many seconds to check a script before its first run.
pub(crate) fn wait<S>(h: &mut Harness<'static, S>, done: impl Fn(&Harness<'static, S>) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while !done(h) {
        assert!(Instant::now() < deadline, "the agent's answer never showed");
        std::thread::sleep(Duration::from_millis(20));
        h.run_steps(1);
    }
    h.run_steps(3);
}

fn window(sessions: &Store, path: &Path, provider: Provider, stand_in: Program) -> Window {
    let (store, cwd) = (sessions.clone(), path.to_owned());
    let chat = Chat {
        pinned: true,
        loaded: true,
        provider,
        providers: Some(vec![provider]),
        ..Default::default()
    };
    let mut width = "comfortable".to_owned();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1040., 680.))
        .build_ui_state(
            move |ui, pane: &mut Chat| pane.show(ui, &store, &cwd, &mut width, None),
            chat,
        );
    h.ctx
        .data_mut(|d| d.insert_temp(super::stand_in(), stand_in));
    h.run_steps(3);
    h
}

fn open(h: &mut Window) {
    h.get_by_role_and_label(Role::ComboBox, "Chat model")
        .click();
    h.run_steps(3);
}

fn source(provider: Provider) -> Source {
    Source {
        provider,
        program: None,
        bound: None,
        effort_of: None,
    }
}

#[test]
fn an_open_picker_shows_what_the_agent_answers_outside_the_workspace() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let (state, project) = (dir.path().join("state"), dir.path().join("project"));
    let sessions = Store::at(&state)?;
    let root = &state.join("sessions");
    fs::create_dir(&project)?;
    let stand_in = agent(
        &root.join("opencode"),
        "[ \"$1\" = models ] || exit 1
         echo asked >> asked; until [ -f go ]; do sleep 0.05; done; echo local/next; echo Local/Other",
    )?;
    let mut h = window(&sessions, &project, Provider::OpenCode, stand_in);
    assert!(!root.join("asked").exists());
    open(&mut h);
    h.get_by_label("Asking the agent for its models…");
    fs::write(root.join("go"), "")?;
    wait(&mut h, |h| h.query_by_label("local/next").is_some());
    h.get_by_label("Local/Other").click();
    h.run_steps(4);
    assert_eq!(h.state().model.as_deref(), Some("Local/Other"));
    open(&mut h);
    h.get_by_label("local/next");
    assert_eq!(fs::read_to_string(root.join("asked"))?, "asked\n");
    // OpenCode would run a project's plugins there.
    assert_eq!(fs::read_dir(&project)?.count(), 0);
    Ok(())
}

#[test]
fn a_failing_agent_leaves_the_built_in_models() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let sessions = Store::at(&root.join("state"))?;
    let stand_in = agent(&root.join("claude"), "echo nonsense; exit 1")?;
    let mut h = window(&sessions, root, Provider::Claude, stand_in);
    open(&mut h);
    h.get_by_label("Sonnet");
    wait(&mut h, |h| !source(Provider::Claude).offer(&h.ctx).asking);
    h.get_by_label("Sonnet").click();
    h.run_steps(4);
    assert_eq!(h.state().model.as_deref(), Some("sonnet"));
    open(&mut h);
    h.state_mut().model_query = "claude-next".into();
    h.run_steps(3);
    h.get_by_label("Use “claude-next”").click();
    h.run_steps(4);
    assert_eq!(h.state().model.as_deref(), Some("claude-next"));
    Ok(())
}

#[test]
fn copilot_s_models_and_efforts_are_offered_and_kept_for_the_chat() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let sessions = Store::at(&root.join("state"))?;
    let mut stand_in = agent(&root.join("copilot"), "")?;
    fs::write(
        &stand_in.executable,
        include_bytes!("../../../../ruca-sessions/tests/fixtures/copilot.py"),
    )?;
    let home = root.join("home");
    fs::create_dir(&home)?;
    stand_in.env = vec![
        ("COPILOT_HOME".into(), home.to_str().unwrap().into()),
        ("KEEPS_SESSIONS".into(), "1".into()),
    ];
    let mut h = window(&sessions, root, Provider::Copilot, stand_in);
    let effort = |h: &Window| {
        h.query_by_role_and_label(Role::ComboBox, "Reasoning effort")
            .map(|picker| picker.value().unwrap())
    };
    assert_eq!(effort(&h), None);
    open(&mut h);
    h.get_by_label("Asking the agent for its models…");
    wait(&mut h, |h| h.query_by_label("Deep").is_some());
    h.get_by_label("Deep").click();
    h.run_steps(4);
    assert_eq!(h.state().model.as_deref(), Some("deep"));
    // Its first session is removed in the background, and the stand-in always has the same ID.
    wait(&mut h, |_| {
        !home.join("session-state").read_dir().unwrap().any(|_| true)
    });
    assert_eq!(effort(&h).as_deref(), Some("Reasoning effort"));
    h.get_by_role_and_label(Role::ComboBox, "Reasoning effort")
        .click();
    wait(&mut h, |h| h.query_by_label("High").is_some());
    h.get_by_label("High").click();
    h.run_steps(4);
    assert_eq!(effort(&h).as_deref(), Some("Effort · High"));

    // In a conversation both are stored, and read again.
    let chats = sessions.chats()?;
    let id = chats.create(root, Provider::Copilot)?;
    let chat = h.state_mut();
    chat.current = Some(id);
    chat.change_model(
        &sessions,
        Provider::Copilot,
        Some(Some("deep".into())),
        None,
    )?;
    chat.change_model(
        &sessions,
        Provider::Copilot,
        None,
        Some(Selection {
            model: Some("deep".into()),
            effort: Some("high".into()),
            fast: false,
        }),
    )?;
    let mut reopened = Chat::of(id);
    reopened.load(&sessions, root)?;
    assert_eq!(reopened.model.as_deref(), Some("deep"));
    assert_eq!(reopened.reasoning.effort.as_deref(), Some("high"));
    Ok(())
}

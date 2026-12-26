use crate::chat::{
    Chat,
    model_lists::{
        stand_in,
        tests::{agent, wait},
    },
};
use eframe::egui::{
    self,
    accesskit::{Role, Toggled},
};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::{
    Store,
    chat::{Provider, codex::Selection, model_list::Program},
};
use std::{io, path::Path};

type Window = Harness<'static, Chat>;

/// A Claude of which only Fable has the fast mode, and Haiku has nothing to choose. Its models are
/// the built-in ones in their order, so that no row moves under a test's click when it answers.
pub(crate) fn claude(path: &Path) -> io::Result<Program> {
    let levels = r#""supportsEffort":true,"supportedEffortLevels":["low","high","max"]"#;
    agent(
        path,
        &format!(
            r#"read -r line; echo '{{"type":"control_response","response":{{"subtype":"success","request_id":"ruca-models","response":{{"models":[{{"value":"default",{levels},"supportsFastMode":true}},{{"value":"fable","displayName":"Fable",{levels},"supportsFastMode":true}},{{"value":"opus","displayName":"Opus",{levels}}},{{"value":"sonnet","displayName":"Sonnet",{levels}}},{{"value":"haiku","displayName":"Haiku"}}]}}}}}}'; cat > /dev/null"#
        ),
    )
}

fn window(sessions: &Store, path: &Path, mut chat: Chat) -> io::Result<Window> {
    let (store, cwd) = (sessions.clone(), path.to_owned());
    chat.provider = Provider::Claude;
    chat.providers = Some(vec![Provider::Claude]);
    let mut width = "comfortable".to_owned();
    let mut h = Harness::builder()
        .with_size(egui::vec2(1040., 680.))
        .build_ui_state(
            move |ui, pane: &mut Chat| pane.show(ui, &store, &cwd, &mut width, None),
            chat,
        );
    let claude = claude(&path.join("claude"))?;
    h.ctx.data_mut(|d| d.insert_temp(stand_in(), claude));
    h.run_steps(3);
    Ok(h)
}

fn open(h: &mut Window, picker: &str) {
    h.get_by_role_and_label(Role::ComboBox, picker).click();
    h.run_steps(3);
}

fn choose(h: &mut Window, picker: &str, value: &str) {
    open(h, picker);
    h.get_by_label(value).click();
    h.run_steps(4);
}

fn effort(h: &Window) -> String {
    h.get_by_role_and_label(Role::ComboBox, "Reasoning effort")
        .value()
        .unwrap()
}

fn picked(h: &Window) -> (Option<&str>, bool) {
    let reasoning = &h.state().reasoning;
    (reasoning.effort.as_deref(), reasoning.fast)
}

/// Whether Fast mode in the open menu is on, and whether it can be changed.
fn fast(h: &Window) -> (bool, bool) {
    let node = h.get_by_role_and_label(Role::CheckBox, "Fast mode");
    let node = node.accesskit_node();
    (node.toggled() == Some(Toggled::True), !node.is_disabled())
}

#[test]
fn fast_mode_is_offered_only_for_a_model_that_has_it_and_ends_with_it() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let sessions = Store::at(&dir.path().join("state"))?;
    let draft = Chat {
        pinned: true,
        loaded: true,
        ..Default::default()
    };
    let mut h = window(&sessions, dir.path(), draft)?;
    // Its default model takes an effort, and no fast mode, whatever Claude says of it.
    assert_eq!(effort(&h), "Reasoning effort");
    open(&mut h, "Reasoning effort");
    h.get_by_label("Choose a model to use fast mode.");
    assert_eq!(fast(&h), (false, false));
    // Only the levels Claude named.
    wait(&mut h, |h| h.query_by_label("Extra high").is_none());
    assert_eq!(fast(&h), (false, false));
    h.get_by_label("Max").click();
    h.run_steps(4);
    assert_eq!(effort(&h), "Effort · Max");

    choose(&mut h, "Chat model", "Fable");
    assert_eq!(picked(&h), (None, false));
    open(&mut h, "Reasoning effort");
    wait(&mut h, |h| fast(h).1);
    h.get_by_label_contains("draws from usage credits");
    h.get_by_label("Fast mode").click();
    h.run_steps(4);
    choose(&mut h, "Reasoning effort", "High");
    assert_eq!(picked(&h), (Some("high"), true));
    assert_eq!(effort(&h), "Effort · High · Fast");

    // Another model starts without either, and so does the first one again.
    choose(&mut h, "Chat model", "Opus");
    assert_eq!(picked(&h), (None, false));
    open(&mut h, "Reasoning effort");
    wait(&mut h, |h| {
        h.query_by_label("Claude names no fast mode for this model.")
            .is_some()
    });
    assert_eq!(fast(&h), (false, false));
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    choose(&mut h, "Chat model", "Fable");
    assert_eq!(effort(&h), "Reasoning effort");
    choose(&mut h, "Chat model", "Haiku");
    open(&mut h, "Reasoning effort");
    wait(&mut h, |h| {
        h.query_by_label("This model has no effort levels.")
            .is_some()
    });
    Ok(())
}

#[test]
fn nothing_in_the_composer_s_row_stands_on_the_pickers() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let sessions = Store::at(&dir.path().join("state"))?;
    let chats = sessions.chats()?;
    let id = chats.create(dir.path(), Provider::Claude)?;
    let longest = Selection {
        model: Some("fable".into()),
        effort: Some("xhigh".into()),
        fast: true,
    };
    chats.pick_codex(Some(id), &longest)?;
    chats.set_permission(id, Some("ask"))?;
    let mut h = window(&sessions, dir.path(), Chat::of(id))?;
    h.state_mut().restarts = true;
    let mut noted = 0;
    let mut lines = std::collections::BTreeSet::new();
    for width in 200..=900 {
        h.state_mut().context = Some(ruca_sessions::chat::context_usage::ContextUsage {
            used: 50_000,
            window: 200_000,
        });
        h.set_size(egui::vec2(width as f32, 680.));
        h.run_steps(3);
        let picker = |name: &'static str| h.query_by_role_and_label(Role::ComboBox, name);
        let note = h.query_by_label("Changed: restarts on next message");
        noted += note.iter().count();
        // At some widths without the note or the effort.
        let row = [
            h.query_by_label("Attach images"),
            h.query_by_label("Ask for approval"),
            h.query_by_label("Goal"),
            h.query_by_label("Plan"),
            note,
            picker("Chat model"),
            picker("Reasoning effort"),
            Some(h.get_by_label_contains("% used")),
            h.query_by_label("Send"),
        ];
        let row: Vec<_> = row.into_iter().flatten().map(|node| node.rect()).collect();
        assert!(row.len() > 6, "{width}: {row:?}");
        // From side to side of the card, as the text.
        let mut card = h.ctx.screen_rect();
        let text = h.get_by_role(Role::MultilineTextInput).rect();
        card.set_left(text.left() - 0.5);
        card.set_right(text.right() + 0.5);
        for (at, rect) in row.iter().enumerate() {
            let alone = row[..at]
                .iter()
                .all(|other| !other.shrink(0.5).intersects(*rect));
            assert!(alone && card.contains_rect(*rect), "{width}: {row:?}");
        }
        let (first, last) = (row[0].center().y, row[row.len() - 1].center().y);
        lines.insert(last > first + 20.0);
    }
    // On one line where there is room.
    assert!(noted > 3 && lines.len() == 2);
    Ok(())
}

#[test]
fn a_claude_that_does_not_answer_is_not_said_to_have_no_fast_mode() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let sessions = Store::at(&dir.path().join("state"))?;
    let chats = sessions.chats()?;
    let id = chats.create(dir.path(), Provider::Claude)?;
    chats.options(id, Some(Some("fable".into())), None)?;
    let mut h = window(&sessions, dir.path(), Chat::of(id))?;
    let failing = agent(&dir.path().join("failing"), "exit 1")?;
    h.ctx.data_mut(|d| d.insert_temp(stand_in(), failing));
    open(&mut h, "Reasoning effort");
    wait(&mut h, |h| {
        h.query_by_label("Claude did not say whether this model has a fast mode.")
            .is_some()
    });
    // It takes an effort all the same.
    assert_eq!(fast(&h), (false, false));
    h.get_by_label("Extra high");
    Ok(())
}

#[test]
fn a_chat_keeps_both_and_a_fast_mode_no_longer_offered_can_be_turned_off() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let sessions = Store::at(&dir.path().join("state"))?;
    let chats = sessions.chats()?;
    let id = chats.create(dir.path(), Provider::Claude)?;
    chats.options(id, Some(Some("fable".into())), None)?;
    let mut h = window(&sessions, dir.path(), Chat::of(id))?;
    open(&mut h, "Reasoning effort");
    wait(&mut h, |h| fast(h).1);
    h.get_by_label("Fast mode").click();
    h.run_steps(4);
    choose(&mut h, "Reasoning effort", "Low");
    assert_eq!(h.state().error, None);
    let stored = || -> io::Result<_> {
        let options = chats.options(id, None, None)?;
        Ok((options.model, options.reasoning_effort, options.fast))
    };
    let given = |model: &str, fast| (Some(model.to_owned()), Some("low".to_owned()), fast);
    assert_eq!(stored()?, given("fable", true));
    drop(h);
    let h = window(&sessions, dir.path(), Chat::of(id))?;
    assert_eq!(effort(&h), "Effort · Low · Fast");
    drop(h);

    // Claude had a fast mode for Opus once.
    let pick = Selection {
        model: Some("opus".into()),
        effort: Some("low".into()),
        fast: true,
    };
    chats.pick_codex(Some(id), &pick)?;
    let mut h = window(&sessions, dir.path(), Chat::of(id))?;
    // A narrow composer has it in the model's menu.
    h.set_size(egui::vec2(300., 680.));
    h.run_steps(3);
    assert!(
        h.query_by_role_and_label(Role::ComboBox, "Reasoning effort")
            .is_none()
    );
    open(&mut h, "Chat model");
    wait(&mut h, |h| {
        h.query_by_label("Claude names no fast mode for this model.")
            .is_some()
    });
    assert_eq!(fast(&h), (true, true));
    h.get_by_label("Fast mode").click();
    h.run_steps(4);
    assert_eq!(stored()?, given("opus", false));
    Ok(())
}

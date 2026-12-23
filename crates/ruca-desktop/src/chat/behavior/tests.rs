use super::*;
use crate::{
    chat::{Provider, composer},
    state::Settings,
};
use egui_kittest::{Harness, kittest::Queryable};
use std::io;

#[test]
fn a_profile_saved_before_keeps_what_its_chat_did() {
    let read = |json: &str| {
        serde_json::from_str::<Settings>(json)
            .unwrap()
            .chat_behavior
    };
    let old = read("{}");
    assert_eq!(old, Behavior::default());
    assert_eq!(old.permission.mode(), "full-access");
    assert!(old.scroll_on_send && old.mark_new && old.markdown && old.continue_button);
    assert!(old.link_previews && old.opened_pulls);
    assert!(!old.continue_limits && !old.compact_idle);
    // A mode of a later version is not taken for Full access, and nothing else is lost.
    let newer = read(r#"{"chat_behavior":{"permission":"later","mark_new":false}}"#);
    assert_eq!(newer.permission, Permission::Ask);
    assert!(!newer.mark_new && newer.markdown);
    for mode in Permission::ALL {
        let saved = serde_json::to_string(&mode).unwrap();
        assert_eq!(saved, format!("\"{}\"", mode.mode()));
        assert_eq!(serde_json::from_str::<Permission>(&saved).unwrap(), mode);
    }
}

#[test]
fn a_new_chat_takes_the_permission_until_one_is_picked_for_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let path = h.state().workspace.clone().unwrap();
    h.state_mut().open_chat_draft(path.clone());
    h.run_steps(3);
    h.get_by_label("Full access");
    h.state_mut().settings.chat_behavior.permission = Permission::Ask;
    h.run_steps(3);
    // A mode picked for this chat stays when the setting changes again.
    h.get_by_label("Ask for approval").click();
    h.run_steps(3);
    h.get_by_label("Accept edits").click();
    h.run_steps(3);
    h.state_mut().settings.chat_behavior.permission = Permission::FullAccess;
    h.run_steps(3);
    h.get_by_label("Accept edits");
    h.state_mut().settings.chat_behavior.permission = Permission::Ask;
    // A launch's own choice, the agent's settings among them, is not replaced.
    h.state_mut().open_chat_draft(path.clone()).start_with(
        Provider::Claude,
        None,
        None,
        String::new(),
    );
    h.run_steps(3);
    h.get_by_label("Agent settings");
    assert!(h.query_by_label("Ask for approval").is_none());
    Ok(())
}

#[test]
fn markdown_is_drawn_plain_with_the_setting_off() {
    for markdown in [false, true] {
        let mut h = Harness::new_ui_state(
            move |ui, text: &mut String| {
                let id = egui::Id::new("message");
                composer::show(
                    ui,
                    id,
                    text,
                    true,
                    composer::Field::QueueEdit,
                    false,
                    markdown,
                );
            },
            "# Plan\n**bold** `code`".to_owned(),
        );
        h.run_steps(2);
        let fonts: std::collections::HashSet<_> = h
            .output()
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if text.galley.job.text.starts_with("# Plan") => {
                    Some(&text.galley.job.sections)
                }
                _ => None,
            })
            .flatten()
            .map(|section| format!("{:?}", section.format.font_id))
            .collect();
        assert!(!fonts.is_empty());
        assert_eq!(fonts.len() > 1, markdown, "{fonts:?}");
        assert_eq!(h.state(), "# Plan\n**bold** `code`");
    }
}

#[test]
fn the_settings_search_finds_each_and_the_page_changes_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.run_steps(3);
    for (wanted, label) in [
        ("ask for approval", PERMISSION),
        ("position", SCROLL),
        ("unread", MARK_NEW),
        ("unfurl", LINK_PREVIEWS),
        ("pull request card", OPENED_PULLS),
        ("rich text", MARKDOWN),
        ("continue in terminal", CONTINUE),
        ("usage limit", CONTINUE_LIMITS),
        ("prompt cache", COMPACT_IDLE),
        #[cfg(not(windows))]
        ("environment", crate::chat::shell_variables::LABEL),
    ] {
        h.state_mut().settings_search = wanted.into();
        h.run_steps(3);
        // The first is the search's row, above or left of the page's.
        let row = h.get_all_by_label(label).next().unwrap();
        row.click();
        h.run_steps(3);
        assert!(
            matches!(&h.state().settings_target, Some((name, Some(_))) if name == label),
            "{label}"
        );
    }
    h.state_mut().settings_search.clear();
    h.run_steps(20);
    for label in [CONTINUE, LINK_PREVIEWS, OPENED_PULLS] {
        h.get_by_label(label).scroll_to_me();
        h.run_steps(20);
        h.get_by_label(label).click();
        h.run_steps(2);
    }
    assert_eq!(
        h.state().settings.chat_behavior,
        Behavior {
            continue_button: false,
            link_previews: false,
            opened_pulls: false,
            ..Default::default()
        }
    );
    Ok(())
}

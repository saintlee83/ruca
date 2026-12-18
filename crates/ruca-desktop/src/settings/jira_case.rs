use super::*;
use egui_kittest::kittest::Queryable;
use std::io;

#[test]
fn jira_key_case_can_be_found_selected_and_restored_from_settings() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = crate::tests::window(tmp.path())?;
    assert!(!h.state().settings.jira_uppercase_key);
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, Some(Pane::General));
    h.state_mut().settings_search = "branch naming".into();
    h.run_steps(4);
    h.get_by_label("Jira issue key case").click();
    h.run_steps(12);
    assert_eq!(h.state().settings_pane, Pane::Git);
    h.get_by_label("Uppercase key").click();
    h.run_steps(4);
    assert!(h.state().settings.jira_uppercase_key);
    h.state_mut().save_state(&ctx);
    let (state, locked) = crate::state::Saved::load(h.state().store.profile_dir());
    assert!(!locked && state.settings.jira_uppercase_key);
    h.get_by_label("Lowercase").click();
    h.run_steps(3);
    assert!(!h.state().settings.jira_uppercase_key);
    Ok(())
}

use crate::chat::Chat;
use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::Store;
use std::io;

#[test]
fn a_failure_is_one_notice_whose_details_and_retry_stand_under_its_first_line() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = Store::at(root.path())?;
    let cwd = root.path().to_owned();
    let mut width = "comfortable".to_owned();
    let chat = Chat {
        error: Some("The message was not sent.\nexit status 1".into()),
        stalled: true,
        ..Default::default()
    };
    let mut h = Harness::builder()
        .with_size(egui::vec2(420.0, 600.0))
        .build_ui_state(
            move |ui, chat: &mut Chat| chat.show(ui, &sessions, &cwd, &mut width, None),
            chat,
        );
    h.run_steps(4);
    let said = h.get_by_label("The message was not sent.").rect();
    let (close, details) = (h.get_by_label("Dismiss"), h.get_by_label("Details"));
    assert!(close.rect().left() > said.right() && close.rect().right() < 420.0);
    assert!(details.rect().top() >= said.bottom());
    h.get_by_label("Retry");
    h.get_by_label("Copy error");
    let whole = "The message was not sent.\nexit status 1";
    assert!(h.query_by_label(whole).is_none());
    details.click();
    h.run_steps(4);
    h.get_by_label(whole);
    h.get_by_label("Dismiss").click();
    h.run_steps(4);
    assert!(h.state().error.is_none() && h.query_by_label(whole).is_none());

    // Details that were left open have nothing to add to one short line.
    h.state_mut().error = Some("Too many turns.".into());
    h.run_steps(4);
    assert_eq!(h.get_all_by_label("Too many turns.").count(), 1);

    // One endless line does not push the message box away. What was cut is under Details.
    let long = "x".repeat(20_000);
    h.state_mut().error = Some(long.clone());
    h.state_mut().error_details = false;
    h.run_steps(4);
    h.get_by_label(&long[..300]);
    h.get_by_label("Details").click();
    h.run_steps(4);
    h.get_by_label(&long);
    assert!(h.get_by_label("Dismiss").rect().top() > 0.0);
    h.get_by_role(egui::accesskit::Role::MultilineTextInput);
    Ok(())
}

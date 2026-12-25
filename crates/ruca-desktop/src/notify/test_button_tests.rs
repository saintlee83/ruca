use super::*;
use crate::state::Settings;
use egui_kittest::{Harness, kittest::Queryable};

fn sent(settings: Settings) -> Vec<String> {
    let mut h = Harness::new_ui(move |ui| {
        test_button(ui, &settings);
        crate::toast::show(ui.ctx(), &mut None, false);
    });
    h.run_steps(2);
    SENT.take();
    h.get_by_label("Send test notification").click();
    h.run_steps(3);
    #[cfg(target_os = "macos")]
    assert_eq!(h.query_by_label_contains(REFUSED).is_some(), REFUSES.get());
    SENT.take()
}

#[test]
fn a_test_notification_is_sent_only_when_notifications_are_shown() {
    let with = |notifications| Settings {
        notifications,
        ..Default::default()
    };
    let text = "This is a test notification from Ruca.";
    assert_eq!(sent(with(true)), [text]);
    assert!(sent(with(false)).is_empty());
    #[cfg(target_os = "macos")]
    {
        REFUSES.set(true);
        assert!(sent(with(true)).is_empty());
        // Tests can share a thread.
        REFUSES.set(false);
    }
}

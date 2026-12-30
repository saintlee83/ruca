use super::*;

#[test]
fn the_clipboard_lease_expires_or_is_released_on_quit() {
    let (stop, rx) = mpsc::channel();
    let (sent, ack) = mpsc::channel();
    let t = Ticket {
        ctx: egui::Context::default(),
        stop: rx,
        sent,
        began: Instant::now(),
    };
    assert!(t.still_wanted().is_ok());
    let before = Instant::now();
    let end = t.published();
    assert!(ack.try_recv().is_ok());
    assert!(end >= before + Duration::from_secs(60));
    assert!(!t.over(end, Duration::ZERO));
    assert!(t.over(before, Duration::ZERO));
    stop.send(()).unwrap();
    assert!(t.over(end, Duration::ZERO));
}

#[test]
fn listing_and_cancelling_do_not_copy_a_key() -> io::Result<()> {
    use egui_kittest::{Harness, kittest::Queryable};
    use ruca_sessions::chat::{Provider, bots::Role};
    let tmp = tempfile::tempdir()?;
    let store = Store::at(&tmp.path().join("profile"))?;
    let chats = store.chats()?;
    let bot = chats.register_bot(
        tmp.path(),
        Provider::Claude,
        Role {
            name: "Local".into(),
            purpose: "Fixture".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    chats.save_prompt(bot, "test", "Check")?;
    let trigger = chats.register_event_trigger(bot, "test", "webhook.call", None, false)?;
    let key = serde_json::from_value(store.generate_webhook_key()?["keyId"].clone())?;
    chats.register_webhook(trigger, key)?;
    let mut h = Harness::builder()
        .with_size(egui::vec2(720., 560.))
        .build_ui_state(
            move |ui, state: &mut Webhooks| state.show(ui, &store),
            Webhooks::default(),
        );
    h.run_steps(3);
    assert!(h.state().found.is_none());
    h.get_by_label("Show local webhooks").click();
    h.run_steps(3);
    crate::job::calm::settle(&mut h);
    h.get_by_label("Copy signing key…").click();
    h.run_steps(4);
    h.get_by_label("Copy this webhook’s signing key?");
    assert!(h.query_by_label_contains("whsec_").is_none());
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().lease.is_none() && h.state().ask.is_none());
    assert!(h.state().message.is_none());
    Ok(())
}

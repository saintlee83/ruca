use super::*;
use egui_kittest::kittest::Queryable;

#[test]
fn plugin_settings_explain_local_scope_without_opening_the_selected_link() -> std::io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut h = crate::tests::window(temp.path())?;
    let ctx = h.ctx.clone();
    h.state_mut()
        .open_settings(&ctx, Some(crate::settings::Pane::Plugins));
    h.run_steps(3);
    assert!(h.query_by_label("Local only").is_none());
    let private = temp.path().join("private-link-name");
    h.state_mut().remote.file = Some(private.clone());
    h.run_steps(4);
    h.get_by_label("Local only");
    h.get_by_label_contains("This page manages plugins on this computer.");
    assert!(h.query_by_label_contains("private-link-name").is_none());
    assert!(h.state().remote.pending.is_none() && h.state().remote.reply.is_none());
    assert!(!private.exists());
    h.state_mut().remote = Remote::default();
    h.run_steps(2);
    assert!(h.query_by_label("Local only").is_none());
    Ok(())
}

type Window = egui_kittest::Harness<'static, Remote>;

fn remote_window() -> Window {
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(870., 720.))
        .build_state(
            |ctx, remote: &mut Remote| remote.show(ctx),
            Remote {
                open: true,
                ..Remote::default()
            },
        );
    h.run_steps(3);
    h
}

fn select_link(h: &mut Window) {
    h.state_mut()
        .destination(PathBuf::from("private-test-link"), None);
    h.run_steps(4);
    assert!(h.query_by_label("Request tab…").is_none());
    h.state_mut().host_key = Some("not-for-display".to_owned());
    h.run_steps(3);
    h.get_by_label_contains("Selected host · Direct");
    assert!(h.query_by_label_contains("private-test-link").is_none());
    assert!(h.query_by_label_contains("not-for-display").is_none());
}

fn press(h: &mut Window, label: &str) {
    h.get_by_label(label).click_accesskit();
    h.run_steps(4);
}

fn fill(h: &mut Window, label: &str, value: &str) {
    h.get_by_label(label).focus();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(egui::Event::Text(value.to_owned()));
    h.run_steps(3);
}

#[test]
fn changing_destination_and_cancelling_forget_the_previous_response() {
    let mut h = remote_window();
    select_link(&mut h);
    press(&mut h, "Plugin panel…");
    let old = h.state().fields;
    let route = h.state().route_field;
    fill(&mut h, "Plugin ID", "sample.tools");
    fill(&mut h, "Panel ID", "review");
    let (tx, receiver) = oneshot::channel();
    h.state_mut().pending = Some(Pending {
        receiver,
        submitted: None,
    });
    h.run_steps(3);
    press(&mut h, "Cancel request");
    assert!(tx.is_closed());
    let (tx, receiver) = oneshot::channel();
    h.state_mut().pending = Some(Pending {
        receiver,
        submitted: None,
    });
    assert!(
        tx.send(Ok(("old".into(), Display::Decision("Stale decision"))))
            .is_ok()
    );
    h.state_mut().ssh = "first".to_owned();
    h.state_mut()
        .destination(PathBuf::from("new-private-file"), None);
    h.run_steps(4);
    assert!(h.state().host_key.is_none() && h.state().ssh.is_empty());
    assert_ne!(old, h.state().fields);
    assert_ne!(route, h.state().route_field);
    assert!(h.query_by_label("Stale decision").is_none());
    assert!(h.query_by_label("Read panel").is_none());
    assert!(h.query_by_label_contains("new-private-file").is_none());
}

#[test]
fn a_form_edit_discards_the_previous_panel_and_its_pending_request() {
    let mut h = remote_window();
    select_link(&mut h);
    press(&mut h, "Plugin panel…");
    fill(&mut h, "Plugin ID", "sample.tools");
    fill(&mut h, "Panel ID", "review");
    let sample = serde_json::json!({
        "id":"1","ok":true,"_meta":{"runtimeId":"demo"},
        "result":{"title":"Sample report","panelId":"review",
            "content":{"type":"Text","text":"All checks done"}}
    });
    let panel = ruca_plugins::panels::decode_shared(&sample, "sample.tools", "review").unwrap();
    h.state_mut().reply = Some(Ok(Display::Panel(panel)));
    h.run_steps(4);
    h.get_by_label("All checks done");
    fill(&mut h, "Panel ID", "b");
    assert!(h.state().reply.is_none());
    assert!(h.query_by_label("All checks done").is_none());
    let (tx, receiver) = oneshot::channel();
    h.state_mut().pending = Some(Pending {
        receiver,
        submitted: None,
    });
    fill(&mut h, "Plugin ID", "s");
    assert!(tx.is_closed());
    assert!(h.state().pending.is_none());
}

#[test]
fn the_tab_preview_is_local_editable_and_shows_the_destination_before_sending() {
    let mut h = remote_window();
    select_link(&mut h);
    press(&mut h, "Request tab…");
    fill(&mut h, "Workspace on the host", "/work/reports");
    fill(&mut h, "HTTPS address", "https://EXAMPLE.invalid:443/check");
    press(&mut h, "Review request");
    h.get_by_label("https://example.invalid/check");
    h.get_by_label_contains("Send to Selected host · Direct");
    h.get_by_label("Send request");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(h.state().pending.is_none());
    assert!(h.state().reply.is_none());
    press(&mut h, "Edit request");
    press(&mut h, "Request a blank tab");
    press(&mut h, "Review request");
    h.get_by_label("Blank tab");
    assert!(h.query_by_label_contains("example.invalid").is_none());
    press(&mut h, "Clear");
    assert!(h.state().pending.is_none());
    assert!(h.query_by_label("Send request").is_none());
    assert!(h.state().has_destination());
}

#[test]
fn a_changed_ssh_route_and_a_small_window_do_not_reuse_an_old_form() {
    let mut h = remote_window();
    h.set_size(egui::vec2(450., 420.));
    h.state_mut().destination(
        PathBuf::from("private-link"),
        Some(("Demo".into(), "demo-key".into(), Some("demo-host".into()))),
    );
    h.run_steps(6);
    h.get_by_label_contains("Demo · SSH");
    for label in ["Status", "Accounts", "Request tab…", "Plugin panel…"] {
        let rect = h.get_by_label(label).rect();
        assert!(h.ctx.screen_rect().contains_rect(rect), "{label} {rect:?}");
    }
    press(&mut h, "Bot memory…");
    h.get_by_label("Bot ID");
    fill(&mut h, "SSH host (optional)", "2");
    assert!(h.query_by_label("Bot ID").is_none());
    assert!(h.state().selected.is_none());
    assert_eq!(h.state().host_key.as_deref(), Some("demo-key"));
}

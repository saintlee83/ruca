use super::*;
use crate::remote::{
    Pending,
    tests::{Window, fill, press, remote_window},
};
use egui_kittest::kittest::Queryable;

fn verified() -> Review {
    Review {
        runtime: "selected".into(),
        route: String::new(),
        binding: [4; 32],
        checked: (Instant::now(), SystemTime::now()),
    }
}

fn send(h: &mut Window, receipt: Receipt) {
    let (tx, receiver) = oneshot::channel();
    h.state_mut().pending = Some(Pending {
        receiver,
        submitted: None,
    });
    assert!(tx.send(Ok(("key".into(), Display::Clone(receipt)))).is_ok());
    h.run_steps(4);
}

fn window() -> Window {
    let mut h = remote_window();
    h.set_size(egui::vec2(390., 360.));
    h.state_mut().host_key = Some("key".into());
    h.state_mut().cloning = Some(Dialog::default());
    h.run_steps(4);
    fill(
        &mut h,
        "Repository source",
        "https://example.invalid/team/tools.git",
    );
    fill(&mut h, "Destination parent", "/projects/개발");
    fill(&mut h, "New folder name", "tools");
    press(&mut h, "Review clone");
    h.get_by_label("Checking host support…");
    assert!(h.query_by_label("Clone on this host").is_none());
    h
}

#[test]
fn a_project_clone_needs_a_valid_public_source_and_an_explicit_child_name() {
    let mut form = Dialog {
        source: "https://example.invalid/team/repo".into(),
        parent: "/projects".into(),
        name: "repo".into(),
        ..Default::default()
    };
    assert!(form.options().is_some());
    for raw in [
        "",
        "/other",
        "..",
        "../repo",
        ".git",
        "repo/child",
        "back\\slash",
        "unsafe\u{202e}name",
    ] {
        form.name = raw.into();
        assert!(form.options().is_none());
    }
    form.name = "valid".into();
    for raw in [
        "https://guest@example.invalid/private",
        "https://example.invalid/a?key=test",
        "unapproved-relative",
        "git@example.invalid:repo",
    ] {
        form.source = raw.into();
        assert!(form.options().is_none());
    }
}

#[test]
fn cancelling_a_project_clone_waits_for_a_receipt_and_can_report_a_late_success() {
    let mut h = window();
    send(&mut h, Receipt::Approved(verified()));
    h.get_by_label("/projects/개발");
    h.get_by_label("tools");
    assert!(h.query_by_label("Repository source").is_none());
    press(&mut h, "Clone on this host");
    let (cancel, mut cancelled) = oneshot::channel();
    let Step::Running(sender) = &mut h.state_mut().cloning.as_mut().unwrap().step else {
        panic!("not running")
    };
    *sender = Some(cancel);
    let (tx, receiver) = oneshot::channel();
    h.state_mut().pending = Some(Pending {
        receiver,
        submitted: None,
    });
    h.run_steps(3);
    press(&mut h, "Cancel clone");
    assert!(!tx.is_closed());
    cancelled.try_recv().expect("one cancellation request");
    h.get_by_label_contains("confirm cancellation");
    assert!(h.query_by_label("Cancel clone").is_none());
    let receipt = Receipt::Finished(Outcome::Cloned {
        repo_id: "internal-id".into(),
    });
    assert!(tx.send(Ok(("key".into(), Display::Clone(receipt)))).is_ok());
    h.run_steps(4);
    h.get_by_label("Project registered on host");
    assert!(h.query_by_label_contains("internal-id").is_none());
    assert!(h.query_by_label_contains("Clone cancelled").is_none());
}

#[test]
fn expired_reviews_and_route_changes_retire_the_selected_destination() {
    let mut h = window();
    let mut proof = verified();
    proof.checked.1 -= std::time::Duration::from_secs(60);
    send(&mut h, Receipt::Approved(proof));
    h.get_by_label_contains("review expired");
    assert!(h.query_by_label("Clone on this host").is_none());
    press(&mut h, "Edit details");
    press(&mut h, "Review clone");
    send(&mut h, Receipt::Approved(verified()));
    h.get_by_label("Clone on this host");
    h.state_mut().destination(
        "other".into(),
        Some(("other".into(), "next".into(), Some("ssh-host".into()))),
    );
    h.run_steps(4);
    assert!(h.query_by_label_contains("/projects/개발").is_none());
    assert!(h.query_by_label("Clone on this host").is_none());
    assert!(h.state().cloning.is_none());
}

#[test]
fn changing_the_reviewed_link_is_distinct_from_an_unconfirmed_transfer() {
    let mut h = window();
    send(&mut h, Receipt::Approved(verified()));
    press(&mut h, "Clone on this host");
    h.state_mut()
        .cloning
        .as_mut()
        .unwrap()
        .receive(Err(CHANGED));
    h.run_steps(4);
    h.get_by_label(CHANGED);
    assert!(h.query_by_label(UNCERTAIN).is_none());
    press(&mut h, "Edit details");
    h.get_by_label("Review clone");
}

#[test]
fn losing_a_result_after_confirmation_does_not_report_a_refusal_or_cancellation() {
    let mut h = window();
    send(&mut h, Receipt::Approved(verified()));
    press(&mut h, "Clone on this host");
    let (tx, receiver) = oneshot::channel();
    h.state_mut().pending = Some(Pending {
        receiver,
        submitted: None,
    });
    drop(tx);
    h.run_steps(4);
    h.get_by_label(UNCERTAIN);
    h.get_by_label("Check projects");
    assert!(h.query_by_label_contains("Clone cancelled").is_none());
    assert!(h.query_by_label("Clone on this host").is_none());
}

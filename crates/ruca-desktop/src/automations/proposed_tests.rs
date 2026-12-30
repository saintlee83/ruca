//! What the command line wrote, as the user reads it before the switch. No agent is started.
use super::*;
use egui_kittest::kittest::Queryable;
use ruca_sessions::chat::schedule::{
    Options, Precheck,
    local::{Save, Target, Timing},
};

type Window = egui_kittest::Harness<'static, Desktop>;

fn read_again(h: &mut Window) {
    // As the page does by itself every 5 seconds.
    h.state_mut().automations.read_at = Instant::now().checked_sub(Duration::from_secs(6));
    settled(h);
}

fn save(h: &Window, action: Save<'_>, prompt: &str) -> io::Result<Schedule> {
    let options = Options {
        precheck: Some(Precheck {
            command: "check --all".into(),
            timeout_seconds: 60,
        }),
        ..Default::default()
    };
    h.state().sessions.chats()?.save_schedule(
        action,
        Target::Workspace {
            cwd: h.state().workspace.as_deref().unwrap(),
            provider: Provider::Codex,
        },
        "Mor\u{202E}ning",
        prompt,
        Timing::Interval(3600),
        Some(options),
    )
}

fn press(h: &mut Window, label: &str) {
    h.get_by_label(label).scroll_to_me();
    h.run_steps(4);
    h.get_by_label(label).click();
    h.run_steps(4);
}

#[test]
fn all_that_would_run_is_read_before_the_switch() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    h.state_mut().page = crate::Page::Automations;
    settled(&mut h);
    assert!(h.query_by_label("Mor⟨U+202E⟩ning").is_none());
    let made = save(&h, Save::Propose(None), "Look at \u{2066}the build")?;
    let now = |h: &Window| -> Schedule {
        let chats = h.state().sessions.chats().unwrap();
        chats.schedule_by_id(made.id).unwrap()
    };
    // The page shows it without a restart.
    read_again(&mut h);
    h.get_by_label("Not switched on");
    press(&mut h, "Mor⟨U+202E⟩ning");
    let folder = h.state().workspace.clone().unwrap();
    for text in [
        "Created from the command line, not switched on yet.",
        "Every hour",
        &folder.display().to_string(),
        "Codex",
        "The agent's own settings",
        "check --all",
        "Look at ⟨U+2066⟩the build",
    ] {
        assert!(h.query_all_by_label(text).next().is_some(), "{text}");
    }
    let below = h.get_by_label("Look at ⟨U+2066⟩the build").rect().bottom();
    assert!(h.get_by_label("Switch on").rect().top() > below);

    // Changed after it was read: the click switches nothing on.
    let changed = save(&h, Save::Propose(Some(&made)), "Delete it")?;
    press(&mut h, "Switch on");
    settled(&mut h);
    assert!(!now(&h).enabled);
    h.get_by_label_contains("The automation changed.");
    assert!(changed.proposed.is_some());
    h.get_by_label("Delete it");
    // Nor once the page shows the new text, which may have come just before the click.
    assert!(h.query_by_label("Switch on").is_none());
    let notice = "It changed while you read it. Read it again from the start.";
    assert_eq!(h.query_all_by_label(notice).count(), 2);
    press(&mut h, "Read it again");
    assert!(h.query_by_label(notice).is_none());
    press(&mut h, "Switch on");
    settled(&mut h);
    let on = now(&h);
    assert!(on.enabled && on.proposed.is_none());
    assert!(h.query_by_label("Switch on").is_none());

    // Changed again, it is off again.
    save(&h, Save::Propose(Some(&on)), "Delete all")?;
    read_again(&mut h);
    h.get_by_label("Changed from the command line, not switched on since.");
    h.get_by_label("Delete all");
    let mine = h.state().sessions.chats()?;
    mine.switch_on_proposed(&now(&h), &h.state().automations.began.clone().unwrap().1)?;
    read_again(&mut h);
    assert!(h.query_by_label("Permissions").is_none());

    // In the smallest window too, all of it is within reach.
    let far = format!("Look{}Delete some", "\n".repeat(50));
    save(&h, Save::Propose(Some(&now(&h))), &far)?;
    h.set_size(egui::vec2(380., 240.));
    read_again(&mut h);
    for text in [
        "check --all",
        "Look\n⟨49 empty lines⟩\nDelete some",
        "Switch on",
    ] {
        h.get_by_label(text).scroll_to_me();
        h.run_steps(4);
        let at = h.get_by_label(text).rect();
        assert!(at.left() >= 0. && at.right() <= 380., "{text} {at:?}");
        assert!(at.top() >= 0. && at.bottom() <= 240., "{text} {at:?}");
    }
    Ok(())
}

#[test]
fn a_gap_does_not_move_the_rest_out_of_view() {
    let plain = "One\n\n\n  two   three";
    assert_eq!(whole(plain), plain);
    let far = format!("One{}  Delete it", "\n".repeat(10_000));
    assert_eq!(whole(&far), "One\n⟨9999 empty lines⟩\n  Delete it");
    // Neither blanks that wrap nor ones that Unicode does not call blank.
    for blank in [' ', '\u{3000}', '\u{2800}'] {
        let far = format!("One{}Delete it", blank.to_string().repeat(500));
        assert_eq!(whole(&far), "One\n⟨500 blank characters⟩\nDelete it");
    }
    assert!(whole(&"\u{200B}\n".repeat(9)).starts_with("⟨U+200B⟩"));
}

#[test]
fn automation_deletion_always_names_the_job_even_after_an_old_skip_choice() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    h.state_mut().page = crate::Page::Automations;
    h.state_mut()
        .settings
        .skipped_confirmations
        .push(DELETE_KEY.to_owned());
    let made = save(&h, Save::Create { enabled: false }, "Read report")?;
    read_again(&mut h);
    let chats = h.state().sessions.chats()?;
    for action in ["Cancel", "Delete"] {
        h.get_by_label("Mor⟨U+202E⟩ning").click_secondary();
        h.run_steps(3);
        h.get_by_label("Delete").click();
        h.run_steps(4);
        h.get_by_label("Delete automation?");
        h.get_by_label_contains("“Mor⟨U+202E⟩ning” stops running");
        assert!(h.query_by_label("Don't ask again").is_none());
        assert!(chats.schedule_by_id(made.id).is_ok());
        press(&mut h, action);
        assert_eq!(chats.schedule_by_id(made.id).is_ok(), action == "Cancel");
    }
    Ok(())
}

#[test]
fn an_automation_names_the_stored_copy_before_removing_it() -> io::Result<()> {
    use ruca_sessions::chat::copies::{Changes, Upload};
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    h.set_size(egui::vec2(1050.0, 920.0));
    h.state_mut().page = crate::Page::Automations;
    let chats = h.state().sessions.chats()?;
    let job = chats.save_schedule_with_files(
        Save::Create { enabled: false },
        Target::Workspace {
            cwd: h.state().workspace.as_deref().unwrap(),
            provider: Provider::Codex,
        },
        ("Read report", "Review"),
        Timing::Interval(3600),
        None,
        Some(Changes {
            keep: &[],
            attach: &[Upload {
                name: "brief.txt".to_owned(),
                bytes: std::sync::Arc::from(&b"copy"[..]),
            }],
        }),
    )?;
    read_again(&mut h);
    press(&mut h, "Read report");
    h.get_by_label("brief.txt · 4 B");
    press(&mut h, "Edit");
    h.get_by_label("Remove brief.txt from this automation")
        .click_accesskit();
    h.run_steps(4);
    h.get_by_label("Remove this saved copy?");
    h.get_by_label_contains("“brief.txt”");
    assert!(h.query_by_label("Don't ask again").is_none());
    h.get_by_label("Keep copy").click_accesskit();
    h.run_steps(4);
    assert!(h.query_by_label("Remove this saved copy?").is_none());
    h.get_by_label("Remove brief.txt from this automation")
        .click_accesskit();
    h.run_steps(4);
    h.get_by_label("Remove copy").click_accesskit();
    h.run_steps(4);
    assert!(
        h.query_by_label("Remove brief.txt from this automation")
            .is_none()
    );
    // The edit has not been saved. Leaving the editor keeps the copy.
    press(&mut h, "Cancel");
    assert_eq!(chats.read_copy(&job.files[0])?, b"copy");
    Ok(())
}

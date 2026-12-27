use super::*;
use crate::{Page, tests::window};
use egui_kittest::{Harness, kittest::Queryable};
use std::io;

type Window<'a> = Harness<'a, Desktop>;

fn trouble(h: &Window<'_>, name: &str, what: What) -> Trouble {
    Trouble {
        schedule: Uuid::new_v4(),
        name: name.into(),
        // As a bot has it, which on Windows is not as Ruca writes a workspace's.
        workspace: std::fs::canonicalize(h.state().workspace.as_ref().unwrap()).unwrap(),
        run: Uuid::new_v4(),
        what,
    }
}

fn tell(h: &mut Window<'_>, troubles: &[Trouble]) {
    let ctx = h.ctx.clone();
    h.state_mut().automation_troubles(&ctx, troubles.to_vec());
    h.run_steps(3);
}

fn pause(h: &mut Window<'_>, reason: PauseReason, since: u64) {
    let ctx = h.ctx.clone();
    let pause = Pause { reason, since };
    h.state_mut().automations_paused(&ctx, Some(pause));
    h.run_steps(3);
}

/// The titles of the notices in the window.
fn said(h: &Window<'_>) -> Vec<String> {
    toast::said(&h.ctx)
}

const FAILED: What = What::NotStarted { again: false };

#[test]
fn a_stop_of_all_automations_is_said_on_every_page_with_the_way_to_go_on() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let chats = h.state().sessions.chats()?;
    pause(&mut h, PauseReason::Operator, 1);
    assert!(said(&h).is_empty(), "the user chose that");
    h.state_mut().page = Page::Workbench;
    pause(&mut h, PauseReason::UncleanHostDeath, 2);
    h.get_by_label_contains("Ruca ended unexpectedly");
    h.get_by_label("Close").click();
    h.run_steps(3);
    // The next pass does not bring it back.
    pause(&mut h, PauseReason::UncleanHostDeath, 2);
    assert!(said(&h).is_empty());

    let file = h.state().store.profile_dir().join("sessions/chats.sqlite3");
    let stop = "INSERT INTO scheduler_pause(id,since_ms,reason) VALUES(1,3,'unclean_host_death')";
    let db = rusqlite::Connection::open(file).unwrap();
    db.execute(stop, []).unwrap();
    pause(&mut h, PauseReason::UncleanHostDeath, 3);
    h.get_by_label("Resume automations").click();
    h.run_steps(3);
    assert_eq!(chats.scheduler_status()?, None);
    assert!(said(&h).is_empty());
    assert!(h.state().page == Page::Workbench);

    // The user paused them since the card came: they stay so, and the page says it.
    db.execute(stop, []).unwrap();
    pause(&mut h, PauseReason::UncleanHostDeath, 4);
    chats.pause_scheduler()?;
    h.get_by_label("Resume automations").click();
    h.run_steps(3);
    let reason = chats.scheduler_status()?.map(|pause| pause.reason);
    assert_eq!(reason, Some(PauseReason::Operator));
    assert!(h.state().page == Page::Automations);
    chats.resume_scheduler_state()?;
    h.state_mut().page = Page::Workbench;

    pause(&mut h, PauseReason::UncleanHostDeath, 5);
    h.get_by_label("Show automations").click();
    h.run_steps(3);
    assert!(h.state().page == Page::Automations);
    // Someone resumed them elsewhere.
    pause(&mut h, PauseReason::UncleanHostDeath, 6);
    let ctx = h.ctx.clone();
    h.state_mut().automations_paused(&ctx, None);
    assert!(said(&h).is_empty());
    Ok(())
}

#[test]
fn a_run_that_could_not_start_is_told_once_and_leads_to_its_automation() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let audit = trouble(&h, "Audit", FAILED);
    tell(&mut h, std::slice::from_ref(&audit));
    h.get_by_label_contains("“Audit” could not start.");
    h.get_by_label("Show").click();
    h.run_steps(3);
    assert!(h.state().page == Page::Automations);
    assert_eq!(h.state().automations.selected, Some(audit.schedule));
    // The same run at the next pass, and the next runs that fail alike.
    tell(&mut h, std::slice::from_ref(&audit));
    let again = Trouble {
        run: Uuid::new_v4(),
        what: What::NotStarted { again: true },
        ..audit.clone()
    };
    tell(&mut h, std::slice::from_ref(&again));
    assert!(said(&h).is_empty());
    // It worked in between.
    let anew = Trouble {
        run: Uuid::new_v4(),
        ..audit.clone()
    };
    tell(&mut h, &[anew]);
    assert_eq!(said(&h), ["An automation could not start"]);
    // The next one hangs: that is other news.
    let hangs = Trouble {
        run: Uuid::new_v4(),
        what: What::StillWorks { since_ms: now_ms() },
        ..audit.clone()
    };
    tell(&mut h, &[hangs]);
    assert_eq!(said(&h), ["An automation waits"]);

    // A click on its notification.
    h.state_mut().page = Page::Workbench;
    h.state_mut().automations.selected = None;
    let target = (audit.workspace.clone(), ThreadKey::Chat(audit.schedule));
    assert!(h.state_mut().open_notified(target));
    assert_eq!(h.state().automations.selected, Some(audit.schedule));
    Ok(())
}

#[test]
fn several_become_one_notice_and_a_run_that_waited_leaves_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let since_ms = now_ms() - 2 * 3_600_000;
    let waits = trouble(&h, "Digest", What::StillWorks { since_ms });
    tell(&mut h, std::slice::from_ref(&waits));
    // The notice stays, so it tells no age.
    let due = format!("“Digest” is due since {}", runs::stamp(since_ms));
    h.get_by_label_contains(&due);
    let names = ["A", "B", "C"].map(|name| trouble(&h, name, FAILED));
    let all: Vec<_> = std::iter::once(waits).chain(names.clone()).collect();
    tell(&mut h, &all);
    assert_eq!(said(&h), ["4 automations need a look"]);
    h.get_by_label_contains("“Digest”, “A”, “B” and 1 more");
    // Its last run ended, and the next takes as long: that is said once a day.
    let next = Trouble {
        run: Uuid::new_v4(),
        ..all[0].clone()
    };
    let now: Vec<_> = std::iter::once(next).chain(names).collect();
    tell(&mut h, &now);
    assert_eq!(said(&h), ["3 automations need a look"]);

    // The switches that keep a failed run quiet.
    let muted = h.state().workspace.clone().unwrap();
    let muted = muted.to_str().unwrap().to_owned();
    toast::dismiss(&h.ctx, NEWS);
    h.state_mut().settings.muted_workspaces.push(muted);
    let quiet = trouble(&h, "Quiet", FAILED);
    tell(&mut h, &[quiet]);
    h.state_mut().settings.muted_workspaces.clear();
    h.state_mut().settings.notify_complete = false;
    let quiet = trouble(&h, "Quiet", FAILED);
    tell(&mut h, &[quiet]);
    assert!(said(&h).is_empty());
    Ok(())
}

#[test]
fn a_window_behind_others_sends_one_notification_for_a_pass() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let troubles = [trouble(&h, "A", FAILED), trouble(&h, "B", FAILED)];
    let pause = Pause {
        reason: PauseReason::UncleanHostDeath,
        since: 1,
    };
    let app = h.state_mut();
    let sent = || notify::SENT.take();
    sent();
    for (focused, count) in [(false, 1), (true, 0)] {
        let input = egui::RawInput {
            focused,
            ..Default::default()
        };
        app.automations.news = News::default();
        let _ = egui::Context::default().run(input.clone(), |ctx| {
            app.automation_troubles(ctx, troubles.to_vec());
        });
        assert_eq!(sent().len(), count);
        let _ = egui::Context::default().run(input, |ctx| {
            app.automations_paused(ctx, Some(pause));
        });
        assert_eq!(sent().len(), count);
    }
    Ok(())
}

#[test]
fn a_notice_shows_the_start_of_a_long_name_and_what_it_hides() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let h = window(root.path())?;
    let name = format!("Nightly\u{202e}{}", "x".repeat(150));
    let long = trouble(&h, &name, FAILED);
    let shown = format!("“Nightly⟨U+202E⟩{}…” could not start.", "x".repeat(45));
    assert!(words(std::slice::from_ref(&long)).1.starts_with(&shown));
    let all = [long, trouble(&h, "A", FAILED)];
    assert!(words(&all).1.starts_with("“Nightly⟨U+202E⟩xxx"));
    Ok(())
}

#[test]
fn one_that_cannot_be_read_is_told_once() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let run = Dispatch {
        schedule: Uuid::new_v4(),
        slot_ms: 1,
        event: None,
        chat: None,
        error: Some("Unknown agent".into()),
    };
    let app = h.state_mut();
    let why = unread(&app.sessions.chats()?, &run);
    app.automation_unread(why.clone());
    let said = app.error.take().unwrap();
    assert!(said.contains("cannot start: Unknown agent."), "{said}");
    app.automation_unread(why.clone());
    assert_eq!(app.error, None);
    // It was mended, and broke again.
    app.automation_unread(None);
    app.automation_unread(why);
    assert_eq!(app.error, Some(said));
    let started = Dispatch {
        chat: Some(Uuid::new_v4()),
        ..run
    };
    assert_eq!(unread(&app.sessions.chats()?, &started), None);
    Ok(())
}

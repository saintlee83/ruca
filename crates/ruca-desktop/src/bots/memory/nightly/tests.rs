//! The nightly tidy-up in a real window, with a script in the agent's place.
#![cfg(unix)]
use super::*;
use crate::bots::memory::{
    tests::click,
    tidy::tests::{BEFORE, answer, texts, until, window},
};
use eframe::egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use std::fs;

const DAY: u64 = 24 * 60 * 60 * 1000;

#[test]
fn it_waits_until_the_computer_has_been_awake_for_a_while() {
    let mut nightly = Nightly::default();
    let (now, wall) = (Instant::now(), SystemTime::now());
    let mut after = |awake: u64, asleep: u64| {
        let awake = Duration::from_secs(awake);
        nightly.settled(now + awake, wall + awake + Duration::from_secs(asleep))
    };
    assert!(!after(0, 0));
    assert!(!after(119, 0));
    assert!(after(120, 0));
    // It slept for an hour, then woke for a moment twice.
    assert!(!after(150, 3600));
    assert!(!after(180, 3600));
    assert!(!after(210, 7200));
    assert!(!after(329, 7200));
    assert!(after(330, 7200));
}

fn night(h: &mut crate::bots::tests::Window, at: u64) {
    let ctx = h.ctx.clone();
    h.state_mut().tidy_up_at(&ctx, at);
}

/// Lets the run end as the frame loop does, which never starts one in a test.
fn ended(h: &mut crate::bots::tests::Window) {
    until(h, |h| {
        let run = &h.state().bot_list.nightly.run;
        run.is_none()
    });
}

#[test]
fn a_night_s_changes_are_reviewed_and_undone_together() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, bot) = window(root.path())?;
    let tomorrow = crate::sidebar::now_ms() + DAY;
    // Off: nothing starts, however late it is.
    night(&mut h, tomorrow);
    ended(&mut h);
    assert!(!root.path().join("args").exists());

    until(&mut h, |h| h.query_by_label("Memory upkeep").is_some());
    h.get_by_label("Memory upkeep").click_accesskit();
    until(&mut h, |h| h.query_by_label("Not tidied yet.").is_some());
    let proposal = answer(&h, bot);
    let one = proposal.replace(",{\"kind\":\"drop\"", "],\"x\":[{\"kind\":\"drop\"");
    assert_ne!(one, proposal);
    // An answer that breaks a rule changes nothing, and its owner is told why.
    fs::write(root.path().join("answer"), one)?;
    night(&mut h, tomorrow);
    ended(&mut h);
    assert_eq!(texts(&h, bot), BEFORE);
    let error = h.state_mut().error.take().unwrap();
    h.run_steps(2);
    assert!(error.contains("Zebra") && error.contains("can’t be used"));
    until(&mut h, |h| {
        h.query_by_label_contains("The last tidy-up failed")
            .is_some()
    });
    // It is not tried again that night.
    fs::remove_file(root.path().join("args"))?;
    fs::write(root.path().join("answer"), proposal)?;
    night(&mut h, tomorrow + 1);
    ended(&mut h);
    assert!(!root.path().join("args").exists());

    night(&mut h, tomorrow + 2 * DAY);
    ended(&mut h);
    let args = fs::read_to_string(root.path().join("args"))?;
    assert!(args.contains("--tools\n\n--permission-mode\ndontAsk"));
    // One fact in four may go: the merge fits, forgetting another does not.
    let tidied = ["Indent with tabs", "Old office", "Ship every Friday"];
    assert_eq!(texts(&h, bot), tidied);
    assert!(h.state_mut().error.take().is_some());
    h.run_steps(2);
    until(&mut h, |h| {
        h.query_by_label_contains("1 change was left out").is_some()
    });
    click(&mut h, "Review");
    assert!(h.query_by_label("Forgot: Friday is ship day").is_some());
    click(&mut h, "Undo tidy-up");
    assert_eq!(texts(&h, bot), tidied);
    click(&mut h, "Undo all of it");
    until(&mut h, |h| h.query_by_label_contains("· Undone").is_some());
    assert_eq!(texts(&h, bot), BEFORE);
    assert!(
        h.query_by_role_and_label(Role::Button, "Undo tidy-up")
            .is_none()
    );
    Ok(())
}

#[test]
fn a_custom_command_is_never_run_at_night() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, bot) = window(root.path())?;
    h.state().sessions.chats()?.set_tidy_up(bot, true)?;
    let args = root.path().join("args");
    let settings = &mut h.state_mut().settings;
    settings.source_control_agent = crate::review::custom_command::CHOICE.into();
    settings.source_control_command = format!("'{}'", root.path().join("bin/claude").display());
    fs::write(root.path().join("answer"), answer(&h, bot))?;
    let tomorrow = crate::sidebar::now_ms() + DAY;
    night(&mut h, tomorrow);
    assert!(h.state().bot_list.nightly.run.is_none());
    until(&mut h, |h| {
        h.query_by_label_contains("does not run while the Source Control agent is a custom")
            .is_some()
    });
    assert!(!args.exists());
    // It still proposes changes when the owner asks for them.
    click(&mut h, "Tidy up");
    until(&mut h, |h| h.query_by_label("Proposed changes").is_some());
    assert_eq!(fs::read_to_string(&args)?, "\n");
    // The night stays owed until there is an agent Ruca can limit.
    h.state_mut().settings.source_control_agent.clear();
    night(&mut h, tomorrow);
    ended(&mut h);
    assert!(fs::read_to_string(&args)?.contains("--tools\n\n--permission-mode\ndontAsk"));
    assert_ne!(texts(&h, bot), BEFORE);
    Ok(())
}

#[test]
fn closing_ruca_ends_the_run_and_says_so() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, bot) = window(root.path())?;
    let chats = h.state().sessions.chats()?;
    chats.set_tidy_up(bot, true)?;
    night(&mut h, crate::sidebar::now_ms() + DAY);
    let pids = root.path().join("pids");
    until(&mut h, |_| pids.exists());
    // Leaving Settings ends only a tidy-up the owner started there.
    h.state_mut().page = crate::Page::Workbench;
    h.run_steps(3);
    assert!(h.state().bot_list.nightly.run.is_some());
    eframe::App::on_exit(h.state_mut(), None);
    let pid = fs::read_to_string(&pids)?;
    let pid = pid.split_whitespace().next().unwrap().parse().unwrap();
    // SAFETY: signal 0 only asks whether the process exists.
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0);
    let error = chats.tidy_up(bot)?.error.unwrap();
    assert!(error.starts_with("Ruca was closed"), "{error}");
    assert_eq!(texts(&h, bot), BEFORE);
    Ok(())
}

use super::Notifications;
use crate::{
    Desktop,
    bots::{
        Ask, HOME, Preferences,
        tests::{pressed, setup},
    },
    egui,
};
use egui_kittest::kittest::Queryable;
use ruca_sessions::{Uuid, chat::Provider};
use std::{
    io,
    time::{Duration, Instant},
};

/// Whether a look at the chats has news: behind other windows, it asks for the user's attention.
fn news(app: &mut Desktop) -> bool {
    let past = Instant::now() - Duration::from_secs(5);
    app.polled_at = past;
    app.chat_watch.0 = Some(past);
    let input = egui::RawInput {
        focused: false,
        ..Default::default()
    };
    let shown = egui::Context::default().run(input, |ctx| app.poll_sessions(ctx));
    shown.viewport_output.values().any(|view| {
        view.commands
            .iter()
            .any(|command| matches!(command, egui::ViewportCommand::RequestUserAttention(_)))
    })
}

#[test]
fn a_switch_off_keeps_that_news_of_the_bots_chats_runs_and_group_answers_quiet() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, a, _, zebra, alpine) = setup(root.path())?;
    let app = h.state_mut();
    // Nothing is shown on this computer: the switches decide before that.
    app.settings.notifications = false;
    let chats = app.sessions.chats()?;
    let chat = || chats.create(&a, Provider::Claude);
    let (plain, run, answer) = (chat()?, chat()?, chat()?);
    let home = chats.open_bot_thread(zebra, HOME)?;
    let other = chats.open_bot_thread(alpine, HOME)?;
    let db = rusqlite::Connection::open(root.path().join("profile/sessions/chats.sqlite3"))
        .map_err(io::Error::other)?;
    db.execute(
        "INSERT INTO bot_work(chat,bot,title,created) VALUES(?,?,'Nightly',1)",
        [run.to_string(), zebra.to_string()],
    )
    .map_err(io::Error::other)?;
    db.execute(
        "INSERT INTO bot_group_chats VALUES('room','group',?,'generation',?)",
        [zebra.to_string(), answer.to_string()],
    )
    .map_err(io::Error::other)?;
    let mut at = app.chat_watch.1;
    let mut end = |app: &mut Desktop, chat: Uuid, state: &str| {
        if state == "asking" {
            db.execute(
                "INSERT INTO chat_asks(item,chat,session,created,label,state) VALUES(?,?,'s',1,'Bash','pending')",
                [Uuid::new_v4().to_string(), chat.to_string()],
            )
        } else {
            at += 1;
            db.execute(
                "INSERT INTO turns(chat,session,state,prompt,created,finished) VALUES(?,?,?,'Go',5,?)",
                rusqlite::params![chat.to_string(), Uuid::new_v4().to_string(), state, at],
            )
        }
        .unwrap();
        news(app)
    };
    assert!(!news(app));
    for state in ["completed", "failed", "asking"] {
        assert!(end(app, home, state), "{state}");
    }
    for (state, set) in [
        (
            "completed",
            Notifications {
                task_complete: false,
                ..Default::default()
            },
        ),
        (
            "failed",
            Notifications {
                could_not_finish: false,
                ..Default::default()
            },
        ),
        (
            "asking",
            Notifications {
                needs_permission: false,
                ..Default::default()
            },
        ),
    ] {
        app.settings.bots.set_notifications(zebra, set);
        for chat in [home, run, answer] {
            for news in ["completed", "failed", "asking"] {
                assert_eq!(
                    end(app, chat, news),
                    news != state,
                    "{news} without {state}"
                );
            }
        }
        assert!(end(app, plain, state) && end(app, other, state), "{state}");
    }
    // Muted, none of its news does, and its switches are as they were once it is not.
    let set = Notifications {
        muted: true,
        ..Default::default()
    };
    app.settings.bots.set_notifications(zebra, set);
    for news in ["completed", "failed", "asking"] {
        assert!(!end(app, home, news), "{news}");
        assert!(end(app, other, news), "{news}");
    }
    // The switch for every agent wins over the bot's own.
    app.settings
        .bots
        .set_notifications(zebra, Notifications::default());
    assert!(app.settings.bots.notifications.is_empty());
    app.settings.notify_complete = false;
    assert!(!end(app, home, "completed"));
    Ok(())
}

#[test]
fn the_editor_sets_a_bots_notifications_and_cancel_leaves_them() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, _, _, zebra, alpine) = setup(root.path())?;
    let ctx = h.ctx.clone();
    for (button, on) in [("Cancel", true), ("Save", false)] {
        h.state_mut().bot_action(&ctx, Ask::Edit(zebra));
        h.run_steps(4);
        if button == "Cancel" {
            // Both stay as they were left when the editor opens again.
            h.get_by_label("Role details").click();
            h.run_steps(20);
            h.get_by_label("Notifications").click();
            h.run_steps(20);
        }
        h.get_by_label("Task complete").scroll_to_me();
        h.run_steps(20);
        pressed(&mut h, "Task complete");
        pressed(&mut h, button);
        assert!(h.state().new_bot.is_none());
        let set = h.state().settings.bots.notifications(zebra);
        assert_eq!((set.task_complete, set.could_not_finish), (on, true));
    }
    let stored = serde_json::to_string(&h.state().settings.bots)?;
    let read: Preferences = serde_json::from_str(&stored)?;
    assert_eq!(read, h.state().settings.bots);
    assert!(!read.notifications(zebra).task_complete);
    assert_eq!(read.notifications(alpine), Notifications::default());
    Ok(())
}

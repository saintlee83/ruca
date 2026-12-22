use super::*;
use crate::{
    chat::{Chat, Provider},
    theme,
};
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::{Store, Uuid};
use std::io;

type Window = Harness<'static, Chat>;

fn shows(h: &Window) -> bool {
    h.query_by_label_contains("Context ").is_some()
}

/// Reads the store again, as the pane does every 700 ms.
fn reload(h: &mut Window) {
    h.state_mut().updated = None;
    h.run_steps(3);
}

#[test]
fn the_ring_follows_the_conversation_and_hides_without_a_reading() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let sessions = Store::at(&profile)?;
    let chats = sessions.chats()?;
    let first = chats.create(root.path(), Provider::Claude)?;
    let second = chats.create(root.path(), Provider::Claude)?;
    let empty = chats.create(root.path(), Provider::Claude)?;
    let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
    let mut chat = Chat {
        providers: Some(vec![Provider::Claude]),
        ..Chat::default()
    };
    chat.open(first);
    let (store, cwd) = (sessions.clone(), root.path().to_owned());
    let mut width = "comfortable".to_owned();
    let mut h = Harness::builder()
        .with_size(vec2(1000.0, 860.0))
        .build_ui_state(
            move |ui, chat: &mut Chat| chat.show(ui, &store, &cwd, &mut width, None),
            chat,
        );
    h.run_steps(4);
    // A profile that has never kept a reading has no table for them.
    assert!(!shows(&h));

    db.execute_batch(
        "CREATE TABLE chat_context_usage(
            chat TEXT PRIMARY KEY, used INTEGER, window INTEGER, model TEXT, picked TEXT)",
    )
    .unwrap();
    let keep = |chat: Uuid, used: Option<u64>, window: Option<u64>| {
        db.execute(
            "INSERT OR REPLACE INTO chat_context_usage(chat,used,window) VALUES(?,?,?)",
            rusqlite::params![chat.to_string(), used, window],
        )
        .unwrap();
    };
    keep(first, Some(18_600), Some(200_000));
    keep(second, Some(190_000), Some(200_000));
    reload(&mut h);
    let label = "Context 18.6k of 200k tokens, 9% used";
    h.get_by_label(label).click();
    h.run_steps(3);
    h.get_by_label("18.6k/200k (9%)");
    h.get_by_label("Estimated from the last response.");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);

    h.state_mut().open(second);
    h.run_steps(3);
    h.get_by_label("Context 190k of 200k tokens, 95% used");
    assert!(h.query_by_label(label).is_none());
    h.state_mut().open(empty);
    h.run_steps(3);
    assert!(!shows(&h));
    h.state_mut().open(first);
    h.run_steps(3);
    h.get_by_label(label);
    // After a compaction, and while the window is not known, there is nothing to show.
    keep(first, None, Some(200_000));
    reload(&mut h);
    assert!(!shows(&h));
    keep(first, Some(900), None);
    reload(&mut h);
    assert!(!shows(&h));
    Ok(())
}

#[test]
fn the_ring_turns_red_once_the_window_is_nearly_spent() {
    let drawn = |used: u64| {
        let mut h = Harness::new_ui(move |ui| ring(ui, ContextUsage { used, window: 1000 }));
        h.run_steps(2);
        let red = theme::palette(&h.ctx).destructive;
        let line = h.output().shapes.iter().find_map(|clipped| {
            if let egui::Shape::Path(path) = &clipped.shape {
                return Some((path.stroke.color.clone(), path.points.clone()));
            }
            None
        });
        let (color, points) = line.expect("no ring");
        let turned = |points: &[egui::Pos2]| -> f32 {
            points.windows(2).map(|p| p[0].distance(p[1])).sum::<f32>() / (TAU * 7.0)
        };
        (
            color == egui::epaint::ColorMode::Solid(red),
            (turned(&points) * 100.0).round(),
        )
    };
    assert_eq!(drawn(250), (false, 25.0));
    assert_eq!(drawn(894), (false, 89.0));
    assert_eq!(drawn(900), (true, 90.0));
    // Over the limit is a full ring.
    assert_eq!(drawn(1300), (true, 100.0));
    assert_eq!(
        percent(ContextUsage {
            used: 1300,
            window: 1000
        }),
        130.0
    );
}

//! What happened to a pull request, between its comments.
use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_workspace::github::timeline::{Event, Kind, Timeline};
use serde_json::json;
use std::sync::Arc;

fn header() -> Header {
    let item = json!({"id":123,"number":7,"title":"Adjust the parser","state":"open",
        "user":{"login":"sam"},"head":{"sha":"a".repeat(40)},
        "base":{"sha":"b".repeat(40),"repo":{"full_name":"owner/repo"}}});
    Header {
        revision: Revision::from_item("owner/repo", 7, &item).unwrap(),
        item,
        access: None,
    }
}

fn day(day: u8) -> String {
    format!("2026-01-0{day}T08:00:00Z")
}

fn page(rows: Vec<Value>) -> Pages {
    Pages {
        rows,
        loaded: true,
        ..Default::default()
    }
}

/// The path does not exist, so every read fails before it could reach GitHub.
fn window(panel: bool) -> Harness<'static, Conversation> {
    let written = |id: u8, at| json!({"id":id,"body":format!("Text {id}"),"user":{"login":"bob"},"created_at":day(at)});
    let talk = Conversation {
        comments: page(vec![written(1, 2), written(2, 4)]),
        reviews: page(vec![]),
        threads: page(vec![]),
        ..Default::default()
    };
    let path = Path::new("missing-checkout");
    let mut ui = Harness::builder()
        .with_size(egui::vec2(800.0, 900.0))
        .build_ui_state(
            move |ui, talk: &mut Conversation| {
                if panel {
                    talk.sidebar(ui, path, &header(), &mut Links::default());
                } else {
                    talk.show(ui, path, &header(), None);
                }
            },
            talk,
        );
    let event = |at, bot, kind| Event {
        at: day(at),
        actor: if bot { "robot" } else { "ada" }.into(),
        bot,
        kind,
        subject: None,
    };
    let events = vec![
        event(1, false, Kind::Reopened),
        event(3, true, Kind::NotPlanned),
        event(5, false, Kind::Merged),
    ];
    let marks = marks::marks(&ui.ctx, path, &header().revision);
    let timeline = Arc::new(Timeline { events, cut: false });
    marks.lock().unwrap().known.timeline = Some(timeline);
    // The failed read adds a notice above the filters. Let it settle before
    // measuring the rows or sending a pointer click to the Humans button.
    crate::job::calm::settle(&mut ui);
    ui
}

#[test]
fn events_stand_between_the_comments_and_follow_who_is_shown() {
    let mut ui = window(false);
    let order = [
        "@ada reopened this",
        "Text 1",
        "@robot closed this as not planned",
        "Text 2",
        "@ada merged this",
    ];
    let tops = order.map(|label| ui.get_by_label(label).rect().top());
    assert!(tops.is_sorted_by(|a, b| a < b), "{tops:?}");
    ui.get_by_label("Humans 2").click();
    ui.run_steps(3);
    ui.get_by_label(order[0]);
    assert!(ui.query_by_label(order[2]).is_none());
    // The Checks panel has the comments only.
    let ui = window(true);
    ui.get_by_label("Text 1");
    assert!(ui.query_by_label(order[0]).is_none());
}

#[test]
fn nothing_is_shown_out_of_order_while_comments_are_missing() {
    let mut ui = window(false);
    ui.state_mut().comments.next = Some(2);
    ui.run_steps(2);
    ui.get_by_label("@robot closed this as not planned");
    assert!(ui.query_by_label("@ada merged this").is_none());
    ui.state_mut().comments.next = None;
    ui.state_mut().reviews.next = Some(2);
    ui.run_steps(2);
    assert!(ui.query_by_label("@ada reopened this").is_none());
}

/// Sixty comments, of which only those near the view are laid out while nothing else needs them.
fn long() -> Conversation {
    let written = |id: u64| {
        let at = format!("2026-01-01T08:{:02}:00Z", id - 1);
        json!({"id":id,"body":format!("Text {id}"),"user":{"login":"bob"},"created_at":at})
    };
    Conversation {
        comments: page((1..=60).map(written).collect()),
        reviews: page(vec![]),
        threads: page(vec![]),
        ..Default::default()
    }
}

#[test]
fn a_screen_reader_gets_every_comment_of_a_long_conversation() {
    let mut ui = window(false);
    *ui.state_mut() = long();
    ui.run_steps(4);
    for id in 1..=60 {
        ui.get_by_label(&format!("Text {id}"));
    }
}

#[test]
fn the_tab_key_goes_through_the_comments_out_of_sight_and_back() {
    let ctx = egui::Context::default();
    crate::configure_style(&ctx);
    let path = Path::new("missing-checkout");
    let mut talk = long();
    let mut laid_out = 0;
    let mut frame = |events| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut layer = None;
        let _ = ctx.run(input, |ctx| {
            crate::focus::begin(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                layer = Some(ui.layer_id());
                talk.show(ui, path, &header(), None);
            });
            laid_out = ctx.viewport(|v| v.this_pass.widgets.get_layer(layer.unwrap()).count());
            crate::focus::finish(ctx, false);
        });
        (ctx.memory(|m| m.focused()), laid_out)
    };
    let mut press = |modifiers| {
        let tab = egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let all = frame(vec![tab]).1;
        // The keyboard has to stay there once the key is up, and nobody needs the others then.
        let (focus, some) = (0..4).map(|_| frame(vec![])).last().unwrap();
        assert!(some < all / 2, "{some} of {all}");
        focus
    };
    press(egui::Modifiers::NONE);
    let mut way = vec![];
    loop {
        let focus = press(egui::Modifiers::NONE).expect("the keyboard stays with a control");
        if way.contains(&focus) || way.len() > 400 {
            break;
        }
        way.push(focus);
    }
    // Each comment has a menu.
    assert!((60..400).contains(&way.len()), "{}", way.len());
    let back = |way: &[egui::Id], id| way.iter().position(|w| *w == id).unwrap();
    for _ in 0..30 {
        press(egui::Modifiers::NONE);
    }
    let from = press(egui::Modifiers::SHIFT).unwrap();
    let to = press(egui::Modifiers::SHIFT).unwrap();
    assert_eq!(back(&way, to) + 1, back(&way, from));
}

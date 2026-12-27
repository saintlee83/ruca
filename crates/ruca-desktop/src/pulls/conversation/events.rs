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
    ui.run_steps(3);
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

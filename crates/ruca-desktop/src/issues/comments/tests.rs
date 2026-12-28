use super::*;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;

#[test]
fn a_bot_is_what_github_calls_one_and_each_comment_has_its_own_address() {
    let by = |login: &str, kind: &str| json!({"user":{"login":login,"type":kind}});
    assert!(bot(&by("lint[bot]", "User")) && bot(&by("lint", "Bot")));
    assert!(!bot(&by("robot", "User")) && !bot(&by("bot", "User")));
    let gone = json!({"user":null,"submitted_at":"2026-01-02","created_at":"2026-01-01"});
    assert!(!bot(&gone));
    assert_eq!((author(&gone), written(&gone)), ("ghost", "2026-01-02"));
    let page = "https://github.com/owner/repo/pull/7";
    for (source, anchor) in [
        (Collection::Comments, "issuecomment-5"),
        (Collection::Reviews, "pullrequestreview-5"),
        (Collection::Threads, "discussion_r5"),
    ] {
        assert_eq!(link(page, (source, 5)), format!("{page}#{anchor}"));
    }
}

#[test]
fn the_line_over_a_comment_says_how_long_ago_and_keeps_the_exact_time() {
    let at = jiff::Timestamp::now() - jiff::SignedDuration::from_mins(5);
    let item = json!({"user":{"login":"lint[bot]"},"created_at":at.to_string()});
    let mut ui = Harness::new_ui(move |ui| {
        let key = (Collection::Comments, 5);
        assert!(!heading(ui, &item, "commented", ("page", key), false));
        when(ui, "2026-13-45");
    });
    ui.run_steps(2);
    ui.get_by_label("@lint[bot]");
    ui.get_by_label("bot");
    // A time that cannot be read is shown as it came.
    ui.get_by_label("2026-13-45");
    let exact = at.to_zoned(jiff::tz::TimeZone::system());
    let exact = exact.strftime("%A, %B %-d, %Y, %H:%M:%S %:z").to_string();
    let ago = ui.get_by_label("5 minutes ago");
    assert_eq!(ago.accesskit_node().description(), Some(exact.clone()));
    ago.hover();
    for _ in 0..40 {
        ui.run_steps(1);
        if ui.query_by_label(&exact).is_some() {
            return;
        }
    }
    panic!("the exact time is not under the pointer");
}

#[test]
fn an_edit_that_was_taken_back_changes_nothing_any_more() {
    let saved = |before: &str, after: &str| Saved {
        at: Instant::now(),
        key: (Collection::Threads, 5),
        before: before.into(),
        after: after.into(),
    };
    let mut edits = Edits::default();
    edits.saved.push(saved("one", "two"));
    let mut rows = [json!({"id":4,"body":"one"}), json!({"id":5,"body":"one"})];
    let mut apply = |edits: &Edits| (edits.apply(Collection::Threads, &mut rows), rows.clone());
    let (changed, now) = apply(&edits);
    assert!(changed && now[0]["body"] == "one" && now[1]["body"] == "two");
    assert!(!apply(&edits).0);
    edits.saved.push(saved("two", "one"));
    assert!(apply(&edits).0);
    // Both stay known for a while, and Find would begin anew in every frame.
    for _ in 0..3 {
        let (changed, now) = apply(&edits);
        assert!(!changed && now[1]["body"] == "one");
    }
}

use super::super::{
    Pulls, Read, Reply,
    detail::{Detail, Tab},
};
use super::*;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_workspace::github::pull_details::Revision;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn header(number: u64, stack: Value) -> Header {
    let item = json!({"id":100 + number,"number":number,"title":format!("Part {number}"),
        "state":"open","stack":stack,
        "head":{"sha":"a".repeat(40),"label":"owner:parser"},
        "base":{"sha":"b".repeat(40),"ref":"lexer","repo":{"full_name":"owner/repo"}}});
    Header {
        revision: Revision::from_item("owner/repo", number, &item).unwrap(),
        item,
        access: None,
    }
}

fn place(position: u64) -> Value {
    json!({"number":3,"position":position,"size":3,"base":{"ref":"main","sha":"c"}})
}

fn member(position: u64, number: u64, standing: Standing) -> Member {
    Member {
        number,
        position,
        title: format!("Part {number}"),
        standing,
        checks: Some(Outcome::Passing),
        conflicting: false,
        review: None,
    }
}

/// The bottom one is merged already.
fn members() -> Vec<Member> {
    let mut top = member(3, 9, Standing::Draft);
    top.checks = Some(Outcome::Failing);
    top.conflicting = true;
    top.review = Some(Decision::Required);
    vec![
        top,
        member(2, 7, Standing::Open),
        member(1, 5, Standing::Merged),
    ]
}

/// The path does not exist, so every read fails before it could reach GitHub.
fn window(detail: Detail) -> Harness<'static, Pulls> {
    let mut ui = Harness::builder()
        .with_size(egui::vec2(960.0, 720.0))
        .build_ui_state(
            |ui, pulls: &mut Pulls| {
                pulls.show(ui, false, None);
            },
            Pulls {
                path: "offline-project-that-does-not-exist".into(),
                detail: Some(detail),
                ..Pulls::default()
            },
        );
    ui.run_steps(3);
    ui
}

fn known() -> Detail {
    let mut detail = Detail::new(header(7, place(2)), Tab::Checks);
    detail.stack.rows = Some((3, members()));
    detail
}

fn stack<'a>(ui: &'a mut Harness<'static, Pulls>) -> &'a mut Stack {
    &mut ui.state_mut().detail.as_mut().unwrap().stack
}

fn settle(ui: &mut Harness<'static, Pulls>) {
    let until = Instant::now() + Duration::from_secs(60);
    while ui.state().busy() || stack(ui).reading.is_some() {
        assert!(Instant::now() < until, "the read never ended");
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(2);
}

const FOLDED: &str = "Expand stack #3, 2 of 3 · main";
const TOP: &str = "#9 Part 9, draft · conflicts · checks failed · review needed";

#[test]
fn the_page_lists_the_stack_in_its_order_and_opens_another_part() {
    let mut ui = window(known());
    assert!(ui.query_by_label(TOP).is_none());
    ui.get_by_label(FOLDED).click();
    ui.run_steps(3);
    let at = |name: &str| ui.get_by_label(name).rect().center().y;
    let (top, middle) = (at(TOP), at("#7 Part 7, open · checks passed"));
    assert!(top < middle && middle < at("#5 Part 5, merged"));
    let own = ui.get_by_label("#7 Part 7, open · checks passed");
    assert!(own.accesskit_node().is_disabled());
    ui.get_by_label(TOP).click();
    ui.run_steps(2);
    assert!(matches!(ui.state().read, Some(Read::Pull(9))));
    // It could not be read. The page and its stack are still there.
    settle(&mut ui);
    assert!(ui.state().error.is_some());
    ui.get_by_label("Collapse stack #3, 2 of 3 · main");

    // Now it can. The stack stays unfolded, with its rows until they are read again.
    let ctx = ui.ctx.clone();
    let next = || Ok(Reply::Pull(Box::new(header(9, place(3)))));
    ui.state_mut().error = None;
    ui.state_mut().read = Some(Read::Pull(9));
    ui.state_mut().pending = Some(Job::start(&ctx, next));
    let until = Instant::now() + Duration::from_secs(10);
    while ui.state().busy() {
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(5));
        ui.run_steps(1);
    }
    ui.run_steps(1);
    ui.get_by_label("Collapse stack #3, 3 of 3 · main");
    // Reading them again fails here. The rows are where they are without that error.
    let row =
        |ui: &Harness<'static, Pulls>| ui.get_by_label("#7 Part 7, open · checks passed").rect();
    settle(&mut ui);
    ui.get_by_label_contains("Could not load the stack.");
    let failed = row(&ui);
    (stack(&mut ui).error, stack(&mut ui).stale) = (None, false);
    ui.run_steps(2);
    assert!(
        ui.query_by_label_contains("Could not load the stack.")
            .is_none()
    );
    assert_eq!(row(&ui), failed);
    ui.get_by_label("#7 Part 7, open · checks passed").click();
    ui.run_steps(1);
    assert!(matches!(ui.state().read, Some(Read::Pull(7))));
}

#[test]
fn a_stack_is_read_only_when_unfolded_and_a_failed_read_can_be_repeated() {
    let mut ui = window(Detail::new(header(7, place(2)), Tab::Checks));
    let quiet = stack(&mut ui);
    assert!(quiet.reading.is_none() && quiet.error.is_none());
    ui.get_by_label(FOLDED).click();
    ui.run_steps(2);
    settle(&mut ui);
    ui.get_by_label_contains("Could not load the stack.");
    // A failure is not asked again on every frame.
    ui.run_steps(5);
    assert!(stack(&mut ui).reading.is_none());
    ui.get_by_label("Retry stack").click();
    ui.run_steps(1);
    ui.run_steps(1);
    let again = stack(&mut ui);
    assert!(again.reading.is_some() || again.error.is_some());
}

#[test]
fn rows_of_another_stack_are_never_shown_and_a_part_missing_is_counted() {
    let mut detail = known();
    detail.stack.open = true;
    detail.stack.rows = Some((4, members()));
    let mut ui = window(detail);
    settle(&mut ui);
    assert!(ui.query_by_label(TOP).is_none());
    let mut two = members();
    two.truncate(2);
    *stack(&mut ui) = Stack {
        open: true,
        rows: Some((3, two)),
        ..Stack::default()
    };
    ui.run_steps(2);
    ui.get_by_label("GitHub described 2 of the 3 pull requests.");
}

#[test]
fn a_press_opens_the_part_it_was_on_and_not_the_one_that_took_its_place() {
    let mut detail = known();
    detail.stack.open = true;
    let mut ui = window(detail);
    let pos = ui.get_by_label(TOP).rect().center();
    let press = |ui: &mut Harness<'static, Pulls>, pressed| {
        ui.input_mut().events.push(egui::Event::PointerMoved(pos));
        ui.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        ui.run_steps(1);
    };
    press(&mut ui, true);
    let mut changed = members();
    changed.insert(0, member(4, 11, Standing::Open));
    stack(&mut ui).rows = Some((3, changed));
    ui.run_steps(1);
    let taken = ui.get_by_label("#11 Part 11, open · checks passed").rect();
    assert!(taken.contains(pos));
    press(&mut ui, false);
    assert!(matches!(ui.state().read, Some(Read::Pull(9))));
}

#[test]
fn only_a_registered_stack_is_shown_and_it_is_merged_on_github() {
    let ui = window(Detail::new(header(7, Value::Null), Tab::Checks));
    assert!(ui.query_by_label_contains("stack #").is_none());
    let merge = ui.get_by_label("Merge pull request");
    assert!(!merge.accesskit_node().is_disabled());
    let ui = window(known());
    let merge = ui.get_by_label("Merge pull request");
    assert!(merge.accesskit_node().is_disabled());
    ui.get_by_label_contains("Expand the stack on the pull request page");
}

#[test]
fn the_checks_panel_opens_another_part_in_the_browser_and_stays_on_its_own() {
    const WIDTH: f32 = 280.0;
    let mut detail = known();
    detail.stack.open = true;
    let pulls = Pulls {
        path: "offline-project-that-does-not-exist".into(),
        detail: Some(detail),
        ..Pulls::default()
    };
    let mut ui = Harness::builder()
        .with_size(egui::vec2(900.0, 900.0))
        .build_ui_state(
            |ui, (pulls, page): &mut (Pulls, Option<String>)| {
                ui.set_max_width(WIDTH);
                *page = pulls.sidebar_actions(ui).or(page.take());
            },
            (pulls, None),
        );
    ui.run_steps(3);
    let row = ui.get_by_label(TOP);
    // The window has a margin of its own.
    assert!(row.rect().right() <= WIDTH + 8.0);
    row.click();
    ui.run_steps(2);
    let (pulls, page) = ui.state();
    assert_eq!(
        page.as_deref(),
        Some("https://github.com/owner/repo/pull/9")
    );
    assert_eq!(pulls.detail.as_ref().unwrap().revision().number, 7);
    assert!(!pulls.busy());
}

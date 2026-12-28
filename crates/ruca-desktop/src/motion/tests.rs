use super::*;
use crate::controls;
use egui::{RawInput, ViewportId};
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

/// Draws one frame at the second `now`, and tells how soon the next one is wanted.
fn frame(ctx: &Context, now: f64, draw: impl FnMut(&mut Ui)) -> Duration {
    let input = RawInput {
        time: Some(now),
        ..RawInput::default()
    };
    let mut draw = Some(draw);
    let output = ctx.run(input, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| draw.as_mut().unwrap()(ui));
    });
    output.viewport_output[&ViewportId::ROOT].repaint_delay
}

#[test]
fn what_runs_as_long_as_it_is_shown_stands_still_and_wants_no_frames() {
    let skeleton = |ui: &mut Ui| {
        let mut query = String::new();
        let field = |ui: &mut Ui, field: egui::TextEdit<'_>| ui.add(field.interactive(false));
        let ctx = ui.ctx().clone();
        controls::palette(&ctx, "p", "", "", Some(true), &mut query, field, |_| vec![]);
    };
    let turning = |ui: &mut Ui| {
        let time = clock(ui.ctx(), Duration::from_millis(50));
        assert_eq!(time == 0., calm(ui.ctx()));
    };
    for (what, draw) in [
        ("skeleton", &skeleton as &dyn Fn(&mut Ui)),
        ("clock", &turning),
        ("spinner", &|ui| drop(spinner(ui))),
    ] {
        for still in [false, true] {
            let ctx = Context::default();
            set_calm(&ctx, still);
            let mut wanted = Duration::ZERO;
            for at in 0..20 {
                wanted = frame(&ctx, 1. + f64::from(at) * 0.1, draw);
            }
            assert_eq!(wanted > Duration::from_secs(1), still, "{what}, {wanted:?}");
        }
    }
}

#[test]
fn what_opens_or_closes_does_so_at_once() {
    let ctx = Context::default();
    let linear = egui::emath::easing::linear as fn(f32) -> f32;
    let (id, switch) = (Id::new("fold"), Id::new("switch"));
    for still in [false, true, false] {
        set_calm(&ctx, still);
        let mut seen = vec![];
        for (at, open) in [false, false, true, true, false].into_iter().enumerate() {
            frame(&ctx, 10. + at as f64 * 0.05, |ui| {
                let fold = controls::fold(ui.ctx(), id, open, linear);
                // The program's switches and egui's own folds go by the style.
                let switch = ui.ctx().animate_bool(switch, open);
                seen.push((open, fold, switch));
            });
        }
        let moved = seen.iter().any(|(open, fold, switch)| {
            let end = if *open { 1. } else { 0. };
            *fold != end || *switch != end
        });
        assert_eq!(moved, !still, "{seen:?}");
        // At rest again.
        frame(&ctx, 20., |ui| {
            controls::fold(ui.ctx(), id, false, linear);
            ui.ctx().animate_bool(switch, false);
        });
    }
    let usual = egui::Style::default();
    let style = ctx.style();
    assert_eq!(style.animation_time, usual.animation_time);
    assert_eq!(style.scroll_animation, usual.scroll_animation);
}

#[test]
fn a_palette_has_the_height_of_its_rows_at_once() {
    struct Test {
        rows: usize,
        loading: Option<bool>,
    }
    let hints = "↑↓ Move    Enter Open    Esc Close";
    for (still, loading) in [(true, None), (true, Some(false)), (false, Some(false))] {
        let mut h = Harness::builder().with_step_dt(0.02).build_state(
            |ctx, s: &mut Test| {
                let field = |ui: &mut Ui, field: egui::TextEdit<'_>| ui.add(field);
                let mut query = String::new();
                controls::palette(ctx, "p", "", "", s.loading, &mut query, field, |_| {
                    let rows = (0..s.rows).map(|at| at.to_string());
                    rows.map(|title| controls::PaletteRow::new(title, ""))
                        .collect()
                });
            },
            Test { rows: 2, loading },
        );
        set_calm(&h.ctx, still);
        h.run_steps(20);
        for rows in [9, 3] {
            let height = |h: &Harness<'_, Test>| {
                let field = h.get_by_role(egui::accesskit::Role::TextInput).rect();
                (h.get_by_label(hints).rect().top() - field.top()).round()
            };
            let mut seen = vec![height(&h)];
            h.state_mut().rows = rows;
            for _ in 0..20 {
                h.step();
                let now = height(&h);
                if seen.last() != Some(&now) {
                    seen.push(now);
                }
            }
            assert!((seen[0] - seen[seen.len() - 1]).abs() > 150.);
            assert_eq!(seen.len() == 2, still, "{loading:?}, {rows}: {seen:?}");
        }
    }
}

#[test]
fn a_section_keeps_the_style_it_finds() {
    let ctx = Context::default();
    set_calm(&ctx, true);
    for at in 0..3 {
        frame(&ctx, f64::from(at), |ui| {
            let header = egui::CollapsingHeader::new("Details").default_open(true);
            controls::section(ui, header, "details", |ui| ui.label("Body"));
        });
        assert!(calm(&ctx));
    }
}

#[test]
fn the_system_is_asked_at_the_start_and_as_the_window_gets_the_keyboard() {
    let ctx = Context::default();
    let (asked, asks) = mpsc::channel();
    let step = |focused: bool, answer: Option<bool>| {
        let asked = asked.clone();
        let input = RawInput {
            focused,
            ..RawInput::default()
        };
        let _ = ctx.run(input, |ctx| {
            let asked = asked.clone();
            follow_with(ctx, move || {
                asked.send(()).unwrap();
                answer
            });
        });
    };
    let arrives = |answer: bool| {
        let limit = Instant::now() + Duration::from_secs(20);
        let id = Id::new("system-motion");
        while ctx.data(|d| d.get_temp::<System>(id).unwrap().said) != Some(answer) {
            assert!(Instant::now() < limit);
            std::thread::yield_now();
        }
    };
    step(true, Some(true));
    arrives(true);
    assert!(!calm(&ctx), "the frame after takes it");
    for _ in 0..4 {
        step(true, Some(false));
        assert!(calm(&ctx));
    }
    // Away, where the setting is changed, and back.
    step(false, Some(false));
    assert!(calm(&ctx));
    step(true, Some(false));
    arrives(false);
    step(true, None);
    assert!(!calm(&ctx));
    assert_eq!(asks.try_iter().count(), 2);
    // A system without an answer changes nothing.
    step(false, None);
    step(true, None);
    asks.recv_timeout(Duration::from_secs(20)).unwrap();
    step(true, None);
    assert!(!calm(&ctx));
}

#[test]
fn a_system_that_is_slow_to_answer_is_asked_once_more_and_the_last_answer_counts() {
    let ctx = Context::default();
    let (asked, asks) = mpsc::channel();
    let step = |focused: bool| {
        let asked = asked.clone();
        let input = RawInput {
            focused,
            ..RawInput::default()
        };
        let _ = ctx.run(input, |ctx| {
            let asked = asked.clone();
            follow_with(ctx, move || {
                let (answer, answers) = mpsc::channel();
                asked.send(answer).unwrap();
                answers.recv().ok()
            });
        });
    };
    let limit = Duration::from_secs(20);
    step(true);
    let first = asks.recv_timeout(limit).unwrap();
    for _ in 0..5 {
        step(false);
        step(true);
    }
    assert!(asks.recv_timeout(Duration::from_millis(200)).is_err());
    first.send(true).unwrap();
    let end = Instant::now() + limit;
    let second = loop {
        step(true);
        if let Ok(answer) = asks.recv_timeout(Duration::from_millis(5)) {
            break answer;
        }
        assert!(Instant::now() < end);
    };
    assert!(calm(&ctx));
    second.send(false).unwrap();
    while calm(&ctx) {
        step(true);
        assert!(Instant::now() < end);
    }
    assert!(asks.try_recv().is_err());
}

/// The question itself has an answer, whatever it is, on the systems that always have one.
#[cfg(any(target_os = "macos", windows))]
#[test]
fn the_system_answers() {
    assert!(reduced().is_some());
}

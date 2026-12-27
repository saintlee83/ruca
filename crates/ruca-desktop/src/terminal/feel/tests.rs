use super::settings::{self as page, *};
use super::*;
use crate::{
    settings::Pane,
    state::{Saved, Settings},
};
use eframe::egui::{self, Modifiers, accesskit::Role, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io};

fn read(text: &str) -> Feel {
    let settings = format!(r#"{{"terminal_feel": {text}}}"#);
    serde_json::from_str::<Settings>(&settings)
        .unwrap()
        .terminal_feel
}

#[test]
fn an_older_profile_keeps_how_its_terminals_look_and_a_new_one_starts_as_orca_does() {
    let new = Settings::default().terminal_feel;
    assert_eq!(new, Feel::default());
    assert_eq!(
        (new.contrast, new.bold_bright, new.trim_copy),
        (None, true, true)
    );
    let old = serde_json::from_str::<Settings>(r#"{"cursor_blink": false}"#).unwrap();
    let old = old.terminal_feel;
    assert_eq!(old, Feel::before());
    assert_eq!(
        (old.contrast, old.bold_bright, old.trim_copy),
        (Some(1.0), false, false)
    );
    // Everything else is the same for both.
    let same = Feel {
        contrast: None,
        bold_bright: true,
        trim_copy: true,
        ..old.clone()
    };
    assert_eq!(same, new);
    // Automatic is written down, or the next start would take the profile for an older one.
    for feel in [new, old] {
        let text = serde_json::to_string(&feel).unwrap();
        assert_eq!(read(&text), feel);
    }
}

#[test]
fn odd_values_are_bounded_and_a_newer_one_s_are_kept() -> io::Result<()> {
    let odd = read(
        r#"{"scroll_speed": 1e30, "fast_scroll": -3, "tui_scroll": 2.6, "contrast": 90,
            "cursor_opacity": 7, "smooth": {"later": 1}}"#,
    );
    let feel = odd.bounded();
    assert_eq!(
        (feel.scroll_speed, feel.fast_scroll, feel.tui_scroll),
        (3.0, 1.0, 3.0)
    );
    assert_eq!((feel.contrast, feel.cursor_opacity), (Some(21.0), 1.0));
    assert_eq!(read(r#"{"contrast": 0}"#).bounded().contrast, Some(1.0));
    let written = serde_json::to_value(&odd).unwrap();
    assert_eq!(written["smooth"]["later"], 1);
    // One value of another kind costs only itself.
    let root = tempfile::tempdir()?;
    let text = r#"{"settings": {"cursor_blink": false,
        "terminal_feel": {"hide_mouse": true, "contrast": "auto", "tui_scroll": 4}}}"#;
    fs::write(root.path().join("desktop.json"), text)?;
    let (saved, locked) = Saved::load(root.path());
    assert!(!locked && !saved.settings.cursor_blink);
    let feel = saved.settings.terminal_feel;
    assert_eq!(
        (feel.hide_mouse, feel.tui_scroll, feel.contrast),
        (true, 4.0, None)
    );
    Ok(())
}

#[test]
fn notches_move_whole_rows_and_small_steps_add_up() {
    let turned = |state: &mut State, unit, by: egui::Vec2, speed| {
        let event = Event::MouseWheel {
            unit,
            delta: by,
            modifiers: Modifiers::NONE,
        };
        state.turned(&[event], [40., 400., 18.48], speed)
    };
    let mut state = State::default();
    let up = vec2(0., 1.);
    // At the usual size a notch moves the three rows it did before it had a speed.
    for speed in [1.0, 1.15] {
        assert_eq!(turned(&mut state, MouseWheelUnit::Line, up, speed), 3);
        assert_eq!(turned(&mut state, MouseWheelUnit::Line, -up, speed), -3);
    }
    assert_eq!(turned(&mut state, MouseWheelUnit::Line, up, 0.5), 2);
    assert_eq!(turned(&mut state, MouseWheelUnit::Line, up, 3.0), 7);
    let mut slide = |by: f32, speed: f32, unit| -> isize {
        (0..100)
            .map(|_| turned(&mut state, unit, vec2(0., by), speed))
            .sum()
    };
    let point = MouseWheelUnit::Point;
    assert_eq!(slide(1.9, 1.0, point), 10);
    assert_eq!(slide(-1.9, 2.0, point), -20);
    // Parts of a line: a slow notch on macOS, which always moves, and a finer device elsewhere.
    let rows = if cfg!(target_os = "macos") { 100 } else { 21 };
    assert_eq!(slide(0.1, 1.0, MouseWheelUnit::Line), rows);
}

#[test]
fn the_controls_have_names_and_change_only_their_own_setting() {
    let mut h = Harness::builder()
        .with_size(vec2(760., 900.))
        .build_ui_state(
            |ui, feel: &mut Feel| {
                page::rendering(ui, feel);
                page::scrolling(ui, feel);
                page::cursor(ui, feel);
            },
            Feel::default(),
        );
    h.run_steps(2);
    for name in [NORMAL, FAST, TUI, OPACITY] {
        h.get_by_role_and_label(Role::Slider, name);
    }
    assert!(
        h.query_by_role_and_label(Role::Slider, "Contrast target")
            .is_none()
    );
    // The value set last is there again after a look at the other choices.
    for (choice, ratio) in [
        ("Custom", Some(4.5)),
        ("Off", Some(1.0)),
        ("Automatic", None),
    ] {
        h.get_by_label(choice).click();
        h.run_steps(3);
        assert_eq!(h.state().contrast, ratio, "{choice}");
    }
    h.state_mut().contrast = Some(7.0);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Slider, "Contrast target");
    h.get_by_label("Off").click();
    h.run_steps(3);
    h.get_by_label("Custom").click();
    h.run_steps(3);
    assert_eq!(h.state().contrast, Some(7.0));
    let on = |h: &Harness<Feel>| {
        let feel = h.state();
        [
            feel.bold_bright,
            feel.inline_images,
            feel.image_previews,
            feel.scroll_on_input,
        ]
    };
    assert_eq!(on(&h), [true; 4]);
    for (at, label) in [BOLD, INLINE, PREVIEWS, TO_END].into_iter().enumerate() {
        let mut wanted = on(&h);
        wanted[at] = false;
        h.get_by_label(label).click();
        h.run_steps(2);
        assert_eq!(on(&h), wanted, "{label}");
    }
    h.state_mut().scroll_speed = 2.0;
    h.state_mut().tui_scroll = 9.0;
    h.get_by_label("Reset scroll speed").click();
    h.run_steps(2);
    let feel = h.state();
    assert_eq!((feel.scroll_speed, feel.tui_scroll), (1.15, 1.0));
    assert_eq!((feel.contrast, feel.scroll_on_input), (Some(7.0), false));
}

#[test]
fn the_settings_search_finds_each_and_lands_on_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let app = Desktop::new(crate::Store::new(root.path().join("profile")))?;
    let mut h = Harness::builder()
        .with_size(vec2(1280., 700.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    for (query, label) in [
        ("wcag", CONTRAST),
        ("bold bright", BOLD),
        ("drop image", PREVIEWS),
        ("sixel", INLINE),
        ("scrolling speed", SPEED),
        ("modifier", FAST),
        ("opencode", TUI),
        ("jump latest", TO_END),
        ("hover pane", FOLLOW),
        ("gutter", TRIM),
        ("mouse hide", HIDE),
        ("cursor opacity", OPACITY),
    ] {
        h.state_mut().settings_pane = Pane::General;
        h.state_mut().settings_search = query.into();
        h.run_steps(3);
        h.get_by_label(label).click();
        h.run_steps(4);
        assert!(h.state().settings_pane == Pane::Terminal, "{query}");
        assert!(
            matches!(&h.state().settings_target, Some((name, Some(_))) if name == label),
            "{label} is not on the page"
        );
        h.run_steps(2);
    }
    Ok(())
}

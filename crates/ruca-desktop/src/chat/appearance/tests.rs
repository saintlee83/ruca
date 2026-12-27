use super::*;
use crate::{
    Desktop, Page, Store,
    state::Settings,
    tabs::{Tab, Tabs},
};
use egui::{Key, Modifiers, accesskit::Role};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::{Uuid, chat::Provider};
use std::{
    io,
    path::Path,
    time::{Duration, Instant},
};

fn custom() -> Preferences {
    Preferences {
        font_family: "Monospace".into(),
        text_size: 20.,
        code_size: 16.,
        line_height: 1.9,
        contrast: 50.,
        match_terminal: false,
    }
}

#[test]
fn old_and_malformed_settings_keep_the_width_and_unrelated_preferences() {
    for json in [
        r#"{"chat_width":"wide","autosave":false}"#,
        r#"{"chat_width":"wide","autosave":false,"chat_appearance":{"text_size":"big"}}"#,
    ] {
        let settings: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(settings.chat_width, "wide");
        assert!(!settings.autosave);
        assert_eq!(settings.chat_appearance, Preferences::default());
    }
    let mixed: Settings = serde_json::from_str(
        r#"{"chat_appearance":{"text_size":"big","font_family":23,"code_size":17,"match_terminal":true}}"#,
    ).unwrap();
    assert_eq!(
        mixed.chat_appearance,
        Preferences {
            code_size: 17.,
            match_terminal: true,
            ..Default::default()
        }
    );
    let mut settings: Settings = serde_json::from_str(
        r#"{"chat_appearance":{
        "font_family":"  Editor font  ","text_size":800,"code_size":0.1,
        "contrast":-10,"line_height":9
    }}"#,
    )
    .unwrap();
    let prefs = &mut settings.chat_appearance;
    assert_eq!(prefs.font_family, "Editor font");
    assert_eq!(
        (
            prefs.text_size,
            prefs.code_size,
            prefs.contrast,
            prefs.line_height
        ),
        (28., 10., 50., 2.2)
    );
    assert_eq!(prefs.step(1.), 28);
    assert_eq!(prefs.step(0.), 13);
    assert_eq!(prefs.step(-3.), 12);
}

#[test]
fn terminal_matching_uses_live_fonts_and_colors_without_erasing_custom_values() {
    assert!(dark_terminal(Color32::from_gray(117)));
    assert!(!dark_terminal(Color32::from_gray(118)));
    assert!(!dark_terminal(rgb(0x00aa00)));
    let ctx = egui::Context::default();
    let mut fonts = egui::FontDefinitions::default();
    crate::terminal::register_fonts(&mut fonts, None);
    ctx.set_fonts(fonts);
    theme::set_terminal_font_size(&ctx, 18.);
    theme::set_terminal_prefs(
        &ctx,
        theme::TerminalPrefs {
            palette: Some(crate::terminal_themes::Palette {
                background: 0xfefefe,
                foreground: 0x202020,
                selection: 0,
                cursor: 0,
                ansi: [0; 16],
            }),
            ..Default::default()
        },
    );
    let _ = ctx.run(Default::default(), |ctx| {
        let mut prefs = custom();
        prefs.match_terminal = true;
        assert_eq!(prefs.step(1.), 20);
        let style = prefs.resolve(ctx, "wide");
        assert_eq!(style.width, 960.);
        assert_eq!(style.body, theme::terminal_font(ctx));
        assert_eq!(style.body, style.code);
        assert_eq!(style.body.size, 18.);
        assert_eq!(style.leading, 34.);
        assert!(!style.palette.dark);
        assert_eq!(style.palette.background, Color32::from_gray(254));
        assert_eq!(style.palette.foreground, Color32::from_gray(32));
        assert_eq!(style.prompt_ink, style.palette.foreground);
        assert_eq!(
            style.palette.muted_foreground,
            theme::mix(style.palette.foreground, 0.62, style.palette.background)
        );
        egui::CentralPanel::default().show(ctx, |ui| {
            let parent = ui.visuals().clone();
            ui.scope(|ui| {
                style.apply(ui);
                let v = ui.visuals();
                assert_eq!(v.text_color(), style.palette.foreground);
                assert_eq!(v.text_cursor.stroke.color, style.palette.foreground);
                assert_eq!(v.selection.stroke.color, style.palette.foreground);
                assert_eq!(v.widgets.hovered.fg_stroke.color, style.palette.foreground);
                assert_eq!(v.weak_text_color(), style.palette.muted_foreground);
                assert_eq!(v.panel_fill, style.palette.background);
            });
            assert_eq!(*ui.visuals(), parent);
        });
        theme::set_terminal_font_size(ctx, 21.);
        assert_eq!(prefs.resolve(ctx, "full").code.size, 21.);
        prefs.match_terminal = false;
        assert_eq!(prefs, custom());
        let style = prefs.resolve(ctx, "comfortable");
        assert_eq!(style.code, theme::editor_font(ctx, 16.));
        assert_eq!(style.body, FontId::monospace(20.));
        assert_eq!(style.leading, 38.);
        let global = theme::palette(ctx);
        assert_eq!(
            style.palette.foreground,
            theme::mix(
                global.foreground,
                if global.dark { 0.56 } else { 0.64 },
                global.background
            )
        );
        assert_eq!(
            style.prompt_ink,
            theme::mix(
                global.foreground,
                if global.dark { 0.66 } else { 0.74 },
                global.background
            )
        );
        prefs.contrast = 150.;
        assert_eq!(
            prefs.resolve(ctx, "wide").palette.foreground,
            global.foreground
        );
        assert_eq!(
            Preferences::default().resolve(ctx, "comfortable").leading,
            20.
        );
    });
}

#[test]
fn settings_search_lands_on_chat_and_another_launch_restores_the_choices() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    h.state_mut().page = Page::Settings;
    h.state_mut().settings_search = "chat line height".into();
    h.run_steps(3);
    h.get_by_label("Line height").click();
    h.run_steps(3);
    assert_eq!(h.state().settings_pane, crate::settings::Pane::Appearance);
    assert!(matches!(&h.state().settings_target,Some((name,Some(_))) if name=="Line height"));
    let prefs = Preferences {
        match_terminal: true,
        ..custom()
    };
    h.state_mut().settings.chat_appearance = prefs.clone();
    h.state_mut().settings.chat_width = "full".into();
    h.state()
        .snapshot(&h.ctx)
        .store(h.state().store.profile_dir())?;
    drop(h);
    let reopened = Desktop::new(Store::new(root.path().join("state")))?;
    assert_eq!(reopened.settings.chat_appearance, prefs);
    assert_eq!(reopened.settings.chat_width, "full");
    Ok(())
}

#[test]
fn matching_locks_only_terminal_owned_controls_and_reset_restores_width_as_well() {
    let mut h = Harness::builder()
        .with_size(egui::vec2(760., 720.))
        .build_ui_state(
            |ui, s: &mut Settings| settings(ui, &mut s.chat_appearance, &mut s.chat_width),
            Settings {
                chat_appearance: custom(),
                composer_details: false,
                ..Default::default()
            },
        );
    h.run_steps(3);
    h.get_by_label("Chat font preview");
    h.get_by_label("Match terminal interface").click();
    h.run_steps(4);
    h.get_by_label("Set by terminal interface.");
    assert!(
        h.get_by_label("Chat font family")
            .accesskit_node()
            .is_disabled()
    );
    assert!(
        h.get_by_label("Reset code text size")
            .accesskit_node()
            .is_disabled()
    );
    h.get_by_label("Reset line height").click();
    h.run_steps(3);
    assert_eq!(h.state().chat_appearance.line_height, DEFAULT_LINE);
    h.get_by_label("Full").click();
    h.run_steps(3);
    assert_eq!(h.state().chat_width, "full");
    h.get_by_label("Match terminal interface").click();
    h.run_steps(3);
    assert_eq!(
        h.state().chat_appearance,
        Preferences {
            line_height: DEFAULT_LINE,
            ..custom()
        }
    );
    h.get_by_label("Reset").click();
    h.run_steps(3);
    assert_eq!(h.state().chat_appearance, Preferences::default());
    assert_eq!(h.state().chat_width, "comfortable");
    assert!(!h.state().composer_details);
    h.get_by_label("Chat font family").focus();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(egui::Event::Text("Editor font".into()));
    h.run_steps(2);
    assert!(h.state().chat_appearance.font_family.is_empty());
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().chat_appearance.font_family, "Editor font");
}

type Window = Harness<'static, Desktop>;

fn conversation(root: &Path) -> io::Result<(Window, Uuid)> {
    let mut h = crate::tests::window(root)?;
    let app = h.state_mut();
    let path = app.workspace.clone().unwrap();
    app.sidebar_open = false;
    app.right_sidebar_open = false;
    let id = app.sessions.chats()?.create(&path, Provider::Codex)?;
    let db =
        rusqlite::Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3")).unwrap();
    db.execute("INSERT INTO turns(chat,session,state,prompt,answer,created) VALUES(?,?,'completed','Plain question',?,1)",
        rusqlite::params![id.to_string(),Uuid::new_v4().to_string(),"Regular needle text and `inline_code`.\n\n```rust\nlet answer = 42;\n```"]).unwrap();
    app.benches.insert(
        path,
        Tabs::new(
            vec![Tab::Conversation(id, "Appearance".into()), Tab::Browser],
            0,
        ),
    );
    h.set_size(egui::vec2(1350., 980.));
    h.run_steps(5);
    Ok((h, id))
}

#[test]
fn chat_settings_and_shortcuts_share_text_size_and_width_changes_both_lanes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, id) = conversation(root.path())?;
    let has = |value: Option<String>, text| value.is_some_and(|v| v.contains(text));
    let measure = |h: &Window| {
        let field = h.state().conversations[&id].composer_input.unwrap();
        let composer = h.ctx.read_response(field).unwrap().rect;
        let answer = h
            .get_by(|n| n.role() == Role::Label && has(n.value(), "Regular needle"))
            .rect();
        (composer.width(), answer.left())
    };
    let normal = measure(&h);
    h.get_by_label("Chat settings").click();
    h.run_steps(4);
    for (button, pixels) in [
        ("Increase font size", 14.),
        ("Decrease font size", 13.),
        ("Increase font size", 14.),
        ("Reset", 13.),
    ] {
        let row = h.get_by_label(button);
        assert!(row.accesskit_node().data().keyboard_shortcut().is_some());
        row.click();
        h.run_steps(3);
        assert_eq!(h.state().settings.chat_appearance.text_size, pixels);
    }
    h.get_by_label("Wide").click();
    h.run_steps(4);
    assert!(h.query_by_label("Increase font size").is_none());
    let wide = measure(&h);
    assert!(
        wide.0 > normal.0 + 200. && wide.1 < normal.1 - 100.,
        "{normal:?} -> {wide:?}"
    );
    h.get_by_label("Chat settings").click();
    h.run_steps(4);
    h.get_by_label("Full").click();
    h.run_steps(4);
    let full = measure(&h);
    assert!(
        full.0 > wide.0 + 200. && full.1 < wide.1 - 100.,
        "{wide:?} -> {full:?}"
    );
    h.get_by_role(Role::MultilineTextInput).focus();
    h.run_steps(2);
    let zoom = h.ctx.zoom_factor();
    for (key, size) in [
        (Key::Equals, 14.),
        (Key::Minus, 13.),
        (Key::Minus, 12.),
        (Key::Num0, 13.),
    ] {
        h.key_press_modifiers(Modifiers::COMMAND, key);
        h.run_steps(3);
        assert_eq!(h.state().settings.chat_appearance.text_size, size);
        assert_eq!(h.ctx.zoom_factor(), zoom);
    }
    h.state_mut().settings.chat_appearance.match_terminal = true;
    h.run_steps(3);
    h.get_by_label("Chat settings").click();
    h.run_steps(4);
    assert!(
        h.get_by_label("Increase font size")
            .accesskit_node()
            .is_disabled()
    );
    h.get_by_label("Comfortable").click();
    h.run_steps(4);
    assert_eq!(h.state().settings.chat_width, "comfortable");
    h.get_by_role(Role::MultilineTextInput).focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Equals);
    h.run_steps(3);
    assert_eq!(h.state().settings.chat_appearance.text_size, 13.);
    assert!(h.ctx.zoom_factor() > zoom);
    Ok(())
}

fn text<'a>(h: &'a Window, part: &str) -> &'a egui::epaint::TextShape {
    // The tab caption and the conversation picker may quote the prompt too.
    let toolbar = h.get_by_label("Chat settings").rect().bottom();
    h.output()
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t)
                if t.pos.y > toolbar
                    && t.galley.text().contains(part)
                    && shape.clip_rect.intersects(t.visual_bounding_rect()) =>
            {
                Some(t)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("not rendered: {part}"))
}

fn highlight(h: &Window) -> egui::Rect {
    let warning = theme::palette(&h.ctx).status_warning;
    let found = h
        .output()
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(r)
                if r.stroke.color == warning
                    && r.stroke.width == 1.5
                    && shape.clip_rect.intersects(r.rect) =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("selected hit");
    let answer = text(h, "Regular needle");
    let row = &answer.galley.rows[0];
    let glyph = row.glyphs["Regular ".len()]
        .logical_rect()
        .translate(answer.pos.to_vec2() + row.pos.to_vec2());
    assert!(
        found.contains(glyph.center()),
        "highlight {found:?} misses {glyph:?}"
    );
    found
}

#[test]
fn restyling_keeps_draft_wrap_and_find_selection_and_resizes_prose_and_code_separately()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, id) = conversation(root.path())?;
    h.get_by_role(Role::MultilineTextInput).focus();
    h.run_steps(2);
    h.input_mut()
        .events
        .push(egui::Event::Text("typed draft".into()));
    h.run_steps(3);
    h.get_by_label("Wrap lines").click();
    h.run_steps(3);
    h.get_by_label("Find in chat").click();
    h.run_steps(3);
    h.input_mut()
        .events
        .push(egui::Event::Text("needle".into()));
    let deadline = Instant::now() + Duration::from_secs(6);
    while h.query_by_label("1/1").is_none() {
        h.run_steps(2);
        assert!(Instant::now() < deadline, "missing hit");
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(3);
    let before = highlight(&h);
    h.state_mut().settings.chat_appearance = custom();
    h.run_steps(5);
    assert!(highlight(&h).width() > before.width());
    h.get_by_label("1/1");
    h.get_by_label("Disable line wrap");
    assert_eq!(h.state().conversations[&id].composer(), "typed draft");
    let appearance = custom().resolve(&h.ctx, "comfortable");
    for sample in ["Regular needle", "Plain question", "typed draft"] {
        let shape = text(&h, sample);
        let format = &shape.galley.job.sections[0].format;
        assert_eq!(format.font_id, appearance.body, "{sample}");
        if sample != "typed draft" {
            assert_eq!(format.line_height, Some(38.), "{sample}");
        }
        let color = if format.color == Color32::PLACEHOLDER {
            shape.fallback_color
        } else {
            format.color
        };
        let expected = if sample == "Regular needle" {
            appearance.palette.foreground
        } else {
            appearance.prompt_ink
        };
        assert_eq!(color, expected, "{sample}");
    }
    for sample in ["inline_code", "let answer"] {
        for section in &text(&h, sample).galley.job.sections {
            assert_eq!(section.format.font_id, appearance.code, "{sample}");
        }
    }
    Ok(())
}

#[test]
fn switching_workspace_faces_under_the_same_font_id_invalidates_cached_measurements() {
    let ctx = egui::Context::default();
    let mut fonts = egui::FontDefinitions::default();
    crate::terminal::register_fonts(&mut fonts, None);
    ctx.set_fonts(fonts);
    let prefs = Preferences {
        match_terminal: true,
        ..Default::default()
    };
    let mut before = None;
    let _ = ctx.run(Default::default(), |ctx| {
        before = Some(prefs.resolve(ctx, "wide"));
        let mut replacement = egui::FontDefinitions::default();
        crate::terminal::register_fonts(
            &mut replacement,
            Some(egui::FontData::from_static(include_bytes!(
                "../../../assets/Geist.ttf"
            ))),
        );
        theme::set_editor_family(ctx, false);
        ctx.set_fonts(replacement);
    });
    let before = before.unwrap();
    let _ = ctx.run(Default::default(), |ctx| {
        let after = prefs.resolve(ctx, "wide");
        assert_eq!(before.body, after.body);
        assert_eq!(before.code, after.code);
        assert!(before != after);
    });
}

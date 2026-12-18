use super::*;
use egui_kittest::{Harness, kittest::Queryable};
use std::time::Duration;

#[test]
fn detects_a_complete_claude_code_header_and_requires_the_supported_release() {
    for (text, expected) in [
        (" ▐▛███▜▌ Claude Code v2.1.260", Some(true)),
        ("╭─ Claude Code  v2.2.0 ─╮", Some(true)),
        (" Claude Code v2.1.259 ", Some(false)),
        ("Claude Code v2.0.999", Some(false)),
        ("Claude Code v3.0.0", Some(true)),
        ("Claude Code v2.1.", None),
        ("Claude Code v2.1.260-rc", None),
        ("I ran Claude Code v2.1.260", None),
        ("Claude Code v2.1.260.2", None),
        ("Claude Code version unknown", None),
    ] {
        assert_eq!(supported(text), expected, "{text:?}");
    }
}

#[test]
fn fullscreen_and_preference_thresholds_follow_the_plugin_store_before_the_legacy_value()
-> io::Result<()> {
    let home = tempfile::tempdir()?;
    let paths = Paths {
        dir: home.path().join(".claude"),
        global: home.path().join(".claude.json"),
    };
    assert_eq!(paths.min_columns()?, Some(144));
    fs::write(&paths.global, r#"{"diffSidebarOpen":false}"#)?;
    assert_eq!(paths.min_columns()?, None);
    let store = paths
        .dir
        .join("plugins/store/cc-plugin-diff_builtin-3903e77c01b1.json");
    fs::create_dir_all(store.parent().unwrap())?;
    let legacy = paths.dir.join(".config.json");
    fs::write(&legacy, "\u{feff}{\"diffSidebarOpen\":true}")?;
    assert_eq!(paths.min_columns()?, Some(110));
    fs::write(&store, r#"{"open":false}"#)?;
    assert_eq!(paths.min_columns()?, None);
    fs::write(&store, r#"{"open":true}"#)?;
    assert_eq!(paths.min_columns()?, Some(110));
    fs::write(paths.dir.join("settings.json"), r#"{"tui":"default"}"#)?;
    assert_eq!(paths.min_columns()?, None);
    fs::write(paths.dir.join("settings.json"), r#"{"tui":"fullscreen"}"#)?;
    assert_eq!(paths.min_columns()?, Some(110));
    fs::write(&store, "{")?;
    assert!(paths.min_columns().is_err());
    fs::File::create(&store)?.set_len(2 * 1024 * 1024 + 1)?;
    assert!(paths.min_columns().is_err());
    Ok(())
}

#[test]
fn an_unknown_account_is_never_looked_up_in_the_default_profile() {
    assert!(Paths::for_session(None).is_none());
    for arg in [
        "CLAUDE_CONFIG_DIR=other",
        "HOME=/home/someone",
        "CLAUDE_CODE_CUSTOM_OAUTH_URL=other",
    ] {
        assert!(Paths::for_session(Some(&["env".into(), arg.into(), "claude".into()])).is_none());
    }
}

fn frame(panel: &mut Notice, screen: &Screen, rev: u64, cols: u16) -> bool {
    let ctx = Context::default();
    let frame = ctx.run(Default::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            panel.show(ui, screen, rev, cols, None);
        });
    });
    frame.shapes.iter().any(
        |shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.text().contains("Got it")),
    )
}

#[test]
fn a_patch_version_split_after_a_digit_is_reexamined_on_the_next_pty_revision() {
    let mut parser = ruca_terminal::Parser::default();
    let mut panel = Notice::default();
    parser.process(b"\x1b[?1049h\x1b[HClaude Code v2.1.26");
    assert!(!frame(&mut panel, parser.screen(), 1, 80));
    assert_eq!(panel.capable, Some(false));
    parser.process(b"0");
    assert!(!frame(&mut panel, parser.screen(), 2, 80));
    assert_eq!(panel.capable, Some(true));
    parser.process(b"\x1b[2J");
    assert!(!frame(&mut panel, parser.screen(), 3, 80));
    assert_eq!(panel.capable, Some(true));
    assert_eq!(panel.inspected, Some(2));
}

#[test]
fn a_resize_uses_the_live_pane_width_without_losing_the_header_or_reusing_a_stale_answer() {
    let mut parser = ruca_terminal::Parser::default();
    let mut panel = Notice::default();
    parser.process(b"Claude Code v2.1.261");
    assert!(!frame(&mut panel, parser.screen(), 1, 160));
    parser.process(b"\x1b[?1049h\x1b[HClaude Code v2.1.");
    assert!(!frame(&mut panel, parser.screen(), 2, 80));
    assert_eq!(panel.capable, None);
    parser.process(b"261");
    assert!(!frame(&mut panel, parser.screen(), 3, 80));
    assert_eq!(panel.capable, Some(true));
    parser.process(b"\x1b[2J");
    for (cols, min, show) in [
        (109, 110, false),
        (110, 110, true),
        (143, 144, false),
        (144, 144, true),
    ] {
        assert!(!frame(&mut panel, parser.screen(), 4, cols));
        panel.width = Some((cols, Instant::now() - Duration::from_secs(1)));
        panel.checked = true;
        panel.threshold = Some(min);
        assert_eq!(frame(&mut panel, parser.screen(), 4, cols), show);
    }
    let old = panel.width.unwrap().1;
    panel.checking = Some((old, Job::start(&Context::default(), || Ok(Some(REOPEN)))));
    panel.width = Some((140, Instant::now() - Duration::from_secs(2)));
    panel.checked = false;
    panel.threshold = None;
    let deadline = Instant::now() + Duration::from_secs(5);
    while panel.checking.is_some() {
        assert!(!frame(&mut panel, parser.screen(), 5, 140));
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert_eq!(panel.threshold, None);
    parser.process(b"\x1b[?1049l");
    assert!(!frame(&mut panel, parser.screen(), 6, 160));
    assert_eq!(panel.capable, None);
}

#[test]
fn got_it_is_shared_across_panes_and_persists_without_writing_to_the_terminal() {
    let mut h = Harness::builder()
        .with_size(egui::vec2(780., 220.))
        .build_state(
            |ctx, settings: &mut crate::state::Settings| {
                begin_frame(ctx, settings.claude_diff_panel_notice_seen);
                egui::CentralPanel::default().show(ctx, |ui| {
                    if !seen(ctx) {
                        banner(ui);
                    }
                });
                settings.claude_diff_panel_notice_seen |= seen(ctx);
            },
            serde_json::from_str("{}").unwrap(),
        );
    h.get_by_label("Got it").click();
    h.run_steps(3);
    assert!(h.query_by_label("Got it").is_none());
    let saved = serde_json::to_string(h.state()).unwrap();
    let restored: crate::state::Settings = serde_json::from_str(&saved).unwrap();
    assert!(restored.claude_diff_panel_notice_seen);
    let next = Context::default();
    begin_frame(&next, restored.claude_diff_panel_notice_seen);
    assert!(seen(&next));
    begin_frame(&next, false);
    assert!(!seen(&next));
}

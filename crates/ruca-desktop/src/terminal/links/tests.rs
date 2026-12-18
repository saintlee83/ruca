use super::*;
use crate::terminal::{LinkClick, cells::sample};
use std::{fs, io};

fn file(path: &str, line: usize, column: usize) -> Link {
    Link::File(Source {
        path: path.into(),
        position: (line != 0).then_some(Position { line, column }),
    })
}

fn workspace(files: &[&str], check: impl FnOnce(Workspace<'_>)) -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().canonicalize()?;
    for file in files {
        let target = path.join(file);
        fs::create_dir_all(target.parent().unwrap())?;
        fs::write(target, "first\n한글⚙z\nlast")?;
    }
    let root = Dir::open_ambient_dir(&path, cap_std::ambient_authority())?;
    check(Workspace {
        path: &path,
        root: &root,
    });
    Ok(())
}

#[test]
fn diagnostics_use_grid_columns_and_the_panes_current_directory() -> io::Result<()> {
    workspace(&["src/한.rs", "lib.rs", "src/lib.rs"], |w| {
        let cwd = w.path.join("src");
        let lookup = |line: &str, col| at(&sample(line), col, Some(w), &cwd, true);
        let loc = Some((6..15, file("src/한.rs", 2, 3)));
        assert_eq!(lookup("한글 (한.rs:2:3)", 6), loc);
        assert_eq!(lookup("한글 (한.rs:2:3)", 7), loc);
        assert_eq!(lookup("한글 (한.rs:2:3)", 14), loc);
        assert_eq!(lookup("한글 (한.rs:2:3)", 15), None);
        assert_eq!(lookup("lib.rs", 0).unwrap().1, file("src/lib.rs", 0, 0));
        assert_eq!(lookup("../lib.rs:2", 6).unwrap().1, file("lib.rs", 2, 1));
        assert!(at(&sample("한.rs:1"), 0, Some(w), &cwd, false).is_none());
        assert_eq!(
            at(&sample("https://example.org/a:1"), 10, None, &cwd, false)
                .unwrap()
                .1,
            Link::Url("https://example.org/a:1".into())
        );
    })
}

#[test]
fn git_renames_and_copies_cover_only_the_displayed_field_from_the_repository_root() -> io::Result<()>
{
    workspace(
        &[
            "src/new/app.ts",
            "src/한 글/새 이름.rs",
            "src/button/Button.tsx",
            "src/app.ts",
            "assets/icons/logo.png",
            "src/{group}/n}ew/a.ts",
        ],
        |w| {
            let cwd = w.path.join("src");
            for (line, first, last, destination) in [
                (
                    " rename src/{old => new}/app.ts (100%)",
                    8,
                    31,
                    "src/new/app.ts",
                ),
                (
                    " copy src/{old => new}/app.ts (83%)",
                    6,
                    29,
                    "src/new/app.ts",
                ),
                (
                    " src/{ => button}/Button.tsx | 0",
                    1,
                    28,
                    "src/button/Button.tsx",
                ),
                (" rename src/{sub => }/app.ts (100%)", 8, 28, "src/app.ts"),
                (
                    " assets/{img => icons}/logo.png | Bin 4 -> 9 bytes",
                    1,
                    31,
                    "assets/icons/logo.png",
                ),
                (
                    " src/{group}/{old => n}ew}/a.ts | 4 +++-",
                    1,
                    31,
                    "src/{group}/n}ew/a.ts",
                ),
            ] {
                let row = sample(line);
                let hit = |col| at(&row, col, Some(w), &cwd, true);
                assert_eq!(
                    hit(first),
                    Some((first..last, file(destination, 0, 0))),
                    "{line}"
                );
                assert_eq!(hit(last - 1), hit(first));
                assert!(hit(last).is_none());
            }
            let row = sample(" src/한 글/{이전 이름.rs => 새 이름.rs}   | 1 +");
            assert_eq!(
                at(&row, 18, Some(w), &cwd, true).unwrap().1,
                file("src/한 글/새 이름.rs", 0, 0)
            );
            for invalid in [
                " .../{a => b}/x | 2 +",
                "src/{a => b}/file",
                " rename src/{a => b}/file",
                " src/{a => b}/file | unsupported",
            ] {
                assert!(rename(invalid).is_none());
            }
        },
    )
}

#[test]
fn grep_context_prefers_the_longest_existing_reading_and_skips_the_payload() -> io::Result<()> {
    workspace(
        &[
            "src/a.ts",
            "src/a.ts-12-b.ts",
            "src/config.yaml-template",
            "src/v1.2/Makefile",
        ],
        |w| {
            let hit = |line: &str, col| at(&sample(line), col, Some(w), w.path, true);
            assert_eq!(
                hit("src/a.ts-11-  context", 1),
                Some((0..11, file("src/a.ts", 11, 1)))
            );
            assert_eq!(
                hit("src/a.ts-12-b.ts-11-x", 2),
                Some((0..19, file("src/a.ts-12-b.ts", 11, 1)))
            );
            assert_eq!(
                hit("src/a.ts:12:match", 4),
                Some((0..11, file("src/a.ts", 12, 1)))
            );
            assert_eq!(
                hit("src/a.ts:12:3:match", 4),
                Some((0..13, file("src/a.ts", 12, 3)))
            );
            assert_eq!(
                hit("src/config.yaml-template-7-key: 1", 0).unwrap().1,
                file("src/config.yaml-template", 7, 1)
            );
            assert!(hit("src/a.ts-11-x", 11).is_none());
            assert!(hit("src/a.ts-11-x", 12).is_none());
            assert!(hit("src/a.ts-0-x", 0).is_none());
            assert!(hit("src/a.ts:0", 0).is_none());
            assert!(hit("src/a.ts-999999999999999999999999-x", 0).is_none());
            assert!(hit("src/v1.2/Makefile-1-x", 0).is_none());
            assert!(hit("see src/a.ts-11-x", 4).is_none());
        },
    )
}

#[test]
fn go_module_escapes_win_over_loader_piece_readings() -> io::Result<()> {
    let go = "pkg/mod/github.com/!burnt!sushi/toml@v1.3.2/decode.go";
    workspace(&[go, "src/a.css", "loader/cjs.js"], |w| {
        let hit = |line: &str, col| at(&sample(line), col, Some(w), w.path, true);
        assert_eq!(
            hit(&format!("{go}:210 +0x276"), 29).unwrap().1,
            file(go, 210, 1)
        );
        assert_eq!(
            hit("loader/cjs.js!src/a.css", 15),
            Some((14..23, file("src/a.css", 0, 0)))
        );
        assert_eq!(
            hit("loader/cjs.js!src/a.css", 4),
            Some((0..13, file("loader/cjs.js", 0, 0)))
        );
    })
}

#[test]
fn aliases_outside_files_and_metadata_are_not_opened() -> io::Result<()> {
    let outside = tempfile::tempdir()?;
    fs::write(outside.path().join("other.rs"), "other")?;
    workspace(&["src/file.rs", ".git/config"], |w| {
        let hit = |line: &str| at(&sample(line), 0, Some(w), w.path, true);
        for missing in [
            "../file.rs",
            ".git/config",
            "src/../../file.rs",
            "file:///tmp/file.rs",
            "src",
            "src/missing.rs",
        ] {
            assert!(hit(missing).is_none(), "{missing}");
        }
        assert!(hit(outside.path().join("other.rs").to_str().unwrap()).is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), w.path.join("escape")).unwrap();
            std::os::unix::fs::symlink(w.path.join("src/file.rs"), w.path.join("alias.rs"))
                .unwrap();
            assert!(hit("escape/other.rs:3").is_none());
            assert!(hit("alias.rs:1").is_none());
        }
    })
}

#[test]
fn editor_positions_are_one_based_and_clamped_to_the_named_line() {
    let text = "one\n한글z\n";
    for (line, column, at) in [(1, 1, 0), (2, 1, 4), (2, 3, 10), (2, 900, 11), (9, 12, 12)] {
        assert_eq!(Position { line, column }.byte(text), at);
    }
}

#[test]
fn a_diagnostic_focuses_source_in_the_active_group_and_preserves_edits() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let name = "snippet.md";
    let path = Path::new(name);
    let original = "start\n한글z\nend";
    fs::write(workspace.join(path), original)?;
    h.state_mut().settings.markdown_view = "preview".into();
    h.state_mut().settings.autosave = false;
    h.state_mut()
        .benches
        .get_mut(&workspace)
        .unwrap()
        .move_to_group(1, true, false, false);
    h.run_steps(2);
    let ctx = h.ctx.clone();
    let open = |h: &mut egui_kittest::Harness<'_, crate::Desktop>, line: &str| {
        let explorer = h.state().explorer.as_ref().unwrap();
        let w = Workspace {
            path: &workspace,
            root: &explorer.root,
        };
        let (_, link) = at(&sample(line), 0, Some(w), &workspace, true).unwrap();
        h.state_mut().open_link(&ctx, link, LinkClick::Elsewhere);
        h.run_steps(4);
    };
    open(&mut h, "snippet.md:2:3");
    let tabs = &h.state().benches[&workspace];
    assert!(tabs.in_group(tabs.front));
    assert!(matches!(tabs.front(),Some(crate::Tab::File(file)) if file == path));
    let editor = tabs.editor_id(&workspace, path).with("source");
    let cursor = || {
        eframe::egui::TextEdit::load_state(&ctx, editor)
            .unwrap()
            .cursor
            .char_range()
            .unwrap()
            .primary
            .index
    };
    assert_eq!(cursor(), 8);
    assert_eq!(ctx.memory(|m| m.focused()), Some(editor));
    assert!(!h.state().previews.contains(path));
    assert!(h.state().link_asking.is_none());
    h.input_mut()
        .events
        .push(eframe::egui::Event::Text("X".into()));
    h.run_steps(3);
    open(&mut h, "snippet.md-3-end");
    assert_eq!(cursor(), 11);
    let explorer = h.state().explorer.as_ref().unwrap();
    assert!(explorer.documents[explorer.active].dirty());
    assert_eq!(
        explorer.documents[explorer.active].text,
        "start\n한글Xz\nend"
    );
    assert_eq!(fs::read_to_string(workspace.join(path))?, original);
    Ok(())
}

#[test]
fn navigation_rechecks_the_clicked_file_before_opening_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    let path = workspace.join("gone.rs");
    fs::write(&path, "one\ntwo\n")?;
    let ctx = h.ctx.clone();
    h.state_mut()
        .open_link(&ctx, file("gone.rs", 2, 1), LinkClick::Open);
    fs::remove_file(&path)?;
    h.run_steps(3);
    assert!(h.state().explorer.as_ref().unwrap().documents.is_empty());
    assert!(h.state().open_failed.is_none());
    assert!(h.state().link_asking.is_none());
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn command_click_uses_the_live_shells_osc7_folder_after_wide_text() -> io::Result<()> {
    use crate::terminal::Terminal;
    use eframe::egui::{self, Event, Modifiers, PointerButton};
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir()?;
    let workspace = temp.path().canonicalize()?;
    fs::create_dir(workspace.join("sub"))?;
    fs::write(workspace.join("sub/thing.rs"), "line one\nhello")?;
    let root = Dir::open_ambient_dir(&workspace, cap_std::ambient_authority())?;
    let store = ruca_sessions::Store::at(&workspace)?;
    let argv = [
        "/bin/sh", "-f", "-c",
        r#"printf '\033]7;file://localhost%s/sub\007한글 (thing.rs:2:3)' "$PWD"; IFS= read -r stop"#,
    ].map(std::ffi::OsString::from);
    let session = store.start(&workspace, &argv, &std::env::current_exe()?)?;
    struct Stop(ruca_sessions::Session);
    impl Drop for Stop {
        fn drop(&mut self) {
            let _ = self.0.stop();
        }
    }
    let _stop = Stop(store.open(session.id())?);
    let pane = Terminal::attach(session)?;
    let input = pane.input_id();
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(860., 400.))
        .build_ui_state(
            |ui, (terminal, opened)| {
                let links = Workspace {
                    path: &workspace,
                    root: &root,
                };
                let (hit, _) = Terminal::show_in(terminal, ui, Some(links));
                if hit.is_some() {
                    *opened = hit;
                }
            },
            (pane, None),
        );
    crate::configure_style(&h.ctx);
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.state().0.reported_dir().is_none() {
        h.step();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(3);
    let font = crate::theme::terminal_font(&h.ctx);
    let width = h.ctx.fonts(|f| f.glyph_width(&font, 'M'));
    let pos = h.ctx.read_response(input).unwrap().rect.min + egui::vec2(4. + 8.5 * width, 10.);
    let modifiers = Modifiers::COMMAND | Modifiers::MAC_CMD;
    for pressed in [true, false] {
        h.input_mut().modifiers = modifiers;
        h.input_mut().events.extend([
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            },
        ]);
        h.step();
    }
    let (link, click) = h.state().1.as_ref().unwrap();
    assert_eq!(*link, file("sub/thing.rs", 2, 3));
    assert!(matches!(click, LinkClick::Open));
    Ok(())
}

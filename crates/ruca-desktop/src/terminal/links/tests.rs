use super::*;
use crate::terminal::{LinkClick, cells::sample};
use std::{fs, io};

pub(super) fn file(path: &str, line: usize, column: usize) -> Link {
    Link::File(Source {
        path: path.into(),
        position: (line != 0).then_some(Position { line, column }),
    })
}

/// What a click with the command key leads to from one workspace alone.
fn at(
    line: &Line,
    column: usize,
    workspace: Option<Workspace<'_>>,
    cwd: &Path,
    command: bool,
) -> Option<(Range<usize>, Link)> {
    let scope = workspace.filter(|_| command).map(|w| scope(w, cwd));
    super::at(line, column, scope.as_ref())
}

pub(super) fn scope(workspace: Workspace<'_>, cwd: &Path) -> Scope {
    Scope {
        here: workspace.path.to_owned(),
        cwd: cwd.to_owned(),
        home: None,
        others: vec![],
    }
}

pub(super) fn workspace(files: &[&str], check: impl FnOnce(Workspace<'_>)) -> io::Result<()> {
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
fn stack_frames_keep_the_entire_parenthesized_directory_and_location() -> io::Result<()> {
    let path = "demo (copy)/app.js";
    workspace(&[path, "copy", "demo", "a.ts"], |w| {
        for shown in [w.path.join(path).display().to_string(), path.to_owned()] {
            let printed = format!("{shown}:12:11");
            let row = sample(&format!("    at fn ({printed})"));
            let span = row.occurrences(&printed)[0].clone();
            for col in span.clone() {
                assert_eq!(
                    at(&row, col, Some(w), w.path, true),
                    Some((span.clone(), file(path, 12, 11))),
                    "grid column {col} in {printed}"
                );
            }
            for col in [span.start - 1, span.end] {
                assert!(at(&row, col, Some(w), w.path, true).is_none());
            }
            assert!(at(&row, span.start, Some(w), w.path, false).is_none());
            assert!(at(&row, span.start, None, w.path, true).is_none());
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(w.path.join("demo (copy)"), w.path.join("alias (copy)"))
                .unwrap();
            let row = sample("at fn (alias (copy)/app.js:12:11)");
            let col = row.occurrences("app.js")[0].start;
            assert!(at(&row, col, Some(w), w.path, true).is_none());
        }
        for invalid in [
            "../outside demo (copy)/app.js",
            ".git/private demo (copy)/app.js",
            "unknown demo (copy)/app.js:0",
            "demo (copy)/missing.js",
        ] {
            let row = sample(&format!("at fn ({invalid})"));
            let col = row.occurrences(".js")[0].start;
            assert!(at(&row, col, Some(w), w.path, true).is_none(), "{invalid}");
        }
        for (text, span, link) in [
            ("(a.ts:1:2)", 1..9, file("a.ts", 1, 2)),
            ("at a.ts (deleted)", 3..7, file("a.ts", 0, 0)),
            ("demo (copy)/app.js:12:match", 0..21, file(path, 12, 1)),
        ] {
            let row = sample(text);
            let lookup = |col| at(&row, col, Some(w), w.path, true);
            assert_eq!(lookup(span.end - 1), Some((span.clone(), link)), "{text}");
            assert!(lookup(span.end).is_none(), "{text}");
        }
    })
}

#[test]
fn spaced_frames_stay_inside_the_panes_directory_and_their_grid_spans() -> io::Result<()> {
    let path = "src/한 글 (복사)/새 파일.rs";
    let other = "src/b (2)/c.ts";
    workspace(
        &[path, other, "src/a.ts", "src/한 글 (복사)/새"],
        |w| {
            let cwd = w.path.join("src");
            let row = sample(
                "참고 a.ts ./한 글 (복사)/새 파일.rs:2:3 b (2)/c.ts, https://example.org/a:1",
            );
            for (printed, target) in [
                ("a.ts", file("src/a.ts", 0, 0)),
                ("./한 글 (복사)/새 파일.rs:2:3", file(path, 2, 3)),
                ("b (2)/c.ts", file(other, 0, 0)),
                (
                    "https://example.org/a:1",
                    Link::Url("https://example.org/a:1".into()),
                ),
            ] {
                let span = row.occurrences(printed)[0].clone();
                for col in span.clone() {
                    assert_eq!(
                        at(&row, col, Some(w), &cwd, true),
                        Some((span.clone(), target.clone())),
                        "grid column {col} in {printed}"
                    );
                }
                assert!(at(&row, span.end, Some(w), &cwd, true).is_none());
            }
            assert!(at(&row, 10, Some(w), w.path, true).is_none());
        },
    )
}

#[test]
fn a_filename_before_a_space_does_not_hide_the_whole_diagnostic() -> io::Result<()> {
    let path = "demo (copy)/a.test file.rs";
    let wide = "demo (copy)/a.test 두  번째 파일.rs";
    workspace(
        &["demo (copy)/a.test", path, wide, "file.rs", "파일.rs"],
        |w| {
            for (prefix, name, suffix) in [
                ("", path, ""),
                ("    at fn (", path, ")."),
                ("한글 at fn (", wide, ")"),
                ("참고 ", wide, "."),
            ] {
                let printed = format!("{name}:12:11");
                let row = sample(&format!("{prefix}{printed}{suffix}"));
                let span = row.occurrences(&printed)[0].clone();
                for col in span.clone() {
                    assert_eq!(
                        at(&row, col, Some(w), w.path, true),
                        Some((span.clone(), file(name, 12, 11))),
                        "grid column {col} in {printed}"
                    );
                }
                assert!(at(&row, span.end, Some(w), w.path, true).is_none());
            }
        },
    )
}

#[test]
fn dotted_folder_names_remain_intact_next_to_separate_existing_files() -> io::Result<()> {
    let direct = "demo.v1 (copy)/app.rs";
    let longer = "demo.v1 name (copy)/app.rs";
    let repeated = "demo.v1  (copy)/app.rs";
    let first = "src/longer-than-the-following-path.ts";
    let after = "name (copy)/app.rs";
    workspace(&[direct, longer, repeated, after, first, "b.ts"], |w| {
        for name in [direct, longer, repeated, after] {
            let printed = format!("{name}:4:2");
            let row = sample(&format!("{first} {printed} b.ts https://example.org"));
            for (piece, target) in [
                (first, file(first, 0, 0)),
                (&printed, file(name, 4, 2)),
                ("b.ts", file("b.ts", 0, 0)),
                (
                    "https://example.org",
                    Link::Url("https://example.org".into()),
                ),
            ] {
                let span = row.occurrences(piece)[0].clone();
                for col in span.clone() {
                    assert_eq!(
                        at(&row, col, Some(w), w.path, true),
                        Some((span.clone(), target.clone())),
                        "{col} in {printed}"
                    );
                }
                assert!(at(&row, span.end, Some(w), w.path, true).is_none());
            }
        }
        let row = sample("demo.v1 (copy)/app.rs b.ts");
        assert_eq!(
            at(&row, 0, Some(w), w.path, true).unwrap().1,
            file(direct, 0, 0)
        );
        assert_eq!(
            at(&row, 22, Some(w), w.path, true).unwrap().1,
            file("b.ts", 0, 0)
        );
    })
}

#[test]
fn a_missing_extensionless_frame_does_not_claim_the_next_path() -> io::Result<()> {
    let joined = "demo (copy)/My Documents/src/main.rs";
    workspace(
        &[
            "src/main.rs",
            "src/Makefile",
            "src/한글.rs",
            "real (copy)/Makefile",
            "Documents/src/main.rs",
            joined,
            "file.rs",
            "copy",
        ],
        |w| {
            for (left, right, target) in [
                (
                    "missing (copy)/Makefile",
                    "src/main.rs",
                    file("src/main.rs", 0, 0),
                ),
                (
                    "missing (copy)/README",
                    "src/Makefile:4",
                    file("src/Makefile", 4, 1),
                ),
                (
                    "한글 (복사)/설정",
                    "src/한글.rs:2:3",
                    file("src/한글.rs", 2, 3),
                ),
                (
                    "real (copy)/Makefile",
                    "src/main.rs",
                    file("src/main.rs", 0, 0),
                ),
                (
                    "src/missing (copy)/Makefile",
                    "src/main.rs:2:3",
                    file("src/main.rs", 2, 3),
                ),
            ] {
                let row = sample(&format!("{left} {right}"));
                let span = row.occurrences(right)[0].clone();
                for col in span.clone() {
                    assert_eq!(
                        at(&row, col, Some(w), w.path, true),
                        Some((span.clone(), target.clone())),
                        "grid column {col} in {left} {right}"
                    );
                }
                assert!(at(&row, span.start - 1, Some(w), w.path, true).is_none());
            }
            let printed = format!("{joined}:2:3");
            let row = sample(&printed);
            for col in 0..printed.len() {
                assert_eq!(
                    at(&row, col, Some(w), w.path, true),
                    Some((0..printed.len(), file(joined, 2, 3)))
                );
            }
            for bad in [
                "missing (copy)/src/main.rs",
                "missing (copy)/ src/main.rs",
                "missing (copy)/Makefile file.rs",
                "missing (copy)/Makefile .git/src/main.rs",
                "missing (copy)/Makefile ../src/main.rs",
            ] {
                let row = sample(bad);
                assert!(
                    at(&row, bad.len() - 1, Some(w), w.path, true).is_none(),
                    "{bad}"
                );
            }
        },
    )
}

#[test]
fn rejected_spaced_directory_cannot_reopen_its_suffix_in_the_pane() -> io::Result<()> {
    workspace(
        &["name (copy)/app.js", "name", "copy", "app.js", "file.rs"],
        |w| {
            for bad in [
                "/outside/demo.v1 name (copy)/app.js:12:11",
                "../outside/demo.v1 name (copy)/app.js:12:11",
                ".git/private.v1 name (copy)/app.js:12:11",
                "at fn (/outside/demo.v1 name (copy)/app.js:12:11)",
                "/outside/path name (copy)/app.js:12:11",
                "/outside/path name (copy)/a.test file.rs:12:11",
                "/outside/demo.v1 name (copy)/app.js:12:match",
                "/outside/demo.v1  name (copy)/app.js:12:11",
            ] {
                let row = sample(bad);
                for col in 0..bad.len() {
                    assert_eq!(
                        at(&row, col, Some(w), w.path, true),
                        None,
                        "grid column {col} in {bad}"
                    );
                }
            }
        },
    )
}

#[test]
fn spaced_folder_boundaries_follow_stack_frame_syntax_on_both_platforms() {
    for path in ["/tmp/demo (copy)/app.js", r"C:\Users\me\proj (2)\app.js"] {
        let text = format!("    at fn ({path}:12:11)");
        let span = text.find(path).unwrap()..text.len() - 1;
        assert_eq!(
            spaced_frames(&text, text.find("app.js").unwrap(), |_| false),
            std::slice::from_ref(&span)
        );
        assert_eq!(
            diagnostic(&text[span]),
            Some((
                path,
                Position {
                    line: 12,
                    column: 11
                }
            ))
        );
    }
    for text in [
        "(/tmp/a.ts:1:2)",
        "at /tmp/a.ts (deleted)",
        "src/a.ts src/b (copy)/c.ts",
        "src/a.ts ./b (copy)/c.ts",
        "/tmp/a https://host/b (copy)/c.ts",
        "https://example.org/demo (copy)/app.js",
        "/tmp/demo (two words)/app.js",
        "/tmp/demo ((copy))/app.js",
        "/tmp/demo\t(copy)/app.js",
        "/tmp/demo a b c d e f g h i j (copy)/app.js",
    ] {
        assert!(
            spaced_frames(text, 1, |name| name == "src/a.ts").is_empty(),
            "{text}"
        );
    }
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
fn quotes_or_a_line_of_its_own_hold_a_name_with_spaces_together() -> io::Result<()> {
    let spaced = "내 문서/a b.rs";
    workspace(&[spaced, "b.rs", "it's/c d.rs", "x"], |w| {
        let hit = |line: &str, part: &str| {
            let row = sample(line);
            let column = row.occurrences(part)[0].start;
            at(&row, column, Some(w), w.path, true)
        };
        for quote in ["'", "\"", "`"] {
            let line = format!("open {quote}{spaced}:2:3{quote}, b.rs");
            let inside = Some((6..24, file(spaced, 2, 3)));
            for part in ["내", " 문서", "b.rs:2"] {
                assert_eq!(hit(&line, part), inside, "{part} in {line}");
            }
            assert_eq!(hit(&line, "open"), None);
        }
        // As `find` and `git ls-files` print it.
        assert_eq!(
            hit(&format!("  ./{spaced}  "), "문서"),
            Some((2..18, file(spaced, 0, 0)))
        );
        // Between other words nothing says where the name begins.
        assert_eq!(hit(&format!("open {spaced} now"), "문서"), None);
        // What stands between two quoted names is none.
        assert_eq!(
            hit("'x' b.rs 'x'", "b.rs"),
            Some((4..8, file("b.rs", 0, 0)))
        );
        assert_eq!(hit("'it's/c d.rs'", "d.rs"), None);
        // A printed address of a file is one word, with its spaces written out.
        #[cfg(unix)]
        {
            let url = url::Url::from_file_path(w.path.join(spaced)).unwrap();
            assert_eq!(
                hit(&format!("see {url}:7."), "file:").unwrap().1,
                file(spaced, 7, 1)
            );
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
    let open = |h: &mut egui_kittest::Harness<'_, crate::Desktop>, line: &str, col| {
        let explorer = h.state().explorer.as_ref().unwrap();
        let w = Workspace {
            path: &workspace,
            root: &explorer.root,
        };
        let (_, link) = at(&sample(line), col, Some(w), &workspace, true).unwrap();
        h.state_mut().open_link(&ctx, link, LinkClick::Elsewhere);
        h.run_steps(4);
    };
    open(&mut h, "snippet.md:2:3", 0);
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
    open(&mut h, "snippet.md-3-end", 0);
    assert_eq!(cursor(), 11);
    let explorer = h.state().explorer.as_ref().unwrap();
    assert!(explorer.documents[explorer.active].dirty());
    assert_eq!(
        explorer.documents[explorer.active].text,
        "start\n한글Xz\nend"
    );
    assert_eq!(fs::read_to_string(workspace.join(path))?, original);

    let nested = Path::new("demo (copy)/next.rs");
    fs::create_dir(workspace.join("demo (copy)"))?;
    fs::write(workspace.join(nested), original)?;
    open(&mut h, "at fn (demo (copy)/next.rs:2:3)", 12);
    let tabs = &h.state().benches[&workspace];
    assert!(tabs.in_group(tabs.front));
    assert!(matches!(tabs.front(),Some(crate::Tab::File(file)) if file == nested));
    assert_eq!(
        ctx.memory(|m| m.focused()),
        Some(tabs.editor_id(&workspace, nested).with("source"))
    );
    assert!(h.state().link_asking.is_none());
    Ok(())
}

#[test]
fn navigation_rechecks_the_clicked_file_before_opening_it() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = crate::tests::window(root.path())?;
    let workspace = h.state().workspace.clone().unwrap();
    fs::create_dir(workspace.join("demo (copy)"))?;
    let path = workspace.join("demo (copy)/gone.rs");
    fs::write(&path, "one\ntwo\n")?;
    let ctx = h.ctx.clone();
    let links = Workspace {
        path: &workspace,
        root: &h.state().explorer.as_ref().unwrap().root,
    };
    let row = sample("at fn (demo (copy)/gone.rs:2) https://example.org/help");
    let (_, source) = at(&row, 12, Some(links), &workspace, true).unwrap();
    let (_, url) = at(&row, 35, Some(links), &workspace, true).unwrap();
    assert_eq!(source, file("demo (copy)/gone.rs", 2, 1));
    assert_eq!(url, Link::Url("https://example.org/help".into()));
    h.state_mut().open_link(&ctx, source, LinkClick::Open);
    fs::remove_file(&path)?;
    h.run_steps(3);
    assert!(h.state().explorer.as_ref().unwrap().documents.is_empty());
    assert!(h.state().open_failed.is_none());
    assert!(h.state().link_asking.is_none());

    h.state_mut().settings.links_in_ruca = None;
    h.state_mut().open_link(&ctx, url.clone(), LinkClick::Open);
    assert_eq!(h.state().link_asking, Some(url));
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn command_click_uses_the_live_shells_osc7_folder_after_wide_text() -> io::Result<()> {
    use crate::terminal::Terminal;
    use eframe::egui::{self, Event, Modifiers, PointerButton};
    use egui_kittest::kittest::Queryable;
    use std::time::{Duration, Instant};

    let temp = tempfile::tempdir()?;
    let workspace = temp.path().canonicalize()?;
    fs::create_dir(workspace.join("sub"))?;
    fs::write(workspace.join("sub/thing.rs"), "line one\nhello")?;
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
                let (hit, _) = Terminal::show_in(terminal, ui, Some(&workspace), &[]);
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
    // A click counts once the pane has said where the text leads.
    h.input_mut().modifiers = modifiers;
    h.input_mut().events.push(Event::PointerMoved(pos));
    while h.query_by_label("sub/thing.rs:2").is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
        h.step();
    }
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

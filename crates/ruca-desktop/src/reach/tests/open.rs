//! The disk of the workspace that is open falls silent.
use super::*;
use crate::{Tab, document::held::Held, explorer::copy, image_decode::Revision, watch};

const NOTICE: &str = "The disk of alpha does not answer";

/// A window with alpha open and its notes edited, on a thread that waits for a disk as long as the
/// one of the app.
fn editing(root: &Path) -> io::Result<(Window, PathBuf)> {
    let store = profile(root, &["alpha", "beta"], "alpha")?;
    let path = root.canonicalize()?.join("alpha");
    fs::write(path.join("other"), "from the disk")?;
    let mut h = window(store)?;
    h.state_mut().settings.autosave = false;
    until(&mut h, "both are listed", |h| {
        open(h, "alpha") && listed(h, "alpha") && listed(h, "beta")
    });
    h.state_mut().next = Some(Navigation::File("notes".into()));
    until(&mut h, "the notes open", |h| editor(h).documents.len() == 1);
    h.state_mut().explorer.as_mut().unwrap().documents[0].text = "typed".into();
    h.run_steps(2);
    Ok((h, path))
}

fn on_disk(folder: &Path, name: &str) -> io::Result<String> {
    fs::read_to_string(folder.join(name))
}

fn editor(h: &Window) -> &crate::explorer::Explorer {
    h.state().explorer.as_ref().unwrap()
}

/// Till the window says it by itself.
fn told(h: &mut Window) {
    h.state_mut().follows_disk = true;
    until(h, "the window says so", |h| {
        h.query_by_label(NOTICE).is_some()
    });
}

/// What hangs never ends, so any limit will do that a busy computer keeps.
fn seconds<T>(what: &str, work: impl FnOnce() -> T) -> T {
    let began = Instant::now();
    let done = work();
    assert!(began.elapsed() < Duration::from_secs(60), "{what}");
    done
}

#[test]
fn the_window_goes_on_while_the_disk_of_its_workspace_is_silent() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    quickly(|| {
        let (mut h, path) = editing(root.path())?;
        let away = Away::new(&path)?;
        told(&mut h);
        h.get_by_label("Retry");
        seconds("it draws", || h.run_steps(100));

        // Saving fails, and says that. The edits stay, and are not taken for a conflict.
        let ctx = h.ctx.clone();
        assert!(!seconds("it saves", || h.state_mut().save_file(&ctx)));
        let error = h.state_mut().error.take().unwrap();
        let said = "does not answer. The file is not saved yet. Your edits stay in this window.";
        assert!(error.ends_with(said), "{error}");
        let notes = &editor(&h).documents[0];
        assert!(notes.text == "typed" && notes.dirty() && !notes.stale);
        assert_eq!(on_disk(&path, "notes")?, "saved");

        // Another file gets its tab, which says why it is empty, and the tabs can be changed.
        h.state_mut().next = Some(Navigation::File("other".into()));
        seconds("a file opens", || h.run_steps(5));
        h.get_by_label("Its disk does not answer yet. The file opens once it does.");
        let tabs = &h.state().benches[&path];
        assert!(matches!(tabs.front(), Some(Tab::File(file)) if file == Path::new("other")));
        let front = |h: &mut Window, tab: usize| {
            h.state_mut().benches.get_mut(&path).unwrap().focus(tab);
            h.run_steps(3);
        };
        seconds("the tabs change", || front(&mut h, 0));
        assert!(h.state().error.is_none());
        // Neither is said to be deleted.
        assert!(!h.state().gone_files.has(Path::new("notes")));

        for page in [Page::Settings, Page::Tasks, Page::Workbench] {
            h.state_mut().page = page;
            seconds("the pages change", || h.run_steps(5));
        }
        let chat = path.clone();
        seconds("a chat opens", || {
            h.state_mut().open_chat_draft(chat);
            h.run_steps(5);
        });
        assert!(h.state().error.is_none(), "{:?}", h.state().error);

        // Quitting asks, says what could not be written, and does not go on without an answer.
        h.state_mut().next = Some(Navigation::Quit);
        h.run_steps(3);
        h.get_by_label("Unsaved Changes");
        h.get_all_by_label("Save").last().unwrap().click();
        seconds("it tries to save", || h.run_steps(3));
        h.get_by_label("Unsaved Changes");
        assert!(h.query_all_by_label_contains(said).next().is_some());
        assert!(h.state().has_edits());
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        h.state_mut().error = None;

        // All of it is there when the disk is back, without a click.
        away.end()?;
        until(&mut h, "it answers", |h| {
            h.query_by_label(NOTICE).is_none() && editor(h).documents.len() == 2
        });
        let other = editor(&h).documents.iter().find(|doc| !doc.dirty());
        assert_eq!(other.unwrap().text, "from the disk");
        h.state_mut().explorer.as_mut().unwrap().active = 0;
        assert!(h.state_mut().save_file(&ctx), "{:?}", h.state().error);
        assert_eq!(on_disk(&path, "notes")?, "typed");
        Ok(())
    })
}

#[test]
fn a_silent_workspace_can_be_left_and_the_window_can_end() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    quickly(|| {
        let (mut h, path) = editing(root.path())?;
        let away = Away::new(&path)?;
        told(&mut h);
        go(&mut h, "beta");
        until(&mut h, "it asks for the edits", |h| {
            h.query_by_label("Unsaved Changes").is_some()
        });
        h.get_by_label("Don't Save").click();
        until(&mut h, "beta opens", |h| open(h, "beta"));
        // The notice was about the workspace that is open.
        until(&mut h, "the notice goes", |h| {
            h.query_by_label(NOTICE).is_none()
        });
        go(&mut h, "alpha");
        h.run_steps(4);
        assert!(open(&h, "beta"));
        seconds("the app ends", || {
            eframe::App::on_exit(h.state_mut(), None);
        });
        assert_eq!(on_disk(&path, "notes")?, "saved");
        away.end()
    })
}

#[test]
fn a_retry_asks_the_disk_again_and_the_notice_comes_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    quickly(|| {
        let (mut h, path) = editing(root.path())?;
        let away = Away::new(&path)?;
        told(&mut h);
        h.get_by_label("Retry").click();
        until(&mut h, "it is asked", |h| {
            h.query_by_label(NOTICE).is_none()
        });
        assert!(h.state().silent());
        until(&mut h, "it says so again", |h| {
            h.query_by_label(NOTICE).is_some()
        });
        away.end()?;
        until(&mut h, "it answers", |h| {
            h.query_by_label(NOTICE).is_none() && !h.state().silent()
        });
        Ok(())
    })
}

/// The disk answers when it is asked, and then neither reads nor writes these files.
#[test]
fn files_that_take_too_long_open_and_land_beside_the_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    quickly(|| {
        let (mut h, path) = editing(root.path())?;
        fs::write(path.join("opens-late"), "late")?;
        let ctx = h.ctx.clone();
        let reading = Held::new("opens-late");
        h.state_mut().next = Some(Navigation::File("opens-late".into()));
        seconds("a file opens", || h.run_steps(5));
        assert!(h.state().error.is_none() && editor(&h).documents.len() == 1);
        h.get_by_label("Its disk does not answer yet. The file opens once it does.");
        drop(reading);
        until(&mut h, "it opens late", |h| {
            editor(h).documents.iter().any(|doc| doc.text == "late")
        });

        let editor_of = |h: &mut Window| h.state_mut().explorer.take().unwrap();
        let mut explorer = editor_of(&mut h);
        explorer.documents.reverse();
        explorer.active = 0;
        explorer.documents[0].text = "later".into();
        h.state_mut().explorer = Some(explorer);
        let writing = Held::new("opens-late");
        assert!(!h.state_mut().save_file(&ctx));
        assert!(h.state_mut().error.take().is_some());
        // Autosave does not say it each time, and still saves the files behind this one.
        h.state_mut().settings.autosave = true;
        h.state_mut().edited_at = Some(Instant::now());
        until(&mut h, "the notes are saved", |_| {
            on_disk(&path, "notes").is_ok_and(|text| text == "typed")
        });
        assert!(h.state().error.is_none(), "{:?}", h.state().error);
        drop(writing);
        until(&mut h, "it lands", |h| {
            editor(h).documents.iter().all(|doc| !doc.dirty())
        });
        assert_eq!(on_disk(&path, "opens-late")?, "later");
        Ok(())
    })
}

#[test]
fn nothing_in_the_tree_begins_or_changes_on_a_silent_disk() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    profile(root.path(), &["alpha"], "alpha")?;
    let path = root.path().join("alpha");
    fs::create_dir(path.join("folder"))?;
    let names = |path: &Path| -> io::Result<Vec<_>> {
        let names = fs::read_dir(path)?.map(|entry| Ok(entry?.file_name()));
        let mut names = names.collect::<io::Result<Vec<_>>>()?;
        names.sort();
        Ok(names)
    };
    let before = names(&path)?;
    let mut e = crate::explorer::Explorer::open(&path)?;
    quickly(|| {
        e.preview("notes".into())?;
        let notes = Path::new("notes");
        assert!(e.revisions([notes].into_iter()).unwrap()[notes].is_some());
        let files = crate::terminal::LinkWorkspace {
            path: &path,
            root: &e.root,
        };
        assert!(Revision::outdated(
            &egui::Context::default(),
            files,
            notes,
            None
        )?);
        let rows = || copy::DragRows::capture(&e, &path, &[notes.to_owned()]);
        let dragged = rows()?;
        let away = Away::new(&path)?;
        let folder = Path::new("folder");
        let refused = [
            rows().map(drop),
            dragged.resolve(&e, &path, true, None).map(drop),
            copy::Destination::new(&e, folder).map(drop),
        ];
        for refused in refused {
            assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::TimedOut);
        }
        let refused = [
            e.create(Path::new(""), "new", false).map(drop),
            e.duplicate(notes).map(drop),
            e.move_into(notes, folder).map(drop),
            e.relocate(notes, "moved".into()).map(drop),
            e.reload(),
            e.picture(notes).map(drop),
        ];
        for refused in refused {
            assert_eq!(refused.unwrap_err().kind(), io::ErrorKind::TimedOut);
        }
        // What is known stays: the name, the text, and that a picture did not change.
        assert_eq!(e.spelled(notes), notes);
        assert!(
            e.current(notes)
                .is_some_and(|doc| doc.text == "saved" && !doc.stale)
        );
        assert!(e.revisions([notes].into_iter()).is_none());
        let files = crate::terminal::LinkWorkspace {
            path: &path,
            root: &e.root,
        };
        assert!(!Revision::outdated(
            &egui::Context::default(),
            files,
            notes,
            None
        )?);
        away.end()
    })?;
    assert_eq!(names(&path)?, before);
    Ok(())
}

#[test]
fn what_a_frame_knew_of_a_file_stays_while_its_disk_is_silent() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    profile(root.path(), &["alpha"], "alpha")?;
    let path = root.path().join("alpha");
    let ctx = egui::Context::default();
    let there = |name: &str| {
        let mut there = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            there = watch::known(ctx, &path, "file", path.join(name), Path::is_file);
        });
        there
    };
    quickly(|| {
        assert!(there("notes"));
        let away = Away::new(&path)?;
        assert!(reach::answers(&path).is_err());
        for _ in 0..3 {
            watch::ask_again(&ctx);
            assert!(there("notes"));
        }
        // One nobody asked about is not said to be there.
        assert!(!there("other"));
        away.end()
    })
}

#[test]
fn a_disk_that_takes_some_seconds_is_not_said_to_be_silent() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    quickly(|| {
        let store = profile(root.path(), &["alpha", "beta"], "alpha")?;
        let mut h = window(store)?;
        until(&mut h, "both are listed", |h| {
            open(h, "alpha") && listed(h, "alpha") && listed(h, "beta")
        });
        let path = h.state().workspace.clone().unwrap();
        let away = Away::new(&path)?;
        h.state_mut().follows_disk = true;
        // Asked after a second, it would have been given up a second before the end of this.
        let began = Instant::now();
        while began.elapsed() < ASK_EVERY + LIMIT + Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(5));
            h.step();
            assert!(!h.state().silent() && h.query_by_label(NOTICE).is_none());
        }
        away.end()
    })
}

#[test]
fn a_save_that_lands_late_leaves_nothing_behind() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    quickly(|| {
        let (mut h, path) = editing(root.path())?;
        fs::write(path.join("typed-back"), "one")?;
        h.state_mut().next = Some(Navigation::File("typed-back".into()));
        until(&mut h, "it opens", |h| editor(h).documents.len() == 2);
        let ctx = h.ctx.clone();
        let text = |h: &mut Window, text: &str| {
            h.state_mut().explorer.as_mut().unwrap().documents[1].text = text.into();
        };
        // On a busy computer the look at the file before can take too long already.
        let begin = |h: &mut Window, ctx: &egui::Context| {
            let limit = Instant::now() + Duration::from_secs(90);
            while h.state_mut().explorer.as_mut().unwrap().documents[1].landed() {
                assert!(Instant::now() < limit && !h.state_mut().save_file(ctx));
            }
        };
        // What is said of it goes once it is not true any more.
        h.state_mut().explorer.as_mut().unwrap().documents[0].discard();
        text(&mut h, "two");
        let writing = Held::new("typed-back");
        begin(&mut h, &ctx);
        assert!(h.state().error.as_ref().unwrap().contains("not saved yet"));
        drop(writing);
        until(&mut h, "it lands", |h| h.state().error.is_none());
        assert_eq!(on_disk(&path, "typed-back")?, "two");

        // Typed back to what the file had, there is nothing to save until the other text lands.
        text(&mut h, "three");
        let writing = Held::new("typed-back");
        begin(&mut h, &ctx);
        text(&mut h, "two");
        h.state_mut().settings.autosave = true;
        h.state_mut().edited_at = None;
        h.run_steps(2);
        assert!(!h.state().has_edits());
        let before = editor(&h).documents[1].identity.clone();
        drop(writing);
        until(&mut h, "the last text is saved", |h| {
            let typed = &editor(h).documents[1];
            typed.identity != before && typed.text == "two" && !typed.dirty()
        });
        assert_eq!(on_disk(&path, "typed-back")?, "two");
        Ok(())
    })
}

#[test]
fn what_hangs_from_before_is_not_waited_for_once_the_disk_is_back() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    quickly(|| {
        let (mut h, path) = editing(root.path())?;
        let away = Away::new(&path)?;
        told(&mut h);
        h.state_mut().watch = None;
        away.end()?;
        until(&mut h, "it is watched anew", |h| h.state().watch.is_some());
        Ok(())
    })
}

use super::*;
use crate::tests::window;
use egui_kittest::{Harness, kittest::Queryable};
use ruca_sessions::chat::Provider;
use std::{
    fs,
    io::{self, Seek, Write},
    path::Path,
};

type Window = Harness<'static, Desktop>;

const ASIDE: &str = "Set chats.sqlite3 aside and start empty";

fn wait(h: &mut Window, done: impl Fn(&Window) -> bool) {
    let until = Instant::now() + Duration::from_secs(90);
    while !done(h) {
        assert!(Instant::now() < until, "the window never got there");
        std::thread::sleep(Duration::from_millis(10));
        h.run_steps(2);
    }
    h.run_steps(3);
}

fn click(h: &mut Window, label: &str) {
    wait(h, |h| h.query_by_label(label).is_some());
    let at = h.get_by_label(label).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
}

fn sessions(root: &Path) -> io::Result<Store> {
    Store::at(&root.join("state"))
}

fn file(root: &Path) -> PathBuf {
    root.join("state/sessions/chats.sqlite3")
}

fn write_at(path: &Path, at: u64, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::options().write(true).open(path)?;
    file.seek(io::SeekFrom::Start(at))?;
    file.write_all(bytes)
}

/// A profile with one chat whose file has no readable beginning any more.
fn damaged(root: &Path) -> io::Result<Vec<u8>> {
    sessions(root)?.chats()?.create(root, Provider::Claude)?;
    write_at(&file(root), 0, &[b'x'; 100])?;
    fs::read(file(root))
}

#[test]
fn a_damaged_file_is_set_aside_after_a_yes_that_names_it() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let before = damaged(tmp.path())?;
    let mut h = window(tmp.path())?;
    wait(&mut h, |h| toast::showing(&h.ctx, NOTICE));
    assert!(h.state().error.is_none());
    click(&mut h, "Review recovery");
    wait(&mut h, |h| h.query_by_label(ASIDE).is_some());
    assert!(h.query_all_by_label_contains("The file is damaged").count() > 0);
    assert!(
        h.query_by_label_contains("no automation runs any more")
            .is_some()
    );
    crate::controls::dialog_tests::fits_small(&mut h, ASIDE);
    // A no changes nothing, and the notice stays to come back to.
    click(&mut h, "Cancel");
    wait(&mut h, |h| h.query_by_label(ASIDE).is_none());
    assert!(toast::showing(&h.ctx, NOTICE));
    assert_eq!(fs::read(file(tmp.path()))?, before);

    click(&mut h, "Review recovery");
    click(&mut h, ASIDE);
    wait(&mut h, |h| h.state().chat_recovery.trouble.is_none());
    assert!(!toast::showing(&h.ctx, NOTICE) && h.query_by_label(ASIDE).is_none());
    let said = toast::said(&h.ctx).join("\n");
    assert!(said.contains("now chats.damaged-"), "{said}");
    assert!(sessions(tmp.path())?.chats()?.list()?.is_empty());
    let kept = fs::read_dir(tmp.path().join("state/sessions"))?
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().contains("chats.damaged-"));
    assert_eq!(fs::read(kept.unwrap())?, before);
    Ok(())
}

/// Windows moves and deletes no file that a worker of the window still reads.
fn once_free(act: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        match act() {
            Err(e) if cfg!(windows) && e.raw_os_error() == Some(32) && Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10));
            }
            done => return done,
        }
    }
}

/// A disk that was away for a moment, or a backup that was put back.
#[test]
fn the_notice_goes_by_itself_when_the_chats_open_again() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    sessions(tmp.path())?
        .chats()?
        .create(tmp.path(), Provider::Claude)?;
    let away = tmp.path().join("away");
    once_free(|| fs::rename(file(tmp.path()), &away))?;
    let mut h = window(tmp.path())?;
    wait(&mut h, |h| toast::showing(&h.ctx, NOTICE));
    let soon = |h: &mut Window| {
        h.state_mut().chat_recovery.looked = None;
        h.run_steps(2);
        wait(h, |h| h.state().chat_recovery.looking.is_none());
    };
    soon(&mut h);
    assert!(toast::showing(&h.ctx, NOTICE));
    once_free(|| fs::rename(&away, file(tmp.path())))?;
    soon(&mut h);
    assert!(!toast::showing(&h.ctx, NOTICE));
    assert!(h.state().chat_recovery.trouble.is_none());
    assert_eq!(sessions(tmp.path())?.chats()?.list()?.len(), 1);

    // Nothing says that a file is somewhere else now when there was none.
    // The window keeps its connection open, and Windows deletes no open file.
    *chat::shared_connection(&h.ctx).lock() = Default::default();
    once_free(|| fs::remove_file(file(tmp.path())))?;
    h.state_mut().chat_recovery.met = u64::MAX;
    soon(&mut h);
    click(&mut h, "Review recovery");
    click(&mut h, ASIDE);
    wait(&mut h, |h| h.state().chat_recovery.trouble.is_none());
    let said = toast::said(&h.ctx).join("\n");
    assert!(
        said.contains("Ruca begins with no chats.") && !said.contains("chats.damaged-"),
        "{said}"
    );
    Ok(())
}

/// Makes the messages unreadable, which nothing notices before somebody reads them.
fn damage_messages(root: &Path) -> io::Result<()> {
    drop(sessions(root)?.chats()?);
    let db = rusqlite::Connection::open(file(root)).unwrap();
    let query = "SELECT rootpage FROM sqlite_schema WHERE name='turns'";
    let page: u64 = db.query_row(query, [], |r| r.get(0)).unwrap();
    db.close().unwrap();
    write_at(&file(root), (page - 1) * 4096, &[0xff; 4096])
}

fn reviewing(h: &mut Window, root: &Path) {
    let recovery = &mut h.state_mut().chat_recovery;
    recovery.trouble = Some(ChatTrouble {
        path: file(root),
        reason: "The file is damaged.".into(),
        damaged: true,
    });
    recovery.open = true;
}

#[test]
fn only_connections_of_others_keep_the_file_in_place() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    damage_messages(tmp.path())?;
    let mut h = window(tmp.path())?;
    let store = h.state().sessions.clone();
    // What a chat pane and the look for finished turns keep open.
    chat::shared_connection(&h.ctx).lock().look(&store)?;
    let _ = h.state_mut().chat_completions.poll(&store, 0, |_, _| {});
    let user = sessions(tmp.path())?.chats()?;
    reviewing(&mut h, tmp.path());
    click(&mut h, ASIDE);
    wait(&mut h, |h| h.state().chat_recovery.failed.is_some());
    wait(&mut h, |h| {
        h.query_by_label_contains("still has the file open")
            .is_some()
    });
    assert!(file(tmp.path()).exists());
    // With both of them, the edge of the dialog is out of the smallest window.
    let size = h.ctx.screen_rect().size();
    h.set_size(egui::vec2(380.0, 240.0));
    h.run_steps(8);
    let error = h.get_by_label_contains("still has the file open").rect();
    let aside = h.get_by_label(ASIDE).rect();
    assert!(error.top() + 14.0 < aside.top(), "{error:?} {aside:?}");
    assert!(h.ctx.screen_rect().contains_rect(aside));
    h.set_size(size);
    h.run_steps(4);

    chat::shared_connection(&h.ctx).lock().look(&store)?;
    let _ = h.state_mut().chat_completions.poll(&store, 0, |_, _| {});
    drop(user);
    wait(&mut h, |h| h.state().chat_recovery.looking.is_none());
    click(&mut h, ASIDE);
    wait(&mut h, |h| h.state().chat_recovery.trouble.is_none());
    assert!(store.chat_trouble()?.is_none());
    Ok(())
}

#[test]
fn a_file_that_is_whole_again_stays() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    sessions(tmp.path())?
        .chats()?
        .create(tmp.path(), Provider::Claude)?;
    let mut h = window(tmp.path())?;
    reviewing(&mut h, tmp.path());
    click(&mut h, ASIDE);
    wait(&mut h, |h| h.state().chat_recovery.trouble.is_none());
    let said = toast::said(&h.ctx).join("\n");
    assert!(
        said.contains("Nothing was moved. Your chats can be opened."),
        "{said}"
    );
    assert_eq!(sessions(tmp.path())?.chats()?.list()?.len(), 1);
    Ok(())
}

#[test]
fn chats_of_a_newer_ruca_ask_for_an_update_and_nothing_else() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    drop(sessions(tmp.path())?.chats()?);
    // The version in the header of the file.
    write_at(&file(tmp.path()), 60, &9u32.to_be_bytes())?;
    let before = fs::read(file(tmp.path()))?;
    let mut h = window(tmp.path())?;
    wait(&mut h, |h| toast::showing(&h.ctx, NOTICE));
    click(&mut h, "Review recovery");
    wait(&mut h, |h| h.query_by_label("Check again").is_some());
    let updates = h.query_all_by_label_contains("Update Ruca").count();
    assert!(updates > 0 && h.query_by_label(ASIDE).is_none());
    assert!(h.query_by_label(RESTART).is_none());
    assert_eq!(fs::read(file(tmp.path()))?, before);
    Ok(())
}

/// The newer Ruca is installed already.
#[test]
fn chats_that_only_need_a_restart_offer_it() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut h = window(tmp.path())?;
    h.state_mut().settings.autosave = false;
    h.state_mut().next = Some(Navigation::File("notes".into()));
    wait(&mut h, |h| {
        !h.state().explorer.as_ref().unwrap().documents.is_empty()
    });
    h.state_mut().explorer.as_mut().unwrap().documents[0].text = "unsaved".into();
    reviewing(&mut h, tmp.path());
    let way = "Ruca was updated while it was open. Restart Ruca to open it.";
    let trouble = h.state_mut().chat_recovery.trouble.as_mut().unwrap();
    (trouble.reason, trouble.damaged) = (way.into(), false);
    click(&mut h, RESTART);
    // It asks like any other restart.
    wait(&mut h, |h| h.query_by_label("Unsaved Changes").is_some());
    assert!(!h.state().chat_recovery.open);
    Ok(())
}

/// The first look after an update waits for the change of the file on a worker, not in a frame.
#[test]
fn the_pages_wait_while_the_chats_are_brought_up_to_date() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    sessions(tmp.path())?
        .chats()?
        .create(tmp.path(), Provider::Claude)?;
    // As a version before this one left it.
    write_at(&file(tmp.path()), 60, &7u32.to_be_bytes())?;
    let gate = fs::File::options()
        .write(true)
        .open(tmp.path().join("state/sessions/chat-schema.lock"))?;
    gate.lock()?;
    // Let go in the end also when a frame waits for it.
    let (release, held) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        let _ = held.recv_timeout(Duration::from_secs(20));
        drop(gate);
    });
    let mut h = crate::tests::window_at_once(tmp.path())?;
    h.run_steps(5);
    assert!(h.state().chat_recovery.covers());
    assert!(h.query_by_label_contains("Bringing your chats").is_some());
    // Closing waits too, and then asks about unsaved files as always.
    h.input_mut()
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .events
        .push(egui::ViewportEvent::Close);
    h.run_steps(1);
    assert!(matches!(h.state().next, Some(Navigation::Close)));
    h.state_mut().next = None;
    drop(release);
    wait(&mut h, |h| !h.state().chat_recovery.covers());
    assert!(h.query_by_label_contains("Bringing your chats").is_none());
    assert!(h.state().chat_recovery.trouble.is_none());
    let folder = tmp.path().join("state/sessions");
    assert!(folder.join("chats.before-update.sqlite3").exists());
    assert_eq!(sessions(tmp.path())?.chats()?.list()?.len(), 1);
    Ok(())
}

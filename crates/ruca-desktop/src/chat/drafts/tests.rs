use super::{
    db::{Database, Error, MAX_ROWS},
    *,
};
use crate::{
    chat::{Chat, Provider},
    settings::Pane,
    tabs::Tab,
    tests::window,
};
use egui::{Event, ImeEvent, Key as Button, Modifiers, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io, path::PathBuf, thread};

mod choice;

type App = Harness<'static, Desktop>;

/// As long as a busy machine may need.
const LONG: Duration = Duration::from_secs(60);

pub(in crate::chat) fn flush(h: &mut App) {
    h.run_steps(2);
    written(h.state());
    h.run_steps(2);
}

/// Steps until the message box in front knows what was kept for it. Only from then on it hands over
/// what is typed in the same frame.
pub(crate) fn known(h: &mut App) {
    let until = std::time::Instant::now() + LONG;
    while current(h).recovery.known.is_none() {
        assert!(
            std::time::Instant::now() < until,
            "nobody read what was kept"
        );
        written(h.state());
        h.run_steps(1);
    }
}

/// Has the store take in all that was handed over, without a frame.
pub(crate) fn written(app: &Desktop) {
    flushed(&app.chat_text);
}

pub(in crate::chat) fn flushed(window: &super::Window) {
    assert!(window.host(None).unwrap().client.flush(LONG));
}

pub(crate) fn move_fixture(
    profile: &Path,
    path: &Path,
    chat: Option<Uuid>,
    tab: Option<Uuid>,
    seed: Option<&str>,
) -> Option<(Uuid, String, Vec<u8>)> {
    let key = Key::new(path, chat, tab, None);
    let mut db = Database::start(profile, false).unwrap();
    if let Some(text) = seed {
        let mut data = draft(text).unwrap();
        data.pieces.push(Piece {
            id: Uuid::new_v4(),
            about: "\"file\"".into(),
            bytes: Some(Arc::from(b"attached".as_slice())),
        });
        db.change(key, None, Some(&data)).unwrap();
    }
    db.read(key)
        .unwrap()
        .draft
        .map(|d| (d.id, d.text, d.pieces[0].bytes.as_deref().unwrap().to_vec()))
}

fn draft(text: &str) -> Option<Draft> {
    Some(Draft {
        id: Uuid::new_v4(),
        text: text.into(),
        pieces: vec![],
    })
}

fn text(db: &mut Database, key: Key) -> Option<String> {
    Some(db.read(key).unwrap().draft?.text)
}

fn switch_off(h: &mut App) {
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.run_steps(3);
    h.get_by_label("Chat").click();
    h.run_steps(4);
    for answer in ["Cancel", "Turn Off and Delete"] {
        assert!(h.state().settings.remember_chat_text);
        h.get_by_label(LABEL).click();
        h.run_steps(3);
        h.get_by_label(answer).click();
        h.run_steps(3);
    }
    assert!(!h.state().settings.remember_chat_text);
    h.state_mut().close_settings(&ctx);
    h.run_steps(3);
}

pub(in crate::chat) fn restart(h: App) -> io::Result<App> {
    let profile = h.state().store.profile_dir().to_owned();
    h.state().snapshot(&h.ctx).store(&profile)?;
    drop(h);
    opened(profile)
}

/// The agents of this computer are nothing a test counts on.
fn without_agents(app: &mut Desktop) {
    app.installed_agents.clear();
    app.agents.clear();
}

fn opened(profile: PathBuf) -> io::Result<App> {
    opened_as(profile, |_, _| {})
}

/// The same, with something set up in each frame.
fn opened_as(profile: PathBuf, set: impl Fn(&Context, &mut Desktop) + 'static) -> io::Result<App> {
    let mut app = Desktop::new(ruca_workspace::Store::new(profile))?;
    without_agents(&mut app);
    let show = move |ctx: &Context, app: &mut Desktop| {
        set(ctx, app);
        app.show(ctx);
    };
    let mut h = Harness::builder()
        .with_size(vec2(1280., 800.))
        .build_state(show, app);
    crate::configure_style(&h.ctx);
    // While the chats cannot be opened, one page covers the window, and no tab has its chat yet.
    crate::job::calm::settle(&mut h);
    Ok(h)
}

/// Another window of the same profile.
pub(in crate::chat) fn second(h: &App) -> io::Result<App> {
    h.state()
        .snapshot(&h.ctx)
        .store(h.state().store.profile_dir())?;
    opened(h.state().store.profile_dir().to_owned())
}

fn path(h: &App) -> PathBuf {
    h.state().workspace.clone().unwrap()
}

fn new_tab(h: &mut App, seed: &str) -> Uuid {
    let cwd = path(h);
    let chat = h.state_mut().open_chat_draft(cwd);
    chat.start_with(Provider::Codex, None, None, seed.into());
    chat.generated(seed);
    flush(h);
    let Some(Tab::Draft(id)) = h.state().front_tab() else {
        panic!("missing draft tab")
    };
    *id
}

fn current(h: &App) -> &Chat {
    let app = h.state();
    let workspace = app.workspace.as_ref().unwrap();
    match app.front_tab().unwrap() {
        Tab::Draft(id) => &app.benches[workspace].chat_drafts[id],
        Tab::Chat => &app.chat_panes[workspace],
        Tab::Conversation(id, _) => &app.conversations[id],
        _ => panic!("expected chat"),
    }
}

fn focus(h: &mut App) {
    let input = current(h).composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(input));
    h.run_steps(2);
}

fn type_text(h: &mut App, text: &str) {
    focus(h);
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(1);
}

fn clear(h: &mut App) {
    focus(h);
    h.key_press_modifiers(Modifiers::COMMAND, Button::A);
    h.run_steps(1);
    h.key_press(Button::Backspace);
    flush(h);
    assert_eq!(current(h).composer(), "");
}

pub(in crate::chat) fn body(h: &App) -> Option<String> {
    written(h.state());
    let key = Key::new(
        &path(h),
        current(h).current,
        match h.state().front_tab() {
            Some(Tab::Draft(tab)) => Some(*tab),
            _ => None,
        },
        None,
    );
    let mut db = Database::start(h.state().store.profile_dir(), false).unwrap();
    text(&mut db, key)
}

#[test]
fn drafts_of_distinct_tabs_come_back_and_switching_off_deletes_all_of_them() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let profile = h.state().store.profile_dir().to_owned();
    assert!(h.state().settings.remember_chat_text);
    let first = new_tab(&mut h, "");
    type_text(&mut h, "unique-first-draft");
    let second = new_tab(&mut h, "");
    assert_ne!(first, second);
    focus(&mut h);
    h.input_mut()
        .events
        .push(Event::Paste("붙여넣은 글\nunique-second-draft".into()));
    h.run_steps(1);
    assert_eq!(current(&h).composer(), "붙여넣은 글\nunique-second-draft");
    // The second edit is still debounced as the window closes.
    let mut h = restart(h)?;
    flush(&mut h);
    let saved = fs::read_to_string(profile.join("desktop.json"))?;
    assert!(h.state().settings.remember_chat_text);
    assert!(!saved.contains("unique-first-draft") && !saved.contains("unique-second-draft"));
    assert_eq!(current(&h).composer(), "붙여넣은 글\nunique-second-draft");
    assert!(current(&h).pending.is_none());
    assert!(h.state().sessions.chats()?.list()?.is_empty());
    let cwd = path(&h);
    h.state_mut()
        .benches
        .get_mut(&cwd)
        .unwrap()
        .reveal(Tab::Draft(first));
    flush(&mut h);
    assert_eq!(current(&h).composer(), "unique-first-draft");
    switch_off(&mut h);
    assert!(!h.state().settings.remember_chat_text);
    assert_eq!(current(&h).composer(), "unique-first-draft");
    assert!(matches!(
        Database::start(&profile, false),
        Err(Error::Disabled)
    ));
    let file = profile.join(db::DIRECTORY).join(db::FILE);
    let bytes = fs::read(&file)?;
    let raw = String::from_utf8_lossy(&bytes);
    assert!(!raw.contains("unique-first-draft") && !raw.contains("unique-second-draft"));
    let h = restart(h)?;
    assert!(!h.state().settings.remember_chat_text);
    assert!(current(&h).composer().is_empty());
    Ok(())
}

#[test]
fn legacy_and_explicit_views_share_a_conversation_and_rejection_keeps_its_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let cwd = path(&h);
    let app = h.state_mut();
    let id = app.sessions.chats()?.create(&cwd, Provider::Codex)?;
    let other = app.sessions.chats()?.create(&cwd, Provider::Codex)?;
    app.chat_panes.get_mut(&cwd).unwrap().open(id);
    flush(&mut h);
    type_text(&mut h, "keep until accepted");
    flush(&mut h);
    let app = h.state_mut();
    app.chat_panes.get_mut(&cwd).unwrap().open(other);
    flush(&mut h);
    assert!(current(&h).composer().is_empty());
    type_text(&mut h, "other conversation");
    flush(&mut h);
    let app = h.state_mut();
    app.benches
        .get_mut(&cwd)
        .unwrap()
        .reveal(Tab::Conversation(id, String::new()));
    flush(&mut h);
    assert_eq!(current(&h).composer(), "keep until accepted");
    let app = h.state_mut();
    let chat = app.conversations.get_mut(&id).unwrap();
    let wrong_profile =
        crate::Desktop::new(ruca_workspace::Store::new(root.path().join("unrelated")))?;
    assert!(chat.enqueue(&wrong_profile.sessions, None).is_err());
    assert_eq!(chat.composer(), "keep until accepted");
    assert_eq!(body(&h).as_deref(), Some("keep until accepted"));
    let app = h.state_mut();
    app.conversations
        .get_mut(&id)
        .unwrap()
        .enqueue(&app.sessions, None)?;
    // Don't run another UI frame: it can dispatch the accepted queue to a real provider.
    written(app);
    assert_eq!(
        app.sessions.chats()?.queue_list(id)?[0].prompt,
        "keep until accepted"
    );
    assert_eq!(current(&h).composer(), "");
    assert_eq!(body(&h), None);
    let key = Key::new(&cwd, Some(other), None, None);
    let mut db = Database::start(h.state().store.profile_dir(), false).unwrap();
    assert_eq!(text(&mut db, key).as_deref(), Some("other conversation"));
    Ok(())
}

#[test]
fn a_generated_prompt_is_kept_once_it_is_changed_and_credentials_never_are() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let id = new_tab(&mut h, "generated handoff");
    assert_eq!(body(&h), None);
    assert!(!current(&h).loses_words(), "nobody wrote it");
    type_text(&mut h, " and a suffix");
    flush(&mut h);
    let whole = "generated handoff and a suffix";
    assert_eq!(body(&h).as_deref(), Some(whole));
    let cwd = path(&h);
    let tabs = h.state_mut().benches.get_mut(&cwd).unwrap();
    let chat = tabs.chat_drafts.get_mut(&id).unwrap();
    chat.add_to_composer("selected context");
    flush(&mut h);
    let whole = format!("{whole}\n\nselected context");
    assert_eq!(body(&h), Some(whole));
    assert!(!current(&h).loses_words());
    for (secret, reason) in [
        ("read ~/.ssh/id_ed25519".to_owned(), SENSITIVE),
        ("y ".repeat(MAX_BYTES / 2 + 1), TOO_LARGE),
    ] {
        clear(&mut h);
        assert_eq!(body(&h), None);
        h.input_mut().events.push(Event::Text(secret.clone()));
        flush(&mut h);
        assert_eq!(body(&h), None);
        assert_eq!(current(&h).composer(), secret);
        h.get_by_label(reason);
        assert!(current(&h).loses_words());
    }
    clear(&mut h);
    assert!(!current(&h).loses_words());
    type_text(&mut h, "fresh text");
    flush(&mut h);
    assert_eq!(body(&h).as_deref(), Some("fresh text"));
    clear(&mut h);
    assert_eq!(body(&h), None);
    // What the user wrote before there was a chat is kept from the start.
    let chat = h.state_mut().open_chat_draft(cwd);
    chat.start_with(Provider::Codex, None, None, "from the form".into());
    flush(&mut h);
    assert_eq!(body(&h).as_deref(), Some("from the form"));
    Ok(())
}

#[test]
fn a_composition_is_kept_as_the_box_shows_it_and_committed_hangul_is_restored() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    new_tab(&mut h, "");
    type_text(&mut h, "start ");
    flush(&mut h);
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("하".into())),
    ]);
    flush(&mut h);
    // In Korean the last syllable of a finished message is one that is still composed.
    assert_eq!(body(&h).as_deref(), Some("start 하"));
    h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Commit("한".into())));
    flush(&mut h);
    assert_eq!(current(&h).composer(), "start 한");
    assert_eq!(body(&h).as_deref(), Some("start 한"));
    let mut h = restart(h)?;
    flush(&mut h);
    assert_eq!(current(&h).composer(), "start 한");
    Ok(())
}

#[test]
fn a_draft_is_saved_when_a_composition_on_macos_is_left() -> io::Result<()> {
    use crate::input_method_tests::{Mac, korean};
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    new_tab(&mut h, "");
    focus(&mut h);
    let mut mac = Mac::new(&h.ctx);
    let field = current(&h).composer_input.unwrap();
    let end = |h: &App| h.ctx.read_response(field).unwrap().rect.right_top() + vec2(-8., 12.);
    // A letter that was taken back changed nothing.
    mac.types(&mut h, &korean("ㅎ⌫한"), 1);
    let pos = end(&h);
    assert!(!mac.click(&mut h, pos));
    flush(&mut h);
    assert_eq!(body(&h).as_deref(), Some("한"));
    mac.types(&mut h, &korean("글"), 1);
    // Beside the field.
    assert!(!mac.click(&mut h, egui::pos2(640., 300.)));
    flush(&mut h);
    assert_eq!(current(&h).composer(), "한글");
    assert_eq!(body(&h).as_deref(), Some("한글"));
    // Something else takes the keyboard.
    focus(&mut h);
    mac.types(&mut h, &korean("다"), 1);
    h.ctx.memory_mut(|m| m.surrender_focus(field));
    mac.draw(&mut h);
    flush(&mut h);
    assert_eq!(body(&h).as_deref(), Some("한글다"));
    // All of it is replaced by a letter that is taken back.
    focus(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Button::A);
    h.run_steps(1);
    mac.types(&mut h, &korean("ㅎ⌫"), 1);
    flush(&mut h);
    assert_eq!(current(&h).composer(), "");
    assert_eq!(body(&h), None);
    Ok(())
}

#[test]
fn a_stale_window_replaces_nothing_and_switching_off_stops_every_window() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let profile = root.path();
    let writer = Worker::start(&ctx, profile, true)?;
    let key = Key::new(Path::new("project"), Some(Uuid::new_v4()), None, None);
    let read = |record: &Record| Some(record.take()??.text);
    let first = writer.client.open(key);
    first.write(draft("first version"));
    writer.client.flush(LONG);
    let other = Worker::start(&ctx, profile, false)?;
    let second = other.client.open(key);
    other.client.flush(LONG);
    assert_eq!(read(&second).as_deref(), Some("first version"));
    second.write(draft("other window"));
    other.client.flush(LONG);
    // An older send receipt must never clear a newer draft.
    first.ticket().accepted();
    first.write(draft("stale edit"));
    writer.client.flush(LONG);
    assert_eq!(first.error(), Some(Error::Changed));
    assert!(!first.saved());
    let third = writer.client.open(key);
    writer.client.flush(LONG);
    assert_eq!(read(&third).as_deref(), Some("other window"));
    // Once the other window sent it, what is written here is a draft of its own.
    second.write(None);
    other.client.flush(LONG);
    third.write(draft("written after that"));
    writer.client.flush(LONG);
    assert!(third.saved());
    let fourth = writer.client.open(key);
    writer.client.flush(LONG);
    assert_eq!(read(&fourth).as_deref(), Some("written after that"));
    second.write(draft("unsaved pending change"));
    assert!(writer.finish(true));
    other.client.flush(LONG);
    assert!(other.client.revoked() && !second.saved());
    assert!(other.finish(false));
    assert!(matches!(
        Database::start(profile, false),
        Err(Error::Disabled)
    ));
    let mut db = Database::start(profile, true).unwrap();
    assert_eq!(text(&mut db, key), None);
    Ok(())
}

#[test]
fn two_views_of_one_chat_in_a_window_show_the_same_draft() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut window = super::Window::default();
    window.sync(&Context::default(), root.path(), &mut true);
    let written = || window.host(None).unwrap().client.flush(LONG);
    let chat = Some(Uuid::new_v4());
    let slot = || {
        let mut slot = Slot::default();
        slot.attach(window.host(None), root.path(), chat, None);
        written();
        assert!(slot.take("", &[]).is_none());
        slot
    };
    let (mut one, mut two) = (slot(), slot());
    one.keep("from one", &[], String::new);
    written();
    let back = two.take("", &[]).unwrap();
    assert_eq!((back.text.as_str(), back.above), ("from one", false));
    two.holds("from one", &[], false);
    // What is written in both at once stays in both, and the later one says that it is not kept.
    two.keep("from two", &[], String::new);
    one.keep("from one, more", &[], String::new);
    written();
    assert!(two.kept("from two", &[]) != one.kept("from one, more", &[]));
    // Emptying one empties the other, but never what was written there since.
    let mut three = slot_with(&window, root.path(), chat);
    three.0.keep("", &[], String::new);
    written();
    for (slot, text) in [(&mut one, "from one, more"), (&mut two, "from two")] {
        if let Some(back) = slot.take(text, &[]) {
            assert!(back.text.is_empty());
        } else {
            assert!(!slot.kept(text, &[]));
        }
    }
    Ok(())
}

/// A message box on `chat` that shows what is kept of it.
fn slot_with(window: &super::Window, cwd: &Path, chat: Option<Uuid>) -> (Slot, String) {
    let mut slot = Slot::default();
    slot.attach(window.host(None), cwd, chat, None);
    assert!(window.host(None).unwrap().client.flush(LONG));
    let text = slot.take("", &[]).map(|back| back.text).unwrap_or_default();
    slot.holds(&text, &[], false);
    (slot, text)
}

#[test]
fn local_admission_receipt_clears_unmounted_editor_even_when_window_is_closing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let key = Key::new(root.path(), None, Some(Uuid::new_v4()), None);
    for accepted in [false, true] {
        let writer = Worker::start(&ctx, root.path(), true)?;
        let editor = writer.client.open(key);
        writer.client.flush(LONG);
        let _ = editor.take();
        editor.write(draft("unsubmitted"));
        let pending = editor.ticket();
        drop(editor);
        let receipt = thread::spawn(move || {
            if accepted {
                pending.accepted();
            }
        });
        assert!(writer.finish(false));
        receipt.join().unwrap();
        let mut db = Database::start(root.path(), false).unwrap();
        assert_eq!(
            text(&mut db, key).as_deref(),
            (!accepted).then_some("unsubmitted")
        );
    }
    Ok(())
}

#[test]
fn a_local_edit_beats_a_late_load_without_overwriting_the_saved_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let worker = Worker::start(&ctx, root.path(), true)?;
    let key = Key::new(root.path(), None, None, None);
    let a = worker.client.open(key);
    a.write(draft("prior text"));
    let b = worker.client.open(key);
    b.write(draft("typed before load"));
    worker.client.flush(LONG);
    assert!(!b.news() && !b.saved());
    assert_eq!(b.error(), Some(Error::Changed));
    assert!(worker.finish(false));
    let mut db = Database::start(root.path(), false).unwrap();
    assert_eq!(text(&mut db, key).as_deref(), Some("prior text"));
    Ok(())
}

#[test]
fn what_an_edit_left_comes_into_one_of_the_panes_on_its_chat() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut window = super::Window::default();
    window.sync(&Context::default(), root.path(), &mut true);
    let written = || window.host(None).unwrap().client.flush(LONG);
    let chat = Uuid::new_v4();
    let pane = || {
        let (mut edit, mut composer) = (Slot::default(), Slot::default());
        let host = window.host(Some(Uuid::new_v4()));
        composer.attach(host, root.path(), None, None);
        let host = host.map(|host| host.of_edit(chat));
        edit.attach(host, root.path(), None, None);
        written();
        assert!(composer.take("", &[]).is_none());
        (edit, composer)
    };
    let left = |pane: &mut (Slot, Slot)| Some(pane.0.left_over(&pane.1)?.text);
    for words in ["one, better", "one, better still"] {
        let mut writes = pane().0;
        writes.alone();
        writes.keep(words, &[], String::new);
        written();
        let (mut first, mut second) = (pane(), pane());
        assert_eq!(left(&mut first).as_deref(), Some(words));
        assert_eq!(left(&mut second), None);
        // It stays kept where it was until the message box has it.
        assert_eq!(left(&mut pane()), None, "one pane has it");
        let (mut edit, mut composer) = first;
        composer.takes_over(&mut edit);
        composer.keep(words, &[], String::new);
        written();
        assert!(composer.kept(words, &[]));
        assert_eq!(left(&mut pane()), None);
        composer.clear();
        written();
    }
    Ok(())
}

#[test]
fn a_draft_that_moves_is_kept_in_the_new_place_before_the_old_one_lets_go() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut window = super::Window::default();
    window.sync(&Context::default(), root.path(), &mut true);
    let (chat, account) = (Some(Uuid::new_v4()), Some("work"));
    let mut slot = slot_with(&window, root.path(), chat).0;
    // Two of these do not find room beside each other.
    let picture = Piece {
        id: Uuid::new_v4(),
        about: "{}".into(),
        bytes: Some(vec![0xff; 700_000].into()),
    };
    let pieces = [picture];
    slot.keep("words", &pieces, String::new);
    slot.attach(window.host(None), root.path(), chat, account);
    assert!(
        !slot.kept("words", &pieces),
        "not before it is written there"
    );
    // Ruca could end here.
    assert_eq!(slot_with(&window, root.path(), chat).1, "words");
    assert!(slot.take("words", &pieces).is_none());
    slot.keep("words", &pieces, String::new);
    assert!(window.host(None).unwrap().client.flush(LONG));
    assert!(slot.kept("words", &pieces));
    assert_eq!(slot_with(&window, root.path(), chat).1, "");
    Ok(())
}

#[test]
fn no_names_are_in_the_file_and_only_old_or_too_many_drafts_are_refused() -> io::Result<()> {
    let one = tempfile::tempdir()?;
    let two = tempfile::tempdir()?;
    let cwd = Path::new("private-workspace-name");
    let id = Uuid::new_v4();
    let account = Some("private-account-name");
    let key = Key::new(cwd, Some(id), None, account);
    let mut db = Database::start(one.path(), true).unwrap();
    db.change(key, None, draft("hello").as_ref()).unwrap();
    for other in [
        Key::new(cwd, Some(Uuid::new_v4()), None, account),
        Key::new(cwd, Some(id), None, None),
        Key::new(cwd, None, Some(id), account),
        Key::new(Path::new("second"), Some(id), None, account),
    ] {
        assert_eq!(text(&mut db, other), None);
    }
    let mut elsewhere = Database::start(two.path(), true).unwrap();
    assert_eq!(text(&mut elsewhere, key), None);
    let file = one.path().join(db::DIRECTORY).join(db::FILE);
    let bytes = fs::read(&file)?;
    let raw = String::from_utf8_lossy(&bytes);
    assert!(!raw.contains("private-workspace-name") && !raw.contains("private-account-name"));
    assert!(!raw.contains(&id.to_string()));
    assert!(raw.contains("hello"));
    drop(db);
    let conn = rusqlite::Connection::open(&file).unwrap();
    conn.execute("UPDATE drafts SET modified=0", []).unwrap();
    drop(conn);
    let mut db = Database::start(one.path(), false).unwrap();
    assert!(db.read(key).unwrap().version.is_none());
    let long = draft(&"a".repeat(MAX_BYTES + 1));
    assert!(db.change(key, None, long.as_ref()).is_err());
    let one = draft("included");
    let mut add = |b: u8| db.change(Key([b; 32]), None, one.as_ref());
    for b in 0..MAX_ROWS as u8 {
        add(b).unwrap();
    }
    assert_eq!(add(200).unwrap_err(), Error::Full);
    // None of the others went for it, and one that goes makes room.
    let (first, version) = (Key([0; 32]), db.read(Key([0; 32])).unwrap().version);
    assert_eq!(text(&mut db, first).as_deref(), Some("included"));
    db.change(first, version.as_deref(), None).unwrap();
    db.change(Key([200; 32]), None, one.as_ref()).unwrap();
    Ok(())
}

#[test]
fn rejects_recognizable_secrets_and_hidden_control_characters_without_truncation() {
    for secret in [
        "read ~/.codex/auth.json",
        "@.env.local",
        r"C:\users\sample\.ssh\config",
        "-----BEGIN RSA PRIVATE KEY-----",
        "https://name:secret@host.invalid",
        "Bearer 12345678",
        "OPENAI_API_KEY=sample",
        "refresh_token: example",
        r#"{"password":"something"}"#,
        "sk-synthetic-value",
        "hidden\u{200B}text",
    ] {
        assert!(!eligible(secret));
    }
    assert!(eligible("리뷰\n- 실제 문장 😊"));
    assert!(eligible("How are user credentials handled?"));
    assert!(eligible(&"a".repeat(MAX_BYTES)));
    assert!(!eligible(&"한".repeat(MAX_BYTES)));
}

#[cfg(unix)]
#[test]
fn unsafe_files_are_never_followed_and_the_user_can_retry_deletion() -> io::Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = tempfile::tempdir()?;
    let profile = root.path();
    let mut db = Database::start(profile, true).unwrap();
    db.change(Key([8; 32]), None, draft("sample body").as_ref())
        .unwrap();
    drop(db);
    let dir = profile.join(db::DIRECTORY);
    let file = dir.join(db::FILE);
    assert_eq!(fs::metadata(&dir)?.permissions().mode() & 0o077, 0);
    assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o077, 0);
    let target = profile.join("unrelated");
    fs::write(&target, "unrelated data")?;
    let journal = dir.join(format!("{}-journal", db::FILE));
    symlink(&target, &journal)?;
    assert!(matches!(Database::erase(profile), Err(Error::Unavailable)));
    fs::remove_file(&journal)?;
    Database::erase(profile).unwrap();
    assert!(!String::from_utf8_lossy(&fs::read(&file)?).contains("sample body"));
    fs::remove_file(&file)?;
    symlink(&target, &file)?;
    assert!(matches!(
        Database::start(profile, true),
        Err(Error::Unavailable)
    ));
    assert_eq!(fs::read_to_string(target)?, "unrelated data");
    Ok(())
}

#[test]
fn inaccessible_storage_shows_failure_and_deletion_can_be_retried_without_clearing_open_text()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let blocked = root.path().join("state").join(db::DIRECTORY);
    fs::create_dir(root.path().join("state"))?;
    fs::write(&blocked, "a file, not a directory")?;
    let mut h = window(root.path())?;
    let profile = h.state().store.profile_dir().to_path_buf();
    assert_eq!(profile.join(db::DIRECTORY), blocked);
    flush(&mut h);
    type_text(&mut h, "open in memory");
    flush(&mut h);
    assert_eq!(h.state().chat_text.failure, Some(UNAVAILABLE));
    assert!(current(&h).loses_words());
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, Some(Pane::Chat));
    h.run_steps(3);
    h.get_by_label(LABEL).click();
    h.run_steps(3);
    h.get_by_label("Turn Off and Delete").click();
    h.run_steps(3);
    assert!(!h.state().settings.remember_chat_text);
    assert_eq!(h.state().chat_text.failure, Some(ERASE_FAILED));
    assert_eq!(fs::read_to_string(&blocked)?, "a file, not a directory");
    fs::remove_file(blocked)?;
    h.get_by_label("Retry deletion").click();
    h.run_steps(2);
    assert_eq!(h.state().chat_text.failure, None);
    h.state_mut().close_settings(&ctx);
    h.run_steps(3);
    assert_eq!(current(&h).composer(), "open in memory");
    assert!(matches!(
        Database::start(&profile, false),
        Err(Error::Disabled)
    ));
    Ok(())
}

#[test]
fn restoring_a_mention_does_not_open_the_picker_or_submit_on_enter() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let profile = h.state().store.profile_dir().to_path_buf();
    let cwd = path(&h);
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    app.open_chat_draft(cwd.clone());
    let Some(Tab::Draft(id)) = app.front_tab() else {
        panic!("expected independent draft")
    };
    let id = *id;
    let key = Key::new(&cwd, None, Some(id), None);
    let mut db = Database::start(&profile, true).unwrap();
    db.change(key, None, draft("read @notes").as_ref()).unwrap();
    drop(db);
    // Make the load available just before the first frame containing Enter.
    app.sync_chat_drafts(&ctx);
    let host = app.chat_text.host(Some(id)).unwrap();
    let chat = app
        .benches
        .get_mut(&cwd)
        .unwrap()
        .chat_drafts
        .get_mut(&id)
        .unwrap();
    chat.recovery.attach(Some(host), &cwd, None, None);
    host.client.flush(LONG);
    h.key_press(Button::Enter);
    h.run_steps(1);
    assert!(current(&h).pending.is_none());
    flush(&mut h);
    assert_eq!(current(&h).composer(), "read @notes");
    assert!(current(&h).picker.quiet.is_some());
    assert!(h.state().sessions.chats()?.list()?.is_empty());
    type_text(&mut h, " now");
    assert_eq!(current(&h).composer(), "read @notes now");
    Ok(())
}

#[test]
fn what_could_not_be_written_is_tried_again_and_blind_text_replaces_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let writer = Worker::start(&Context::default(), root.path(), true)?;
    let (sent, later, saved) = (Key([1; 32]), Key([3; 32]), Key([2; 32]));
    let first = writer.client.open(sent);
    first.write(draft("outdated"));
    writer.client.open(saved).write(draft("unread"));
    writer.client.flush(LONG);
    let lock = rusqlite::Connection::open(root.path().join(db::DIRECTORY).join(db::FILE)).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    let second = writer.client.open(later);
    second.write(draft("held up"));
    first.write(draft("not saved"));
    writer.client.flush(LONG);
    assert_eq!(first.error(), Some(Error::Unavailable));
    assert!(writer.client.failed());
    lock.execute_batch("ROLLBACK").unwrap();
    first.ticket().accepted();
    let until = std::time::Instant::now() + LONG;
    while !second.saved() {
        assert!(std::time::Instant::now() < until, "nobody tried it again");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!writer.client.failed());
    let blocked = writer.client.open(saved);
    writer.client.flush(LONG);
    assert!(blocked.news());
    blocked.write(draft("blind edit"));
    assert!(writer.finish(false));
    let mut db = Database::start(root.path(), false).unwrap();
    assert_eq!(text(&mut db, sent), None);
    assert_eq!(text(&mut db, later).as_deref(), Some("held up"));
    assert_eq!(text(&mut db, saved).as_deref(), Some("unread"));
    Ok(())
}

#[test]
fn a_restored_draft_is_still_in_plan_mode() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let cwd = path(&h);
    h.state_mut()
        .open_chat_draft(cwd)
        .start_with(Provider::Claude, None, None, String::new());
    flush(&mut h);
    type_text(&mut h, "Move the parser");
    h.get_by_label("Plan").click();
    flush(&mut h);
    let mut h = restart(h)?;
    flush(&mut h);
    assert_eq!(current(&h).composer(), "Move the parser");
    assert_eq!(current(&h).plan_mode(Provider::Claude), Some(true));
    Ok(())
}

#[test]
fn a_draft_written_after_the_plan_command_is_restored_in_plan_mode() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let cwd = path(&h);
    h.state_mut()
        .open_chat_draft(cwd)
        .start_with(Provider::Claude, None, None, String::new());
    flush(&mut h);
    type_text(&mut h, "/plan");
    h.key_press(Button::Enter);
    flush(&mut h);
    assert_eq!(current(&h).composer(), "");
    assert_eq!(current(&h).plan_mode(Provider::Claude), Some(true));
    type_text(&mut h, "Move the parser");
    flush(&mut h);
    let mut h = restart(h)?;
    flush(&mut h);
    assert_eq!(current(&h).composer(), "Move the parser");
    assert_eq!(current(&h).plan_mode(Provider::Claude), Some(true));
    Ok(())
}

/// Stores the setting as an earlier Ruca did.
fn stored_off(h: &App) -> io::Result<PathBuf> {
    let profile = h.state().store.profile_dir().to_owned();
    let mut saved = h.state().snapshot(&h.ctx);
    saved.settings.remember_chat_text = false;
    saved.store(&profile)?;
    Ok(profile)
}

#[test]
fn a_setting_nobody_touched_is_switched_on_and_one_switched_off_stays_off() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let h = window(root.path())?;
    // Every Ruca wrote the setting, but this file is only there where it was on once.
    let profile = stored_off(&h)?;
    drop(h);
    fs::remove_dir_all(profile.join(db::DIRECTORY))?;
    let mut h = opened(profile)?;
    assert!(h.state().settings.remember_chat_text);
    type_text(&mut h, "kept from the start");
    flush(&mut h);
    let mut h = restart(h)?;
    flush(&mut h);
    assert_eq!(current(&h).composer(), "kept from the start");
    switch_off(&mut h);
    let profile = stored_off(&h)?;
    drop(h);
    let mut h = opened(profile.clone())?;
    assert!(!h.state().settings.remember_chat_text);
    type_text(&mut h, "not kept");
    h.run_steps(3);
    assert!(current(&h).loses_words());
    let tried = &h.state().chat_text;
    assert!(tried.worker.is_none() && tried.failure.is_none());
    drop(h);
    assert!(matches!(
        Database::start(&profile, false),
        Err(Error::Disabled)
    ));
    // Nor does another way to lose the setting switch it on.
    let mut h = opened(profile)?;
    h.state_mut().settings.remember_chat_text = true;
    h.state_mut().chat_text = Default::default();
    flush_off(&mut h);
    assert!(!h.state().settings.remember_chat_text);
    Ok(())
}

/// Until the worker found that saving is off.
fn flush_off(h: &mut App) {
    let until = std::time::Instant::now() + LONG;
    while h.state().chat_text.host(None).is_none() || h.state().settings.remember_chat_text {
        h.run_steps(1);
        if !h.state().settings.remember_chat_text {
            return;
        }
        assert!(std::time::Instant::now() < until, "saving is still on");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn quitting_waits_for_the_drafts_and_asks_only_about_words_that_are_not_kept() -> io::Result<()> {
    use crate::unsent::tests::{asked, close};
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    #[cfg(target_os = "macos")]
    {
        h.state_mut().window_close = crate::lifecycle::WindowClose::Exit;
    }
    new_tab(&mut h, "");
    assert!(!close(&mut h));
    h.run_steps(2);
    type_text(&mut h, "written just now");
    assert_eq!(asked(&h).len(), 1, "it is not in the file yet");
    assert!(!close(&mut h), "it is by now");
    assert_eq!(body(&h).as_deref(), Some("written just now"));
    h.run_steps(2);

    switch_off(&mut h);
    assert!(close(&mut h));
    h.run_steps(3);
    h.get_by_label("Unsent Text");
    h.get_by_label_contains("Message in a chat: project");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    assert_eq!(current(&h).composer(), "written just now");
    focus(&mut h);
    h.key_press_modifiers(Modifiers::COMMAND, Button::A);
    h.run_steps(1);
    h.input_mut().events.push(Event::Text(" ".into()));
    h.run_steps(2);
    assert_eq!(current(&h).composer(), " ");
    assert!(!close(&mut h), "blanks are no words");
    Ok(())
}

#[test]
fn a_closed_new_chat_gives_its_draft_up_and_has_it_again_if_it_is_reopened() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let id = new_tab(&mut h, "");
    type_text(&mut h, "words of a closed tab");
    flush(&mut h);
    let file = h.state().store.profile_dir().join(db::DIRECTORY);
    let stored = |h: &App| {
        written(h.state());
        let bytes = fs::read(file.join(db::FILE)).unwrap();
        String::from_utf8_lossy(&bytes).contains("words of a closed tab")
    };
    assert!(stored(&h));
    let (cwd, ctx) = (path(&h), h.ctx.clone());
    let tabs = h.state_mut().benches.get_mut(&cwd).unwrap();
    let index = tabs.index_of(&Tab::Draft(id).key()).unwrap();
    h.state_mut().commit_tab_close(&cwd, index, true);
    h.run_steps(3);
    assert!(!stored(&h), "nobody could come back to it later");
    assert!(crate::unsent::tests::asked(&h).is_empty());
    h.state_mut().reopen_closed(&ctx, &cwd);
    flush(&mut h);
    assert_eq!(current(&h).composer(), "words of a closed tab");
    assert!(stored(&h));
    Ok(())
}

#[test]
fn a_draft_too_many_is_said_and_asked_about_and_kept_once_there_is_room() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    flush(&mut h);
    let mut db = Database::start(h.state().store.profile_dir(), false).unwrap();
    for b in 0..MAX_ROWS as u8 {
        db.change(Key([b; 32]), None, draft("other").as_ref())
            .unwrap();
    }
    new_tab(&mut h, "");
    type_text(&mut h, "one too many");
    flush(&mut h);
    h.get_by_label(FULL);
    assert!(crate::unsent::tests::asked(&h)[0].starts_with("Message in a chat"));
    let version = db.read(Key([0; 32])).unwrap().version;
    db.change(Key([0; 32]), version.as_deref(), None).unwrap();
    // It is tried again by itself.
    let until = std::time::Instant::now() + LONG;
    while current(&h).loses_words() {
        assert!(std::time::Instant::now() < until);
        h.run_steps(1);
        thread::sleep(Duration::from_millis(20));
    }
    h.run_steps(2);
    assert!(h.query_by_label(FULL).is_none());
    assert_eq!(body(&h).as_deref(), Some("one too many"));
    Ok(())
}

#[test]
fn a_draft_whose_chat_stays_open_does_not_get_old() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let writer = Worker::start(&Context::default(), root.path(), true)?;
    let (open, closed) = (Key([1; 32]), Key([2; 32]));
    let editors = [open, closed].map(|key| {
        let editor = writer.client.open(key);
        editor.write(draft("words"));
        editor
    });
    writer.client.flush(LONG);
    let [_open, other] = editors;
    drop(other);
    // Ruca ran for longer than a draft is kept.
    let file = root.path().join(db::DIRECTORY).join(db::FILE);
    let conn = rusqlite::Connection::open(file).unwrap();
    conn.execute("UPDATE drafts SET modified=0", []).unwrap();
    assert!(writer.finish(false));
    let mut db = Database::start(root.path(), false).unwrap();
    assert_eq!(text(&mut db, open).as_deref(), Some("words"));
    assert_eq!(text(&mut db, closed), None);
    // Opening a chat writes nothing if its draft is not a day old.
    let at = "SELECT modified FROM drafts";
    conn.execute("UPDATE drafts SET modified=modified-60", [])
        .unwrap();
    let modified = || conn.query_row(at, [], |r| r.get::<_, i64>(0)).unwrap();
    let before = modified();
    assert!(text(&mut db, open).is_some());
    assert_eq!(modified(), before);
    Ok(())
}

#[test]
fn a_draft_that_finds_no_room_again_and_again_draws_nothing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let writer = Worker::start(&ctx, root.path(), true)?;
    let mut db = Database::start(root.path(), false).unwrap();
    for b in 0..MAX_ROWS as u8 {
        db.change(Key([b; 32]), None, draft("other").as_ref())
            .unwrap();
    }
    let editor = writer.client.open(Key([200; 32]));
    editor.write(draft("one too many"));
    writer.client.flush(LONG);
    assert!(ctx.has_requested_repaint(), "it is said once");
    assert_eq!(editor.error(), Some(Error::Full));
    for _ in 0..5 {
        let _ = ctx.run(Default::default(), |_| {});
    }
    assert!(!ctx.has_requested_repaint());
    for _ in 0..3 {
        writer.client.flush(LONG);
    }
    assert!(!ctx.has_requested_repaint());
    Ok(())
}

#[test]
fn a_draft_emptied_while_it_moves_is_gone_from_its_old_place() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut window = super::Window::default();
    window.sync(&Context::default(), root.path(), &mut true);
    let chat = Some(Uuid::new_v4());
    let mut slot = slot_with(&window, root.path(), chat).0;
    slot.keep("words", &[], String::new);
    slot.attach(window.host(None), root.path(), chat, Some("work"));
    // Before it is known what the new place has.
    assert!(window.host(None).unwrap().client.flush(LONG));
    assert!(slot.take("", &[]).is_none());
    slot.keep("", &[], String::new);
    assert_eq!(slot_with(&window, root.path(), chat).1, "");
    Ok(())
}

#[test]
fn the_new_chats_of_a_deleted_workspace_leave_no_draft() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    new_tab(&mut h, "");
    type_text(&mut h, "words for a new chat");
    flush(&mut h);
    let cwd = path(&h);
    // A tab that was not looked at since Ruca started, and another workspace.
    let unseen = Uuid::new_v4();
    let tabs = h.state_mut().benches.get_mut(&cwd).unwrap();
    tabs.list.push(Tab::Draft(unseen));
    let mut db = Database::start(h.state().store.profile_dir(), false).unwrap();
    let elsewhere = Key::new(Path::new("elsewhere"), None, Some(unseen), None);
    for key in [Key::new(&cwd, None, Some(unseen), None), elsewhere] {
        db.change(key, None, draft("unseen").as_ref()).unwrap();
    }
    h.state_mut().let_go(&cwd);
    written(h.state());
    assert!(crate::unsent::tests::asked(&h).is_empty());
    let file = h.state().store.profile_dir().join(db::DIRECTORY);
    let conn = rusqlite::Connection::open(file.join(db::FILE)).unwrap();
    let count = "SELECT count(*) FROM drafts";
    let left: i64 = conn.query_row(count, [], |r| r.get(0)).unwrap();
    assert_eq!(left, 1);
    assert_eq!(text(&mut db, elsewhere).as_deref(), Some("unseen"));
    Ok(())
}

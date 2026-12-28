use super::{
    db::{Database, Error},
    *,
};
use crate::{
    chat::{Chat, Provider},
    settings::Pane,
    tabs::Tab,
    tests::window,
};
use egui::{Modifiers, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io, path::PathBuf, thread};

type App = Harness<'static, Desktop>;

fn flush(h: &mut App) {
    h.run_steps(2);
    h.state().chat_text.host(None).unwrap().client.flush();
    h.run_steps(2);
}

pub(in crate::chat) fn toggle(h: &mut App) {
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, None);
    h.run_steps(3);
    h.get_by_label("Chat").click();
    h.run_steps(4);
    h.get_by_label(LABEL).click();
    h.run_steps(2);
    h.state_mut().close_settings(&ctx);
    h.run_steps(3);
}

pub(in crate::chat) fn restart(h: App) -> io::Result<App> {
    let profile = h.state().store.profile_dir().to_owned();
    h.state().snapshot(&h.ctx).store(&profile)?;
    drop(h);
    let app = Desktop::new(ruca_workspace::Store::new(profile))?;
    let mut h = Harness::builder()
        .with_size(vec2(1280., 800.))
        .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
    crate::configure_style(&h.ctx);
    // While the chats cannot be opened, one page covers the window, and no tab has its chat yet.
    crate::job::calm::settle(&mut h);
    Ok(h)
}

fn path(h: &App) -> PathBuf {
    h.state().workspace.clone().unwrap()
}

fn new_tab(h: &mut App, seed: &str) -> Uuid {
    let cwd = path(h);
    h.state_mut()
        .open_chat_draft(cwd)
        .start_with(Provider::Codex, None, None, seed.into());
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
    h.state().chat_text.host(None).unwrap().client.flush();
    let key = Key::new(
        &path(h),
        current(h).current,
        match h.state().front_tab() {
            Some(Tab::Draft(tab)) => Some(*tab),
            _ => None,
        },
        None,
    );
    Database::start(h.state().store.profile_dir(), false)
        .unwrap()
        .read(key)
        .unwrap()
        .body
}

#[test]
fn switch_is_explicit_restores_distinct_tabs_and_deletes_all_saved_bodies() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let profile = h.state().store.profile_dir().to_owned();
    assert!(!h.state().settings.remember_chat_text);
    assert!(!profile.join(db::DIRECTORY).exists());
    toggle(&mut h);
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
    toggle(&mut h);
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
    assert!(current(&h).composer().is_empty());
    Ok(())
}

#[test]
fn legacy_and_explicit_views_share_a_conversation_and_rejection_keeps_its_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let cwd = path(&h);
    let app = h.state_mut();
    app.settings.remember_chat_text = true;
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
    app.chat_text.host(None).unwrap().client.flush();
    assert_eq!(
        app.sessions.chats()?.queue_list(id)?[0].prompt,
        "keep until accepted"
    );
    assert_eq!(current(&h).composer(), "");
    assert_eq!(body(&h), None);
    let key = Key::new(&cwd, Some(other), None, None);
    let mut db = Database::start(h.state().store.profile_dir(), false).unwrap();
    assert_eq!(
        db.read(key).unwrap().body.as_deref(),
        Some("other conversation")
    );
    Ok(())
}

#[test]
fn generated_context_picked_paths_and_credentials_never_become_a_partial_draft() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    h.state_mut().settings.remember_chat_text = true;
    let id = new_tab(&mut h, "generated handoff");
    type_text(&mut h, " and a suffix");
    flush(&mut h);
    assert_eq!(body(&h), None);
    h.get_by_label(SKIPPED);
    clear(&mut h);
    type_text(&mut h, "user text");
    flush(&mut h);
    assert_eq!(body(&h).as_deref(), Some("user text"));
    let cwd = path(&h);
    h.state_mut()
        .benches
        .get_mut(&cwd)
        .unwrap()
        .chat_drafts
        .get_mut(&id)
        .unwrap()
        .add_to_composer("selected context");
    flush(&mut h);
    assert_eq!(body(&h), None);
    clear(&mut h);
    h.input_mut()
        .events
        .push(Event::Paste("read ~/.ssh/id_ed25519".into()));
    flush(&mut h);
    assert_eq!(body(&h), None);
    assert_eq!(current(&h).composer(), "read ~/.ssh/id_ed25519");
    clear(&mut h);
    type_text(&mut h, "fresh text");
    flush(&mut h);
    assert_eq!(body(&h).as_deref(), Some("fresh text"));
    clear(&mut h);
    assert_eq!(body(&h), None);
    Ok(())
}

#[test]
fn ime_preedit_is_never_saved_and_committed_hangul_is_restored() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    h.state_mut().settings.remember_chat_text = true;
    new_tab(&mut h, "");
    type_text(&mut h, "start ");
    flush(&mut h);
    h.input_mut().events.extend([
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("하".into())),
    ]);
    flush(&mut h);
    assert_eq!(body(&h).as_deref(), Some("start "));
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
    h.state_mut().settings.remember_chat_text = true;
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
fn cross_window_edits_deletes_and_disabling_are_conditional_on_the_last_seen_version()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let profile = root.path();
    let writer = Worker::start(&ctx, profile, true)?;
    let key = Key::new(Path::new("project"), Some(Uuid::new_v4()), None, None);
    let first = writer.client.open(key);
    first.write(Some("first version"));
    writer.client.flush();
    let other = Worker::start(&ctx, profile, false)?;
    let second = other.client.open(key);
    other.client.flush();
    assert_eq!(second.take(true).as_deref(), Some("first version"));
    second.write(Some("other window"));
    other.client.flush();
    // An older send receipt must never clear a newer draft.
    first.ticket().accepted();
    first.write(Some("stale edit"));
    writer.client.flush();
    assert_eq!(first.error(), Some(Error::Changed));
    let third = writer.client.open(key);
    writer.client.flush();
    assert_eq!(third.take(true).as_deref(), Some("other window"));
    second.write(None);
    other.client.flush();
    third.write(Some("stale after clearing"));
    writer.client.flush();
    assert_eq!(third.error(), Some(Error::Changed));
    let fourth = writer.client.open(key);
    writer.client.flush();
    assert!(fourth.take(true).is_none());
    second.write(Some("unsaved pending change"));
    assert!(writer.finish(true));
    other.client.flush();
    assert!(other.client.revoked());
    assert!(other.finish(false));
    assert!(matches!(
        Database::start(profile, false),
        Err(Error::Disabled)
    ));
    assert!(
        Database::start(profile, true)
            .unwrap()
            .read(key)
            .unwrap()
            .body
            .is_none()
    );
    Ok(())
}

#[test]
fn local_admission_receipt_clears_unmounted_editor_even_when_window_is_closing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let ctx = Context::default();
    let key = Key::new(root.path(), None, Some(Uuid::new_v4()), None);
    for accepted in [false, true] {
        let writer = Worker::start(&ctx, root.path(), true)?;
        let editor = writer.client.open(key);
        writer.client.flush();
        let _ = editor.take(true);
        editor.write(Some("unsubmitted"));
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
            db.read(key).unwrap().body.as_deref(),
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
    a.write(Some("prior text"));
    let b = worker.client.open(key);
    b.write(Some("typed before load"));
    worker.client.flush();
    assert!(b.take(false).is_none());
    assert_eq!(b.error(), Some(Error::Changed));
    assert!(worker.finish(false));
    let mut db = Database::start(root.path(), false).unwrap();
    assert_eq!(db.read(key).unwrap().body.as_deref(), Some("prior text"));
    Ok(())
}

#[test]
fn what_an_edit_left_comes_into_one_of_the_panes_on_its_chat() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut window = super::Window::default();
    window.sync(&Context::default(), root.path(), &mut true);
    let flush = || window.worker.as_ref().unwrap().client.flush();
    let chat = Uuid::new_v4();
    let pane = || {
        let (mut edit, mut composer) = (Slot::default(), Slot::default());
        let host = window.host(Some(Uuid::new_v4()));
        composer.attach(host, root.path(), None, None, "");
        let host = host.map(|host| host.of_edit(chat));
        edit.attach(host, root.path(), None, None, "");
        flush();
        (edit, composer)
    };
    for words in ["one, better", "one, better still"] {
        pane().0.wrote(words);
        flush();
        let (mut first, second) = (pane(), pane());
        assert_eq!(first.0.left_over(&first.1).as_deref(), Some(words));
        assert_eq!(second.0.left_over(&second.1), None);
        first.0.clear();
        flush();
        let third = pane();
        assert_eq!(third.0.left_over(&third.1), None);
    }
    Ok(())
}

#[test]
fn no_plaintext_scope_metadata_and_oversize_expired_or_excess_rows_are_discarded() -> io::Result<()>
{
    let one = tempfile::tempdir()?;
    let two = tempfile::tempdir()?;
    let cwd = Path::new("private-workspace-name");
    let id = Uuid::new_v4();
    let account = Some("private-account-name");
    let key = Key::new(cwd, Some(id), None, account);
    let mut db = Database::start(one.path(), true).unwrap();
    db.change(key, None, Some("hello")).unwrap();
    for other in [
        Key::new(cwd, Some(Uuid::new_v4()), None, account),
        Key::new(cwd, Some(id), None, None),
        Key::new(cwd, None, Some(id), account),
        Key::new(Path::new("second"), Some(id), None, account),
    ] {
        assert!(db.read(other).unwrap().body.is_none());
    }
    assert!(
        Database::start(two.path(), true)
            .unwrap()
            .read(key)
            .unwrap()
            .body
            .is_none()
    );
    let file = one.path().join(db::DIRECTORY).join(db::FILE);
    let bytes = fs::read(&file)?;
    let text = String::from_utf8_lossy(&bytes);
    assert!(!text.contains("private-workspace-name") && !text.contains("private-account-name"));
    assert!(!text.contains(&id.to_string()));
    assert!(text.contains("hello"));
    drop(db);
    let conn = rusqlite::Connection::open(&file).unwrap();
    conn.execute("UPDATE drafts SET modified=0", []).unwrap();
    drop(conn);
    let mut db = Database::start(one.path(), false).unwrap();
    assert!(db.read(key).unwrap().version.is_none());
    assert!(
        db.change(key, None, Some(&"a".repeat(MAX_BYTES + 1)))
            .is_err()
    );
    let first = Key([0; 32]);
    for b in 0..=128u8 {
        db.change(Key([b; 32]), None, Some("included")).unwrap();
    }
    assert!(db.read(first).unwrap().body.is_none());
    assert_eq!(
        db.read(Key([128; 32])).unwrap().body.as_deref(),
        Some("included")
    );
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
    db.change(Key([8; 32]), None, Some("sample body")).unwrap();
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
    let mut h = window(root.path())?;
    let profile = h.state().store.profile_dir().to_path_buf();
    let blocked = profile.join(db::DIRECTORY);
    fs::write(&blocked, "a file, not a directory")?;
    toggle(&mut h);
    flush(&mut h);
    type_text(&mut h, "open in memory");
    assert_eq!(h.state().chat_text.failure, Some(UNAVAILABLE));
    let ctx = h.ctx.clone();
    h.state_mut().open_settings(&ctx, Some(Pane::Chat));
    h.run_steps(3);
    h.get_by_label(LABEL).click();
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
    app.settings.remember_chat_text = true;
    app.open_chat_draft(cwd.clone());
    let Some(Tab::Draft(id)) = app.front_tab() else {
        panic!("expected independent draft")
    };
    let id = *id;
    let key = Key::new(&cwd, None, Some(id), None);
    let mut db = Database::start(&profile, true).unwrap();
    db.change(key, None, Some("read @notes")).unwrap();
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
    chat.recovery.attach(Some(host), &cwd, None, None, "");
    host.client.flush();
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
fn failed_save_does_not_block_a_later_accepted_clear_or_overwrite_unread_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let writer = Worker::start(&Context::default(), root.path(), true)?;
    let sent = Key([1; 32]);
    let saved = Key([2; 32]);
    let first = writer.client.open(sent);
    first.write(Some("outdated"));
    writer.client.open(saved).write(Some("unread"));
    writer.client.flush();
    let lock = rusqlite::Connection::open(root.path().join(db::DIRECTORY).join(db::FILE)).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    first.write(Some("not saved"));
    writer.client.flush();
    assert_eq!(first.error(), Some(Error::Unavailable));
    lock.execute_batch("ROLLBACK").unwrap();
    first.ticket().accepted();
    let blocked = writer.client.open(saved);
    writer.client.flush();
    assert!(blocked.take(true).is_none());
    blocked.write(Some("blind edit"));
    assert!(writer.finish(false));
    let mut db = Database::start(root.path(), false).unwrap();
    assert_eq!(db.read(sent).unwrap().body, None);
    assert_eq!(db.read(saved).unwrap().body.as_deref(), Some("unread"));
    Ok(())
}

#[test]
fn a_restored_draft_is_still_in_plan_mode() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    toggle(&mut h);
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
    toggle(&mut h);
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

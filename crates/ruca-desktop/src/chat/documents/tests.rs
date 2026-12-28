//! Synthetic selections and a held running turn exercise the same queue
//! path as the real composer without starting a provider or a native picker.
use super::*;
use crate::{
    Desktop,
    chat::Chat,
    tabs::{Tab, Tabs},
};
use egui::{Event, Key};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::chat::{Provider, attachments::CHUNK};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(in crate::chat) type Window = Harness<'static, Desktop>;
pub(in crate::chat) struct Fixture {
    pub path: PathBuf,
    pub id: Uuid,
    pub store: Store,
}

impl Fixture {
    pub fn new(root: &Path) -> io::Result<(Window, Self)> {
        let mut h = crate::tests::window(root)?;
        let app = h.state_mut();
        app.sidebar_open = false;
        app.right_sidebar_open = false;
        app.installed_agents.clear();
        let path = app.workspace.clone().unwrap();
        let store = app.sessions.clone();
        let id = store.chats()?.create(&path, Provider::Codex)?;
        let db = rusqlite::Connection::open(app.store.profile_dir().join("sessions/chats.sqlite3"))
            .unwrap();
        let held = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64
            + 3_600_000;
        db.execute(
            "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'held','running',?)",
            rusqlite::params![id.to_string(), Uuid::new_v4().to_string(), held],
        )
        .unwrap();
        let mut chat = Chat::of(id);
        chat.add_to_composer("Review");
        app.conversations.insert(id, chat);
        app.benches.insert(
            path.clone(),
            Tabs::new(
                vec![Tab::Conversation(id, "Files".into()), Tab::new_chat()],
                0,
            ),
        );
        h.set_size(egui::vec2(1500., 980.));
        h.run_steps(4);
        h.get_by_label("Queue");
        crate::chat::drafts::tests::known(&mut h);
        Ok((h, Self { path, id, store }))
    }
    pub fn chat<'a>(&self, h: &'a Window) -> &'a Chat {
        &h.state().conversations[&self.id]
    }
    fn choices(&self, h: &Window) -> usize {
        self.chat(h).documents.active.items.len()
    }
    pub fn picker(&self, h: &mut Window, files: Vec<PathBuf>) {
        h.get_by_label("Attach files").click();
        h.run_steps(2);
        let ctx = h.ctx.clone();
        h.state_mut().mock_selected_files(&ctx, files);
        h.run_steps(4);
    }
    pub fn drop_at(&self, h: &mut Window, x: f32, files: Vec<PathBuf>) {
        h.input_mut()
            .events
            .push(Event::PointerMoved(egui::pos2(x, 398.)));
        h.input_mut()
            .dropped_files
            .extend(files.into_iter().map(|path| egui::DroppedFile {
                path: Some(path),
                ..Default::default()
            }));
        h.run_steps(4);
    }
    pub fn queued(&self) -> io::Result<Vec<ruca_sessions::chat::queued::Queued>> {
        self.store.chats()?.queue_list(self.id)
    }
    pub fn submit(&self, h: &mut Window) {
        h.get_by_label("Queue").click();
        wait(h, |h| self.chat(h).pending.is_none());
    }
}

#[track_caller]
pub(in crate::chat) fn wait(h: &mut Window, done: impl Fn(&Window) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        h.run_steps(3);
        if done(h) {
            h.run_steps(2);
            return;
        }
        if Instant::now() >= until {
            let labels: Vec<_> = h
                .output()
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => {
                        Some(t.galley.text().chars().take(42).collect::<String>())
                    }
                    _ => None,
                })
                .collect();
            panic!("file attachment did not settle: {labels:?}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn review(h: &mut Window, label: &str) {
    h.get_by_label("Review contents").click();
    wait(h, |h| h.query_by_label(label).is_some());
}

fn approve(h: &mut Window) {
    h.get_by_label("Include contents").click();
    h.run_steps(4);
}

#[test]
fn picked_workspace_reference_sends_only_the_selected_relative_token_with_an_image()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    fs::create_dir(f.path.join("docs"))?;
    let note = f.path.join("docs").join("문 서.md");
    fs::write(&note, "not included")?;
    let picture = f.path.join("test.png");
    image::RgbaImage::new(9, 12).save(&picture).unwrap();
    f.picker(&mut h, vec![note.clone(), note, picture]);
    assert_eq!(f.choices(&h), 1);
    assert_eq!(f.chat(&h).composer(), "Review");
    assert!(h.query_by_label("not included").is_none());
    assert!(h.get_by_label("Queue").accesskit_node().is_disabled());
    h.get_by_label("Preview image 1");
    h.get_by_label("Use @reference").click();
    wait(&mut h, |h| {
        f.chat(h).documents.ready() && f.chat(h).pictures.ready()
    });
    h.get_by_label("Reference · @\"docs/문 서.md\"");
    assert!(f.store.chats()?.attachments(f.id)?.is_empty());
    f.submit(&mut h);
    let saved = f.queued()?;
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].prompt, "Review\n@\"docs/문 서.md\"");
    assert_eq!(saved[0].image_attachments.len(), 1);
    assert_eq!(f.store.chats()?.attachments(f.id)?.len(), 1);
    assert_eq!(f.choices(&h), 0);
    assert!(f.chat(&h).composer().is_empty());
    Ok(())
}

#[test]
fn outside_text_needs_explicit_consent_and_changed_bytes_require_a_new_review() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let path = root.path().join("private.txt");
    fs::write(&path, "first review")?;
    f.drop_at(&mut h, 610., vec![path.clone()]);
    h.get_by_label("External file · private.txt");
    assert!(h.query_by_label("Use @reference").is_none());
    assert!(h.query_by_label("first review").is_none());
    assert_eq!(f.chat(&h).composer(), "Review");
    assert!(!f.chat(&h).documents.ready());
    let input = f.chat(&h).composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(input));
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(f.queued()?.is_empty());
    review(&mut h, "first review");
    h.get_by_label(EXPLANATION);
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    assert!(!f.chat(&h).documents.ready());
    review(&mut h, "first review");
    approve(&mut h);
    assert!(f.chat(&h).documents.ready());
    fs::write(&path, "changed under the user")?;
    f.submit(&mut h);
    assert!(f.queued()?.is_empty());
    h.get_by_label_contains("An attached file changed");
    assert_eq!(f.chat(&h).composer(), "Review");
    assert_eq!(f.choices(&h), 1);
    h.get_by_label("Retry").click();
    wait(&mut h, |h| f.chat(h).pending.is_none());
    assert!(f.queued()?.is_empty());
    review(&mut h, "changed under the user");
    approve(&mut h);
    f.submit(&mut h);
    let saved = f.queued()?;
    assert_eq!(saved.len(), 1);
    assert_eq!(
        saved[0].prompt,
        "Review\n\nAttachment: private.txt\nchanged under the user"
    );
    assert!(saved[0].image_attachments.is_empty());
    assert!(f.store.chats()?.attachments(f.id)?.is_empty());
    assert!(f.chat(&h).composer().is_empty());
    Ok(())
}

#[test]
fn only_a_ready_attachment_in_this_chat_can_supply_reviewed_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let chats = f.store.chats()?;
    let other = chats.create(&f.path, Provider::Claude)?;
    let raw = "attachment body\n한글";
    for (owner, name) in [(f.id, "document.txt"), (other, "other.txt")] {
        let item = chats.attachment_start(owner, name, raw.len() as u64, None)?;
        chats.attachment_append(owner, item.id, 0, raw.as_bytes())?;
        chats.attachment_commit(owner, item.id)?;
    }
    chats.attachment_start(f.id, "pending.txt", 10, None)?;
    h.get_by_label("Chat attachments").click();
    wait(&mut h, |h| h.query_by_label("document.txt").is_some());
    assert!(h.query_by_label("other.txt").is_none() && h.query_by_label("pending.txt").is_none());
    h.get_by_label("document.txt").click();
    wait(&mut h, |h| h.query_by_label("attachment body").is_some());
    assert!(f.chat(&h).documents.is_empty());
    approve(&mut h);
    assert_eq!(f.choices(&h), 1);
    assert_eq!(f.chat(&h).composer(), "Review");
    f.submit(&mut h);
    assert_eq!(
        f.queued()?[0].prompt,
        format!("Review\n\nAttachment: document.txt\n{raw}")
    );
    assert_eq!(chats.attachments(f.id)?.len(), 2);
    Ok(())
}

#[test]
fn binary_and_oversized_contents_are_refused_and_removal_keeps_the_draft() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let binary = root.path().join("binary.dat");
    fs::write(&binary, b"no\0binary")?;
    f.picker(&mut h, vec![binary]);
    review(&mut h, "This attachment is not readable UTF-8 text.");
    assert!(h.query_by_label("Include contents").is_none());
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    h.get_by_label("Remove file binary.dat").click();
    h.run_steps(3);
    let large = root.path().join("large.log");
    fs::write(&large, vec![b'x'; CHUNK + 1])?;
    f.picker(&mut h, vec![large]);
    h.get_by_label("Review contents").click();
    wait(&mut h, |h| h.query_by_label("Include contents").is_some());
    assert!(
        h.get_by_label("Include contents")
            .accesskit_node()
            .is_disabled()
    );
    h.key_press(Key::Escape);
    h.run_steps(4);
    h.get_by_label("Remove file large.log").click();
    h.run_steps(3);
    assert!(f.chat(&h).documents.is_empty());
    assert_eq!(f.chat(&h).composer(), "Review");
    assert!(f.queued()?.is_empty());
    assert!(f.store.chats()?.attachments(f.id)?.is_empty());
    Ok(())
}

#[test]
fn picker_results_expire_when_the_draft_changes_and_drops_stay_in_the_clicked_split()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let file = f.path.join("notes.txt");
    fs::write(&file, "local body")?;
    h.get_by_label("Attach files").click();
    h.run_steps(2);
    let ctx = h.ctx.clone();
    h.state_mut().mock_selected_files(&ctx, vec![file.clone()]);
    h.state_mut().benches.get_mut(&f.path).unwrap().focus(1);
    h.run_steps(4);
    let app = h.state_mut();
    let tabs = app.benches.get_mut(&f.path).unwrap();
    let Tab::Draft(draft) = tabs.list[1] else {
        unreachable!()
    };
    assert!(tabs.chat_drafts[&draft].documents.is_empty());
    tabs.move_to_group(1, true, false, false);
    tabs.focus(0);
    h.run_steps(4);
    assert_eq!(f.choices(&h), 0);
    f.drop_at(&mut h, 1110., vec![file]);
    assert_eq!(f.choices(&h), 0);
    let right = &h.state().benches[&f.path].chat_drafts[&draft];
    assert_eq!(right.documents.active.items.len(), 1);
    assert!(!right.documents.ready());
    assert!(f.queued()?.is_empty());
    Ok(())
}

#[test]
fn unsafe_names_hidden_instructions_and_overflow_cannot_be_delivered() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    for name in [
        "../escape.txt",
        ".git/config",
        "line\nnew.txt",
        "wrong\u{202e}name.txt",
        "https://example.invalid/file.txt",
    ] {
        assert!(Source::chosen(path, name.into()).is_err(), "{name}");
    }
    assert!(!source::eligible("\u{200b}\u{feff}"));
    assert!(!source::eligible("binary\0"));
    assert!(!source::eligible(&"x".repeat(CHUNK + 1)));
    let store = Store::at(&path.join("profile"))?;
    let chats = store.chats()?;
    let file = path.join("sample.txt");
    fs::write(&file, "explicit")?;
    let source = Source::chosen(path, file)?;
    let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
    let reference = source.reference(&dir)?;
    let batch = Delivery {
        target: None,
        root: Some(dir),
        selected: vec![(source, reference)],
    };
    assert!(batch.prepare(&chats, None, "x".repeat(MAX_PROMPT)).is_err());
    assert_eq!(
        authored("typed\n\nAttachment: doc.txt\n@not-a-preview.png"),
        "typed"
    );
    let named = header("a\nb`c\u{202e}.txt");
    assert_eq!(named, "\n\nAttachment: a_b_c_.txt\n");
    Ok(())
}

#[test]
fn changed_workspace_references_need_refresh_and_never_embed_the_file() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let path = f.path.join("local.rs");
    fs::write(&path, "initial")?;
    f.picker(&mut h, vec![path.clone()]);
    h.get_by_label("Use @reference").click();
    wait(&mut h, |h| f.chat(h).documents.ready());
    fs::write(&path, "changed size and body")?;
    f.submit(&mut h);
    h.get_by_label_contains("Refresh the reference");
    assert!(f.queued()?.is_empty());
    assert_eq!(f.choices(&h), 1);
    h.get_by_label("Refresh @reference").click();
    wait(&mut h, |h| f.chat(h).documents.ready());
    f.submit(&mut h);
    assert_eq!(f.queued()?[0].prompt, "Review\n@local.rs");
    assert!(f.store.chats()?.attachments(f.id)?.is_empty());
    Ok(())
}

#[test]
fn a_changed_external_file_blocks_first_send_before_a_conversation_or_upload_exists()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    h.state_mut().benches.get_mut(&f.path).unwrap().focus(1);
    h.run_steps(4);
    let Tab::Draft(draft) = h.state().benches[&f.path].list[1] else {
        unreachable!()
    };
    let outside = root.path().join("outside.txt");
    fs::write(&outside, "original")?;
    f.picker(&mut h, vec![outside.clone()]);
    review(&mut h, "original");
    approve(&mut h);
    fs::write(&outside, "replacement")?;
    h.get_by_label("Send").click();
    wait(&mut h, |h| {
        h.query_by_label_contains("An attached file changed")
            .is_some()
    });
    let chat = &h.state().benches[&f.path].chat_drafts[&draft];
    assert_eq!(chat.conversation(), None);
    assert!(!chat.documents.is_empty());
    assert_eq!(f.store.chats()?.list()?.len(), 1);
    assert!(f.store.chats()?.attachments(f.id)?.is_empty());
    Ok(())
}

#[test]
fn stored_text_cannot_move_to_another_conversation_and_disappearing_bytes_are_not_sent()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let chats = f.store.chats()?;
    let other = chats.create(&f.path, Provider::Codex)?;
    // Its own message never came, as Ruca ended before.
    let item = chats.attachment_to_send(f.id, "valid.txt", 8)?;
    chats.attachment_append(f.id, item.id, 0, b"approved")?;
    chats.attachment_commit(f.id, item.id)?;
    h.get_by_label("Chat attachments").click();
    wait(&mut h, |h| h.query_by_label("valid.txt").is_some());
    h.get_by_label("valid.txt").click();
    wait(&mut h, |h| h.query_by_label("approved").is_some());
    approve(&mut h);
    h.state_mut()
        .conversations
        .get_mut(&f.id)
        .unwrap()
        .open(other);
    h.run_steps(4);
    assert_eq!(f.choices(&h), 0);
    h.state_mut()
        .conversations
        .get_mut(&f.id)
        .unwrap()
        .open(f.id);
    h.run_steps(4);
    assert_eq!(f.choices(&h), 1);
    assert!(f.chat(&h).documents.ready());
    // The clean-up leaves it to the draft, however old it is.
    let profile = h.state().store.profile_dir().join("sessions/chats.sqlite3");
    let db = rusqlite::Connection::open(profile).unwrap();
    db.execute("UPDATE chat_attachments SET updated=1", [])
        .unwrap();
    chats.tidy_unsent_files()?;
    assert_eq!(chats.attachments(f.id)?.len(), 1);
    chats.remove_attachment(f.id, item.id, false)?;
    f.submit(&mut h);
    h.get_by_label_contains("An attached file changed");
    assert!(chats.queue_list(f.id)?.is_empty());
    assert!(chats.queue_list(other)?.is_empty());
    Ok(())
}

#[test]
fn destination_and_approval_are_rechecked_before_delivery_and_selection_stays_bounded()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path();
    let store = Store::at(&path.join("profile"))?;
    let chats = store.chats()?;
    let id = chats.create(path, Provider::Codex)?;
    let other = chats.create(path, Provider::Claude)?;
    let dir = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
    let mut docs = Documents::default();
    let scope = Destination {
        id: Id::new(id),
        chat: Some(id),
        identity: Some(identity(&chats.info(id)?)),
        copies: Copies::Chat,
        sessions: &store,
        workspace: Workspace {
            changed_files: true,
            behavior: Default::default(),
            pictures: None,
            peers: &[],
            active: true,
            drafts: None,
            cwd: path,
            files: Some(crate::terminal::LinkWorkspace { path, root: &dir }),
        },
    };
    docs.active.owner = Some(scope.id);
    let names = (0..MAX_FILES + 3)
        .map(|i| path.join(format!("{i}.txt")))
        .collect();
    docs.pick(scope, names);
    assert_eq!(docs.active.items.len(), MAX_FILES);
    assert!(docs.notice.as_deref().unwrap().contains("16"));
    assert!(docs.snapshot(Some(scope)).is_err());
    docs.active.items.clear();
    let file = path.join("test.txt");
    fs::write(&file, "initial")?;
    let source = Source::chosen(path, file)?;
    let permission = source.reference(&dir)?;
    docs.insert(source, Some(permission))?;
    assert!(
        docs.snapshot(Some(scope))?
            .prepare(&chats, Some(other), "test".into())
            .is_err()
    );
    let record = docs.snapshot(Some(scope))?;
    let db = rusqlite::Connection::open(path.join("profile/sessions/chats.sqlite3")).unwrap();
    db.execute(
        "UPDATE chats SET provider='claude' WHERE id=?",
        [id.to_string()],
    )
    .unwrap();
    assert!(record.prepare(&chats, Some(id), "test".into()).is_err());
    assert!(chats.queue_list(id)?.is_empty());
    Ok(())
}

#[test]
fn approved_file_contents_never_enter_saved_text_and_only_accepted_delivery_clears_it()
-> io::Result<()> {
    use crate::chat::drafts::tests::body;
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let input = f.chat(&h).composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(input));
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    h.key_press(Key::Backspace);
    h.run_steps(2);
    assert_eq!(f.chat(&h).composer(), "");
    h.run_steps(3);
    h.input_mut()
        .events
        .push(Event::Text("Only direct text".into()));
    h.run_steps(2);
    assert_eq!(body(&h).as_deref(), Some("Only direct text"));
    let file = root.path().join("synthetic-private-file.txt");
    fs::write(&file, "synthetic-content-one")?;
    f.picker(&mut h, vec![file.clone()]);
    review(&mut h, "synthetic-content-one");
    approve(&mut h);
    assert_eq!(body(&h).as_deref(), Some("Only direct text"));
    fs::write(&file, "synthetic-content-two")?;
    f.submit(&mut h);
    assert!(f.queued()?.is_empty());
    assert_eq!(body(&h).as_deref(), Some("Only direct text"));
    review(&mut h, "synthetic-content-two");
    approve(&mut h);
    f.submit(&mut h);
    assert_eq!(body(&h), None);
    assert!(f.queued()?[0].prompt.contains("synthetic-content-two"));
    let bytes = fs::read(
        h.state()
            .store
            .profile_dir()
            .join("chat-drafts/text.sqlite3"),
    )?;
    assert!(!String::from_utf8_lossy(&bytes).contains("synthetic-"));
    Ok(())
}

fn paste(h: &mut Window, f: &Fixture, text: &str) {
    let input = f.chat(h).composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(input));
    h.run_steps(1);
    h.input_mut().events.push(Event::Paste(text.into()));
    h.run_steps(3);
}

#[test]
fn a_long_paste_becomes_an_attachment_and_is_sent_whole() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let short = "s".repeat(LONG_PASTE - 1);
    paste(&mut h, &f, &short);
    assert_eq!(f.choices(&h), 0);
    assert!(f.chat(&h).composer().contains(&short));
    h.state_mut()
        .conversations
        .get_mut(&f.id)
        .unwrap()
        .prompt
        .truncate(6);
    // Past the limit of one chosen document, which a paste is not held to.
    let long = format!("first line\n{}", "한".repeat(CHUNK / 3));
    paste(&mut h, &f, &format!("\u{200b}{long}"));
    assert_eq!(f.choices(&h), 1);
    let draft = f.chat(&h).composer().to_owned();
    assert!(draft.len() <= 6, "{}", draft.len());
    h.get_by_label(&format!("Pasted text · {} bytes", long.len()));
    h.get_by_label_contains("1 hidden character removed");
    // What is sent can be read before it is sent.
    review(&mut h, "first line");
    assert!(h.query_by_label("Include contents").is_none());
    h.get_by_label("Cancel").click();
    h.run_steps(4);
    f.submit(&mut h);
    assert_eq!(
        f.queued()?[0].prompt,
        format!("{draft}\n\nAttachment: Pasted text\n{long}")
    );
    assert_eq!(f.choices(&h), 0);
    Ok(())
}

#[test]
fn a_paste_too_large_for_the_message_goes_as_a_file_up_to_a_limit() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    // Not the 16 MiB it can be: an unoptimized build looks through that for seconds.
    let clean = "가".repeat(100 * 1024);
    paste(&mut h, &f, &format!("\u{200b}{clean}"));
    // The box never lays it out.
    assert_eq!(f.chat(&h).composer(), "Review");
    wait(&mut h, |h| f.chat(h).documents.ready());
    h.get_by_label("Copy · Pasted text.txt · 300.0 KB");
    h.get_by_label_contains("1 hidden character removed");
    assert!(h.query_by_label("Include as text").is_none());
    f.submit(&mut h);
    let sent = f.queued()?.pop().unwrap().prompt;
    let (body, files) = files::split(&sent);
    assert_eq!(
        (body, files[0].name.as_str()),
        ("Review", "Pasted text.txt")
    );
    assert!(fs::read_to_string(&files[0].path)? == clean);

    // More than that is refused with a word, before it is anywhere.
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.prompt = "y".repeat(100 * 1024);
    paste(&mut h, &f, &"x".repeat(MAX_PASTE + 1));
    h.get_by_label(PASTE_TOO_LARGE);
    assert_eq!(
        (f.choices(&h), f.chat(&h).composer().len()),
        (0, 100 * 1024)
    );

    // One that fits once the message is shorter can be its text after all, and back.
    let long = "z".repeat(100 * 1024);
    paste(&mut h, &f, &long);
    wait(&mut h, |h| f.chat(h).documents.ready());
    assert!(h.query_by_label(PASTE_TOO_LARGE).is_none());
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.prompt = "Read".into();
    h.run_steps(2);
    for (button, row) in [
        ("Include as text", "Pasted text · 102400 bytes"),
        ("Send as a file", "Copy · Pasted text.txt · 100.0 KB"),
        ("Include as text", "Pasted text · 102400 bytes"),
    ] {
        h.get_by_label(button).click_accesskit();
        h.run_steps(3);
        h.get_by_label(row);
    }
    f.submit(&mut h);
    assert_eq!(
        f.queued()?.pop().unwrap().prompt,
        format!("Read\n\nAttachment: Pasted text\n{long}")
    );
    // A goal keeps its files too.
    h.state_mut()
        .conversations
        .get_mut(&f.id)
        .unwrap()
        .goal_mode = true;
    paste(&mut h, &f, &"x".repeat(MAX_PROMPT));
    wait(&mut h, |h| f.chat(h).documents.ready());
    assert_eq!((f.choices(&h), f.chat(&h).composer()), (1, ""));
    Ok(())
}

#[test]
fn a_long_paste_stays_in_the_draft_of_a_goal_only() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    // A goal is kept as typed, so its text is not moved out of it.
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.prompt.clear();
    chat.goal_mode = true;
    let long = "y".repeat(LONG_PASTE);
    paste(&mut h, &f, &long);
    assert_eq!(f.choices(&h), 0);
    assert_eq!(f.chat(&h).composer(), long);
    // Any other message has it as an attachment, which is kept with the unsent text.
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.prompt.clear();
    chat.goal_mode = false;
    h.run_steps(4);
    paste(&mut h, &f, &long);
    assert_eq!(f.choices(&h), 1);
    assert!(f.chat(&h).composer().is_empty());
    Ok(())
}

#[test]
fn pasted_text_follows_a_new_draft_to_another_provider_and_into_a_bots_draft() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    h.state_mut().benches.get_mut(&f.path).unwrap().focus(1);
    h.run_steps(4);
    let Tab::Draft(draft) = h.state().benches[&f.path].list[1] else {
        unreachable!()
    };
    let chat = |h: &mut Window, change: &dyn Fn(&mut Chat)| {
        let tabs = h.state_mut().benches.get_mut(&f.path).unwrap();
        change(tabs.chat_drafts.get_mut(&draft).unwrap());
        h.run_steps(3);
        let chat = &h.state().benches[&f.path].chat_drafts[&draft];
        (chat.documents.active.items.len(), chat.prompt.clone())
    };
    let long = "z".repeat(LONG_PASTE);
    chat(&mut h, &|chat| {
        assert!(chat.documents.paste(&long, ""));
        let file = Source::Workspace("notes.txt".into());
        chat.documents.insert(file, None).unwrap();
        chat.provider = match chat.provider {
            Provider::Claude => Provider::Codex,
            _ => Provider::Claude,
        };
    });
    // The files were chosen for the other destination; the paste is the draft's own text.
    let (items, prompt) = chat(&mut h, &|_| ());
    assert_eq!((items, prompt.as_str()), (1, ""));
    h.get_by_label_contains("Pasted text · ");
    let bot = Uuid::new_v4();
    chat(&mut h, &|chat| {
        let file = Source::Workspace("notes.txt".into());
        chat.documents.insert(file, None).unwrap();
        chat.bot = Some(bot);
    });
    let (items, prompt) = chat(&mut h, &|_| ());
    assert_eq!((items, prompt.as_str()), (1, ""));
    // The bot's first message takes files as every other does.
    let (items, _) = chat(&mut h, &|chat| {
        let file = Source::External("/elsewhere/notes.txt".into());
        chat.documents.insert(file, None).unwrap();
    });
    assert_eq!(items, 2);
    h.get_by_label("Attach a copy");
    // A goal would take neither, and a bot's first message shows no chip to turn it off.
    chat(&mut h, &|chat| chat.goal_mode = true);
    let (items, prompt) = chat(&mut h, &|chat| assert!(!chat.goal_mode));
    assert_eq!((items, prompt.as_str()), (2, ""));
    Ok(())
}

#[test]
fn a_dropped_documents_hidden_characters_are_taken_out_with_a_warning() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let path = root.path().join("notes.txt");
    fs::write(&path, "\u{feff}read\u{e0041} this\r\n")?;
    f.drop_at(&mut h, 610., vec![path]);
    h.get_by_label("Review contents").click();
    wait(&mut h, |h| h.query_by_label("Include contents").is_some());
    approve(&mut h);
    h.get_by_label_contains("2 hidden characters removed (zero-width characters, Unicode tags).");
    f.submit(&mut h);
    assert_eq!(
        f.queued()?[0].prompt,
        "Review\n\nAttachment: notes.txt\nread this\n"
    );
    Ok(())
}

#[test]
fn an_attached_paste_replaces_the_selection_as_an_edit_that_can_be_undone() -> io::Result<()> {
    use crate::chat::drafts::tests::body;
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let input = f.chat(&h).composer_input.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(input));
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    h.key_press(Key::Backspace);
    h.run_steps(2);
    h.run_steps(3);
    // All at once, as only a pause makes the field keep an undo point of its own.
    let left = |modifiers| Event::Key {
        key: Key::ArrowLeft,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let events = &mut h.input_mut().events;
    events.push(Event::Text("한글 direct text".into()));
    events.extend((0..5).map(|_| left(egui::Modifiers::NONE)));
    events.extend((0..7).map(|_| left(egui::Modifiers::SHIFT)));
    h.run_steps(1);
    let long = "x".repeat(CHUNK + 1);
    paste(&mut h, &f, &long);
    assert_eq!(f.choices(&h), 1);
    assert_eq!(f.chat(&h).composer(), "한글 text");
    assert_eq!(body(&h).as_deref(), Some("한글 text"));
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(f.chat(&h).composer(), "한글 direct text");
    assert_eq!(body(&h).as_deref(), Some("한글 direct text"));
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::Z);
    h.run_steps(2);
    h.input_mut().events.push(Event::Text(",".into()));
    h.run_steps(2);
    assert_eq!(f.chat(&h).composer(), "한글, text");
    // What the paste replaces does not count against the message's limit.
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.documents.active.items.clear();
    chat.prompt = "y".repeat(100 * 1024);
    h.run_steps(1);
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    paste(&mut h, &f, &"z".repeat(100 * 1024));
    assert_eq!((f.choices(&h), f.chat(&h).composer()), (1, ""));
    Ok(())
}

#[test]
fn an_attached_paste_goes_back_into_the_draft_once_nothing_can_be_attached() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let long = "x".repeat(LONG_PASTE);
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.prompt.clear();
    paste(&mut h, &f, &long);
    assert_eq!((f.choices(&h), f.chat(&h).composer()), (1, ""));
    h.get_by_label("Goal").click();
    h.run_steps(3);
    assert!(f.chat(&h).goal_mode);
    assert_eq!((f.choices(&h), f.chat(&h).composer()), (0, long.as_str()));
    assert!(!h.get_by_label("Queue").accesskit_node().is_disabled());
    // A chat whose place for attachments went away shows the text again too.
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.goal_mode = false;
    chat.prompt.clear();
    h.run_steps(2);
    paste(&mut h, &f, &long);
    assert_eq!(f.choices(&h), 1);
    let db =
        rusqlite::Connection::open(h.state().store.profile_dir().join("sessions/chats.sqlite3"))
            .unwrap();
    db.execute("DELETE FROM chats WHERE id=?", [f.id.to_string()])
        .unwrap();
    wait(&mut h, |h| f.choices(h) == 0);
    assert_eq!(f.chat(&h).composer(), long);
    Ok(())
}

#[test]
fn a_reply_can_be_only_an_attached_paste() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.prompt.clear();
    let turn = chat.turns.last().unwrap().number;
    chat.pick_reply(turn, None);
    let long = "x".repeat(LONG_PASTE);
    paste(&mut h, &f, &long);
    // A send that failed is tried again without a word typed.
    let ctx = h.ctx.clone();
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.pending = Some(crate::chat::Pending {
        conversation: Some(f.id),
        typed: Some(String::new()),
        reply: None,
        request: Job::start(&ctx, || Err(io::Error::other("refused"))),
    });
    wait(&mut h, |h| f.chat(h).pending.is_none());
    h.get_by_label("Retry").click();
    wait(&mut h, |h| {
        f.chat(h).pending.is_none() && f.chat(h).documents.is_empty()
    });
    let sent = &f.queued()?[0].prompt;
    assert!(sent.starts_with("> Replying to"), "{}", &sent[..60]);
    assert!(sent.ends_with(&format!("\n> held\n\nAttachment: Pasted text\n{long}")));
    assert!(!f.chat(&h).replies.selected(Some(f.id)));
    Ok(())
}

#[test]
fn a_paste_that_is_being_sent_does_not_come_back_as_text() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.prompt.clear();
    paste(&mut h, &f, &"x".repeat(LONG_PASTE));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let (ctx, id) = (h.ctx.clone(), f.id);
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.pending = Some(crate::chat::Pending {
        conversation: Some(id),
        typed: Some(String::new()),
        reply: None,
        request: Job::start(&ctx, move || {
            rx.recv().map_err(io::Error::other)?;
            Ok(id)
        }),
    });
    h.run_steps(2);
    h.get_by_label("Goal").click();
    h.run_steps(3);
    assert!(f.chat(&h).goal_mode);
    tx.send(()).unwrap();
    wait(&mut h, |h| f.chat(h).pending.is_none());
    assert_eq!((f.choices(&h), f.chat(&h).composer()), (0, ""));
    Ok(())
}

#[test]
fn an_attachment_can_be_sent_again_from_an_older_page() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.prompt.clear();
    paste(&mut h, &f, &"x".repeat(LONG_PASTE));
    let ctx = h.ctx.clone();
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.pending = Some(crate::chat::Pending {
        conversation: Some(f.id),
        typed: Some(String::new()),
        reply: None,
        request: Job::start(&ctx, || Err(io::Error::other("refused"))),
    });
    wait(&mut h, |h| f.chat(h).pending.is_none());
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.before = Some(chat.turns.last().unwrap().number + 1);
    chat.updated = None;
    h.run_steps(3);
    h.get_by_label("Retry").click();
    wait(&mut h, |h| f.choices(h) == 0);
    assert_eq!(f.queued()?.len(), 1);
    Ok(())
}

#[test]
fn a_file_that_is_refused_is_told_above_the_message_until_dismissed() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let chat = h.state_mut().conversations.get_mut(&f.id).unwrap();
    chat.documents.notice = Some(PASTE_TOO_LONG.into());
    h.run_steps(3);
    let input = f.chat(&h).composer_input.unwrap();
    let field = h.ctx.read_response(input).unwrap().rect;
    assert!(h.get_by_label(PASTE_TOO_LONG).rect().bottom() < field.top());
    h.get_by_label("Dismiss").click();
    h.run_steps(3);
    assert!(h.query_by_label(PASTE_TOO_LONG).is_none());
    assert!(f.chat(&h).documents.notice.is_none());
    Ok(())
}

#[test]
fn a_message_for_a_bot_comes_back_for_that_bot_with_its_file() -> io::Result<()> {
    use crate::chat::drafts::tests::{flush, restart};
    let root = tempfile::tempdir()?;
    let (mut h, f) = Fixture::new(root.path())?;
    let role = ruca_sessions::chat::bots::Role {
        name: "Sage".into(),
        purpose: "Reads files".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = f
        .store
        .chats()?
        .register_bot(&f.path, Provider::Codex, role)?;
    h.state_mut()
        .open_chat_draft(f.path.clone())
        .start_with_bot(bot);
    let Some(Tab::Draft(tab)) = h.state().front_tab() else {
        panic!("no new chat")
    };
    let tab = *tab;
    flush(&mut h);
    let path = f.path.clone();
    let new = |h: &mut Window, act: &dyn Fn(&mut Chat)| {
        let tabs = h.state_mut().benches.get_mut(&path).unwrap();
        act(tabs.chat_drafts.get_mut(&tab).unwrap());
    };
    // Which bot it is for is no message by itself.
    assert!(!h.state().benches[&path].chat_drafts[&tab].loses_words());
    new(&mut h, &|chat| {
        chat.add_to_composer("For Sage");
        let file = Source::Workspace("notes".into());
        chat.documents.insert(file, None).unwrap();
    });
    h.run_steps(3);
    h.get_by_label("Use @reference").click();
    let ready = |h: &Window| {
        let chat = h.state().benches[&path].chat_drafts.get(&tab);
        chat.is_some_and(|chat| {
            chat.composer() == "For Sage" && !chat.documents.is_empty() && chat.documents.ready()
        })
    };
    wait(&mut h, ready);
    flush(&mut h);
    let mut h = restart(h)?;
    wait(&mut h, ready);
    let chat = &h.state().benches[&path].chat_drafts[&tab];
    assert_eq!(chat.bot, Some(bot));
    assert!(!chat.loses_words());
    Ok(())
}

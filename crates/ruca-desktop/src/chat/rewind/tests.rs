use crate::chat::{Chat, Provider, Store, Uuid};
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const THREAD: &str = "5f0c1f8e-52b8-4a0a-8f5c-0f3e7f1f5a11";

pub(in crate::chat) type Window = Harness<'static, Chat>;

pub(in crate::chat) struct Fixture {
    pub root: tempfile::TempDir,
    pub sessions: Store,
    pub id: Uuid,
    pub db: rusqlite::Connection,
}

impl Fixture {
    pub fn new(provider: Provider) -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let profile = root.path().join("profile");
        let sessions = Store::at(&profile)?;
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace)?;
        let id = sessions.chats()?.create(&workspace, provider)?;
        let db = rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap();
        let fixture = Self {
            root,
            sessions,
            id,
            db,
        };
        fs::create_dir_all(fixture.kept())?;
        for prompt in ["First question", "Second question", "Third question"] {
            fixture.turn(prompt, "completed", &[])?;
        }
        Ok(fixture)
    }

    pub fn workspace(&self) -> PathBuf {
        self.root.path().join("workspace")
    }

    pub fn kept(&self) -> PathBuf {
        self.root.path().join("claude/projects/here")
    }

    /// A turn, and the last message of it on Claude's disk.
    pub fn turn(&self, prompt: &str, state: &str, images: &[Uuid]) -> io::Result<()> {
        let (session, message) = (Uuid::new_v4(), Uuid::new_v4());
        let images = serde_json::to_string(images)?;
        let home = serde_json::to_vec(self.root.path().join("claude").as_os_str())?;
        self.db.execute(
            "INSERT INTO turns(chat,session,state,prompt,answer,created,image_ids) VALUES(?,?,?,?,'An answer',1,?)",
            rusqlite::params![self.id.to_string(), session.to_string(), state, prompt, images],
        ).unwrap();
        self.db
            .execute(
                "INSERT INTO chat_turn_ends VALUES(?,?,?,?)",
                rusqlite::params![session.to_string(), THREAD, message.to_string(), home],
            )
            .unwrap();
        let file = self.kept().join(format!("{THREAD}.jsonl"));
        let mut lines = fs::read_to_string(&file).unwrap_or_default();
        lines += &format!("{{\"uuid\":\"{message}\"}}\n");
        fs::write(file, lines)
    }

    /// A stored file and its copy.
    fn attach(&self, name: &str) -> io::Result<ruca_sessions::chat::files::Attached> {
        let chats = self.sessions.chats()?;
        let id = chats.attachment_start(self.id, name, 3, None)?.id;
        chats.attachment_append(self.id, id, 0, b"%P\xff")?;
        chats.attachment_commit(self.id, id)?;
        chats.lay_file(self.id, id)
    }

    pub fn window(&self) -> Window {
        self.window_of(self.id)
    }

    pub fn window_of(&self, id: Uuid) -> Window {
        let mut chat = Chat::of(id);
        chat.providers = Some(vec![Provider::Claude, Provider::Codex, Provider::Gemini]);
        let (sessions, cwd) = (self.sessions.clone(), self.workspace());
        let mut width = "comfortable".to_owned();
        let mut h = Harness::builder()
            .with_size(egui::vec2(1000., 860.))
            .build_ui_state(
                move |ui, chat: &mut Chat| chat.show(ui, &sessions, &cwd, &mut width, None),
                chat,
            );
        h.run_steps(4);
        h
    }

    fn said(&self) -> io::Result<Vec<String>> {
        let turns = self.sessions.chats()?.history(self.id, None, 100)?;
        Ok(turns.into_iter().map(|turn| turn.prompt).collect())
    }
}

pub(in crate::chat) fn press(h: &mut Window, at: egui::Pos2, button: egui::PointerButton) {
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: Default::default(),
        });
        h.run_steps(1);
    }
    h.run_steps(2);
}

pub(in crate::chat) fn click(h: &mut Window, label: &str) {
    let at = h.get_by_label(label).rect().center();
    press(h, at, egui::PointerButton::Primary);
}

fn menu(h: &mut Window, message: &str) {
    let at = h.get_by_label(message).rect().center();
    press(h, at, egui::PointerButton::Secondary);
}

pub(in crate::chat) fn wait(h: &mut Window, ready: impl Fn(&Window) -> bool) {
    let until = Instant::now() + Duration::from_secs(60);
    while !ready(h) {
        h.run_steps(2);
        assert!(Instant::now() < until, "the chat did not settle");
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(3);
}

fn ask(h: &mut Window, message: &str) {
    menu(h, message);
    click(h, "Rewind to here");
    wait(h, |h| h.query_by_label("Checking this chat…").is_none());
    h.get_by_label("Rewind to here?");
}

fn picture(root: &Path) -> io::Result<Vec<u8>> {
    let path = root.join("a.png");
    image::RgbaImage::new(8, 8).save(&path).unwrap();
    fs::read(path)
}

#[test]
fn the_message_returns_to_the_composer_after_the_user_agreed() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let bytes = picture(f.root.path())?;
    let chats = f.sessions.chats()?;
    let image = chats.attachment_start(f.id, "a.png", bytes.len() as u64, None)?;
    chats.attachment_append(f.id, image.id, 0, &bytes)?;
    chats.attachment_commit(f.id, image.id)?;
    f.db.execute(
        "UPDATE turns SET image_ids=? WHERE prompt='Second question'",
        [serde_json::to_string(&[image.id])?],
    )
    .unwrap();
    let mut h = f.window();
    h.state_mut().prompt = "A draft".to_owned();
    h.run_steps(2);

    ask(&mut h, "Second question");
    h.get_by_label("Discard this message and everything after it. The message returns to the composer so you can edit and resend it.");
    h.get_by_label_contains("What went stays in Ruca's data until then");
    h.get_by_label("1 later message and the agent's work shown with them leave this chat.");
    h.get_by_label("File changes on disk are kept.");
    crate::controls::dialog_tests::gets_low_again(&mut h);
    click(&mut h, "Cancel");
    assert!(h.query_by_label("Rewind to here?").is_none());
    assert_eq!(f.said()?.len(), 3);
    assert_eq!(h.state().composer(), "A draft");

    ask(&mut h, "Second question");
    click(&mut h, "Rewind");
    wait(&mut h, |h| !h.state().rewind.waiting());
    assert_eq!(f.said()?, ["First question"]);
    assert_eq!(h.state().composer(), "A draft\n\nSecond question");
    assert_eq!(h.state().pictures.count(), 1);
    assert!(h.state().pictures.ready());
    wait(&mut h, |h| h.query_by_label("First question").is_some());
    assert!(h.query_by_label("Third question").is_none());
    // Nothing was sent by going back.
    assert!(h.state().pending.is_none());
    Ok(())
}

#[test]
fn a_chat_left_meanwhile_gets_its_message_as_a_draft() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let mut h = f.window();
    ask(&mut h, "Third question");
    // The reply can only come once this is over.
    f.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let attach = |h: &Window| {
        h.get_by_label("Attach images")
            .accesskit_node()
            .is_disabled()
    };
    assert!(!attach(&h));
    click(&mut h, "Rewind");
    assert!(h.state().rewind.waiting());
    // More pictures now could leave no room for those of the message.
    assert!(attach(&h));
    let other = Uuid::new_v4();
    let previous = h.state_mut().current.replace(other);
    h.state_mut().switch_draft(previous);
    h.state_mut().prompt = "Elsewhere".to_owned();
    f.db.execute_batch("COMMIT").unwrap();
    wait(&mut h, |h| !h.state().rewind.waiting());
    assert_eq!(h.state().composer(), "Elsewhere");
    let previous = h.state_mut().current.replace(f.id);
    h.state_mut().switch_draft(previous);
    assert_eq!(h.state().composer(), "Third question");
    Ok(())
}

#[test]
fn a_chat_that_went_on_or_works_or_cannot_go_back_is_left_alone() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let mut h = f.window();
    ask(&mut h, "Second question");
    // Another window sends a message while the question is open.
    f.turn("From elsewhere", "completed", &[])?;
    click(&mut h, "Rewind");
    wait(&mut h, |h| !h.state().rewind.waiting());
    let error = h.state().error.clone().unwrap();
    assert!(error.contains("went on since"), "{error}");
    assert_eq!(f.said()?.len(), 4);
    assert_eq!(h.state().composer(), "");

    fs::remove_dir_all(f.kept())?;
    ask(&mut h, "Second question");
    assert!(h.query_by_label("Rewind").is_none());
    click(&mut h, "Cancel");

    f.db.execute(
        "UPDATE turns SET state='running',created=unixepoch()*1000 WHERE prompt='From elsewhere'",
        [],
    )
    .unwrap();
    h.state_mut().updated = None;
    wait(&mut h, |h| h.state().answering());
    menu(&mut h, "Second question");
    let item = h.get_by_label("Rewind to here");
    assert!(item.accesskit_node().is_disabled());

    let f = Fixture::new(Provider::Claude)?;
    let import = "INSERT INTO chat_imports(chat,format,source_id) VALUES(?,'claude','x')";
    f.db.execute(import, [f.id.to_string()]).unwrap();
    let mut h = f.window();
    menu(&mut h, "Second question");
    // In the toolbar and in the menu.
    assert_eq!(h.query_all_by_label("Find in chat").count(), 2);
    assert!(h.query_by_label("Rewind to here").is_none());
    Ok(())
}

#[test]
fn a_codex_chat_goes_back_too_and_the_question_names_codex() -> io::Result<()> {
    let f = Fixture::new(Provider::Codex)?;
    let mut h = f.window();
    // Codex has no session file here.
    ask(&mut h, "Second question");
    h.get_by_label("Codex's own record of this conversation no longer has that place. Choose another message, or start a new chat.");
    assert!(h.query_by_label("Rewind").is_none());
    click(&mut h, "Cancel");

    ask(&mut h, "First question");
    h.get_by_label("Codex starts with your next message as in a new chat.");
    click(&mut h, "Rewind");
    wait(&mut h, |h| !h.state().rewind.waiting());
    assert!(f.said()?.is_empty());
    assert_eq!(h.state().composer(), "First question");
    Ok(())
}

#[test]
fn the_question_says_what_gemini_will_not_know_any_more() -> io::Result<()> {
    let f = Fixture::new(Provider::Gemini)?;
    let mut h = f.window();
    ask(&mut h, "Second question");
    h.get_by_label("Gemini can't go back in its own session, so your next message starts a new one and brings along the text of this chat before this message, the newest 100 KB at most. Gemini won't know what its tools returned, any pictures, or what was said outside this chat, such as in a terminal.");
    crate::controls::dialog_tests::gets_low_again(&mut h);
    crate::controls::dialog_tests::fits_small(&mut h, "Cancel");
    click(&mut h, "Rewind");
    wait(&mut h, |h| !h.state().rewind.waiting());
    assert_eq!(f.said()?, ["First question"]);
    assert_eq!(h.state().composer(), "Second question");

    ask(&mut h, "First question");
    h.get_by_label("Gemini starts with your next message as in a new chat.");
    Ok(())
}

#[cfg(unix)]
fn git(folder: &Path, args: &[&str]) {
    let mut git = std::process::Command::new("git");
    let done = git.arg("-C").arg(folder).args(args).output().unwrap();
    assert!(done.status.success(), "{done:?}");
}

/// The files as they are now are those before the second question.
#[cfg(unix)]
fn snapshot(f: &Fixture) -> io::Result<()> {
    git(&f.workspace(), &["init", "-q"]);
    fs::write(f.workspace().join("a"), "one")?;
    let sql = "SELECT session FROM turns WHERE prompt='Second question'";
    let turn: String = f.db.query_row(sql, [], |r| r.get(0)).unwrap();
    let until = Instant::now() + Duration::from_secs(60);
    let profile = f.root.path().join("profile");
    ruca_workspace::file_snapshots::Snapshots::open(&profile, &f.workspace(), until)?
        .take(turn.parse().unwrap())?;
    f.db.execute(
        "INSERT INTO chat_file_snapshots(session) VALUES(?)",
        [&turn],
    )
    .unwrap();
    Ok(())
}

const ALSO: &str = "Also rewind workspace files";

fn asked_with_files(h: &mut Window) {
    ask(h, "Second question");
    wait(h, |h| h.query_by_label("Checking file snapshot…").is_none());
}

#[cfg(unix)]
#[test]
fn the_files_go_back_only_when_the_user_ticks_it() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    snapshot(&f)?;
    let file = f.workspace().join("a");
    fs::write(&file, "two")?;
    fs::write(f.workspace().join("new"), "new")?;
    let mut h = f.window();
    asked_with_files(&mut h);
    h.get_by_label_contains(
        "This puts 1 file back as before this message and deletes 1 file made since.",
    );
    h.get_by_label("File changes on disk are kept.");
    h.get_by_label("Rewind");
    click(&mut h, ALSO);
    assert!(h.query_by_label("File changes on disk are kept.").is_none());
    assert!(h.query_by_label("Rewind").is_none());

    // The files change while the question is open.
    fs::write(&file, "three")?;
    click(&mut h, "Rewind chat & files");
    wait(&mut h, |h| !h.state().rewind.waiting());
    assert_eq!(fs::read(&file)?, b"three");
    assert_eq!(f.said()?.len(), 3);

    // The question comes again with the files as they are now, and is not ticked by itself.
    let checked = |h: &Window| h.query_by_label("Checking file snapshot…").is_none();
    wait(&mut h, |h| {
        checked(h) && h.query_by_label("Checking this chat…").is_none()
    });
    h.get_by_label_contains("changed since you were asked. Nothing was changed.");
    assert_eq!(h.state().error, None);
    h.get_by_label("Rewind");
    click(&mut h, ALSO);
    click(&mut h, "Rewind chat & files");
    wait(&mut h, |h| !h.state().rewind.waiting());
    assert_eq!(h.state().error, None);
    assert_eq!(f.said()?, ["First question"]);
    assert_eq!(h.state().composer(), "Second question");
    assert_eq!(fs::read(&file)?, b"one");
    assert!(!f.workspace().join("new").exists());
    assert!(crate::toast::showing(&h.ctx, super::FILES_BACK));
    let kept = super::replaced(&h.ctx).unwrap();
    assert_eq!(fs::read(kept.join("a"))?, b"three");
    Ok(())
}

#[test]
fn without_a_snapshot_the_dialog_says_why_and_the_chat_still_goes_back() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let mut h = f.window();
    asked_with_files(&mut h);
    h.get_by_label("No file snapshot was saved for this message.");
    let ticks = h.get_by_label(ALSO);
    assert!(ticks.accesskit_node().is_disabled());
    click(&mut h, "Rewind");
    wait(&mut h, |h| !h.state().rewind.waiting());
    assert_eq!(f.said()?, ["First question"]);
    assert!(!crate::toast::showing(&h.ctx, super::FILES_BACK));
    Ok(())
}

#[cfg(unix)]
#[test]
fn files_that_did_not_change_cannot_go_back() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    snapshot(&f)?;
    let mut h = f.window();
    asked_with_files(&mut h);
    h.get_by_label("The files are as they were before this message.");
    let ticks = h.get_by_label(ALSO);
    assert!(ticks.accesskit_node().is_disabled());
    Ok(())
}

#[test]
fn a_message_returns_with_what_it_mentions_and_without_the_lines_for_the_agent() -> io::Result<()> {
    use ruca_sessions::chat::mentions::{Mention, Target, notes};
    let f = Fixture::new(Provider::Claude)?;
    let mention = Mention::new("Parser", Target::Chat(f.id), "ruca-session").unwrap();
    let body = "Ask @\"Parser\"";
    let sent = format!("{body}{}", notes(std::slice::from_ref(&mention)));
    f.turn(&sent, "completed", &[])?;
    let mut h = f.window();
    ask(&mut h, body);
    click(&mut h, "Rewind");
    wait(&mut h, |h| !h.state().rewind.waiting());
    assert_eq!(h.state().composer(), body);
    assert_eq!(h.state().mentions.named(Some(f.id), body), [mention]);
    Ok(())
}

#[test]
fn a_message_of_only_a_file_has_its_menu_too() -> io::Result<()> {
    use ruca_sessions::chat::files::notes;
    let f = Fixture::new(Provider::Claude)?;
    f.turn(&notes(&[f.attach("a.pdf")?]), "completed", &[])?;
    let mut h = f.window();
    ask(&mut h, "a.pdf · PDF, 3 B");
    click(&mut h, "Rewind");
    wait(&mut h, |h| !h.state().rewind.waiting());
    assert_eq!((h.state().composer(), f.said()?.len()), ("", 3));
    h.get_by_label("Copy · a.pdf · 3 B");
    Ok(())
}

#[test]
fn a_message_returns_without_a_file_that_was_removed_but_not_with_a_damaged_one() -> io::Result<()>
{
    use ruca_sessions::chat::files::notes;
    let f = Fixture::new(Provider::Claude)?;
    let odd = f.attach("odd.pdf")?;
    let gone = f.attach("gone.pdf")?;
    f.turn(
        &format!("Odd{}", notes(&[odd.clone(), gone.clone()])),
        "completed",
        &[],
    )?;
    f.sessions
        .chats()?
        .remove_attachment(f.id, gone.id, false)?;
    let set = |sha: &str| {
        let sql = "UPDATE chat_attachments SET sha=? WHERE id=?";
        let old = "SELECT sha FROM chat_attachments WHERE id=?";
        let id = odd.id.to_string();
        let was: String = f.db.query_row(old, [&id], |r| r.get(0)).unwrap();
        f.db.execute(sql, [sha, &id]).unwrap();
        was
    };
    let sha = set("0");
    let mut h = f.window();
    let back = |h: &mut Window| {
        ask(h, "Odd");
        click(h, "Rewind");
        wait(h, |h| !h.state().rewind.waiting());
    };
    back(&mut h);
    assert!(h.state_mut().error.take().unwrap().contains("integrity"));
    assert_eq!(f.said()?.len(), 4);
    set(&sha);
    back(&mut h);
    assert_eq!(h.state().error, None);
    h.get_by_label("Copy · odd.pdf · 3 B");
    assert!(h.query_by_label_contains("gone.pdf").is_none());
    let said = crate::toast::said(&h.ctx);
    assert!(
        said.iter()
            .any(|said| said.ends_with("not attached again: gone.pdf")),
        "{said:?}"
    );
    Ok(())
}

#[test]
fn a_message_returns_with_its_files() -> io::Result<()> {
    use ruca_sessions::chat::files::{notes, split};
    let f = Fixture::new(Provider::Claude)?;
    let chats = f.sessions.chats()?;
    let (own, later) = (f.attach("a.pdf")?, f.attach("b.pdf")?);
    let sent = format!("Read it{}", notes(std::slice::from_ref(&own)));
    f.turn(&sent, "completed", &[])?;
    f.turn(&format!("More{}", notes(&[later])), "completed", &[])?;
    let mut h = f.window();
    h.get_by_label("a.pdf · PDF, 3 B");
    assert!(h.query_by_label_contains("[Ruca file").is_none());
    ask(&mut h, "Read it");
    h.get_by_label_contains("1 later message with 1 file and the agent's work");
    click(&mut h, "Rewind");
    wait(&mut h, |h| !h.state().rewind.waiting());
    assert_eq!(h.state().error, None);
    assert_eq!(h.state().composer(), "Read it");
    assert!(chats.attachments(f.id)?.is_empty());
    // It waits for an undo until the next message starts.
    assert!(Path::new(&own.path).exists());

    // It is sent as before, from a new copy.
    h.get_by_label("Copy · a.pdf · 3 B");
    f.db.execute(
        "INSERT INTO turns(chat,session,state,prompt,created) VALUES(?,?,'running','held',?)",
        rusqlite::params![f.id.to_string(), Uuid::new_v4().to_string(), i64::MAX / 2],
    )
    .unwrap();
    wait(&mut h, |h| h.query_by_label("Queue").is_some());
    click(&mut h, "Queue");
    wait(&mut h, |h| h.state().pending.is_none());
    assert_eq!(h.state().error, None);
    let queued = chats.queue_list(f.id)?.pop().unwrap();
    let (body, files) = split(&queued.prompt);
    assert_eq!((body, files[0].name.as_str()), ("Read it", "a.pdf"));
    assert_eq!(fs::read(&files[0].path)?, b"%P\xff");
    Ok(())
}

#[test]
fn the_files_of_an_answer_in_the_last_turn_are_told_of() -> io::Result<()> {
    use ruca_sessions::chat::files::notes;
    let f = Fixture::new(Provider::Claude)?;
    let said = format!("You answered: Q? → [a.pdf]{}", notes(&[f.attach("a.pdf")?]));
    let insert = "INSERT INTO chat_asks(item,chat,session,created,label,state,said)
        SELECT ?,chat,session,1,'Q?','done',? FROM turns WHERE prompt='Third question'";
    let item = Uuid::new_v4().to_string();
    f.db.execute(insert, [item, said]).unwrap();
    let mut h = f.window();
    ask(&mut h, "Third question");
    const OWN: &str = "What you attached to your answers in this turn leaves the chat too: 1 file.";
    h.get_by_label(OWN);
    // Later messages are told of with the files they have themselves.
    f.turn("Fourth question", "completed", &[])?;
    let mut h = f.window();
    ask(&mut h, "Third question");
    h.get_by_label("1 later message and the agent's work shown with them leave this chat.");
    h.get_by_label(OWN);
    Ok(())
}

const UNDO: &str = "Undo rewind";

fn rewind(h: &mut Window, message: &str) {
    ask(h, message);
    click(h, "Rewind");
    wait(h, |h| {
        !h.state().rewind.waiting() && h.query_by_label(UNDO).is_some()
    });
}

fn undone(h: &mut Window) {
    wait(h, |h| {
        !h.state().rewind.waiting() && h.query_by_label(UNDO).is_none()
    });
    assert_eq!(h.state().error, None);
}

#[test]
fn an_undo_brings_the_messages_back_and_takes_this_one_out_of_the_composer() -> io::Result<()> {
    use ruca_sessions::chat::files::notes;
    let f = Fixture::new(Provider::Claude)?;
    let bytes = picture(f.root.path())?;
    let chats = f.sessions.chats()?;
    let image = chats.attachment_start(f.id, "a.png", bytes.len() as u64, None)?;
    chats.attachment_append(f.id, image.id, 0, &bytes)?;
    chats.attachment_commit(f.id, image.id)?;
    let sent = format!("Look at both{}", notes(&[f.attach("a.pdf")?]));
    f.turn(&sent, "completed", &[image.id])?;
    let all = f.said()?;
    let mut h = f.window();
    assert!(h.query_by_label(UNDO).is_none());
    h.state_mut().prompt = "A draft".to_owned();
    rewind(&mut h, "Look at both");
    h.get_by_label("Rewound to before “Look at both”");
    h.get_by_label("Copy · a.pdf · 3 B");
    assert_eq!(h.state().pictures.count(), 1);
    // Another window offers it too, and it has nothing to take out of its composer.
    let mut other = f.window();
    other.get_by_label(UNDO);
    click(&mut h, UNDO);
    undone(&mut h);
    assert_eq!(f.said()?, all);
    assert_eq!(h.state().composer(), "A draft");
    assert_eq!(h.state().pictures.count(), 0);
    assert!(h.query_by_label("Copy · a.pdf · 3 B").is_none());
    wait(&mut h, |h| h.query_by_label("Look at both").is_some());
    h.get_by_label("a.pdf · PDF, 3 B");
    assert!(h.query_by_label("New").is_none());
    other.state_mut().updated = None;
    wait(&mut other, |h| h.query_by_label(UNDO).is_none());

    // What the user made of the message since stays.
    rewind(&mut h, "Look at both");
    h.state_mut().prompt = "Look at both, please".to_owned();
    click(&mut h, UNDO);
    undone(&mut h);
    assert_eq!(f.said()?, all);
    assert_eq!(h.state().composer(), "Look at both, please");
    assert_eq!(h.state().pictures.count(), 1);
    h.get_by_label("Copy · a.pdf · 3 B");
    Ok(())
}

#[test]
fn an_undo_ends_with_the_next_message_and_with_another_rewind() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let mut h = f.window();
    rewind(&mut h, "Third question");
    ask(&mut h, "Second question");
    h.get_by_label("The rewind before this one can no longer be undone then. What it took away is deleted for good.");
    // It waits for the answer.
    let undo = h.get_by_label(UNDO);
    assert!(undo.accesskit_node().is_disabled());
    click(&mut h, "Rewind");
    wait(&mut h, |h| {
        h.query_by_label("Rewound to before “Second question”")
            .is_some()
    });

    // Another window sends a message before the click.
    f.turn("From elsewhere", "completed", &[])?;
    click(&mut h, UNDO);
    wait(&mut h, |h| {
        !h.state().rewind.waiting() && h.query_by_label(UNDO).is_none()
    });
    let error = h.state().error.clone().unwrap();
    assert!(error.contains("can't be undone any more"), "{error}");
    assert_eq!(f.said()?, ["First question", "From elsewhere"]);
    assert_eq!(h.state().composer(), "Third question\n\nSecond question");
    Ok(())
}

#[test]
fn an_undo_of_a_chat_left_meanwhile_takes_the_message_out_of_its_draft() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    let mut h = f.window();
    rewind(&mut h, "Third question");
    f.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    click(&mut h, UNDO);
    assert!(h.state().rewind.waiting());
    let previous = h.state_mut().current.replace(Uuid::new_v4());
    h.state_mut().switch_draft(previous);
    h.state_mut().prompt = "Third question".to_owned();
    f.db.execute_batch("COMMIT").unwrap();
    wait(&mut h, |h| !h.state().rewind.waiting());
    assert_eq!(f.said()?.len(), 3);
    assert_eq!(h.state().composer(), "Third question");
    let previous = h.state_mut().current.replace(f.id);
    h.state_mut().switch_draft(previous);
    assert_eq!(h.state().composer(), "");
    Ok(())
}

#[cfg(unix)]
#[test]
fn the_files_are_named_with_what_happens_to_each_before_the_user_agrees() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    fs::write(f.workspace().join("gone"), "one")?;
    snapshot(&f)?;
    fs::remove_file(f.workspace().join("gone"))?;
    for n in 10..20 {
        fs::write(f.workspace().join(format!("new-{n}")), "new")?;
    }
    fs::write(f.workspace().join("z\nend"), "new")?;
    let mut h = f.window();
    asked_with_files(&mut h);
    let count = |h: &Window, does: &str| h.query_all_by_label(does).count();
    h.get_by_label("gone");
    h.get_by_label("new-16");
    assert_eq!((count(&h, "Brought back"), count(&h, "Deleted")), (1, 7));
    assert!(h.query_by_label("new-17").is_none());
    click(&mut h, "Show 4 more");
    h.run_steps(2);
    h.get_by_label("new-17");
    assert!(h.query_by_label("Show 4 more").is_none());
    // The rest is reached with the keyboard as well.
    h.get_by_label("Files").focus();
    h.run_steps(2);
    h.key_press(egui::Key::End);
    h.run_steps(3);
    h.get_by_label("z end");
    assert!(
        h.query_by_label_contains("while this chat was not working")
            .is_none()
    );
    click(&mut h, "Cancel");

    // The turns were over before these were written.
    f.db.execute("UPDATE turns SET finished=2", []).unwrap();
    fs::write(f.workspace().join("a"), "two")?;
    // Once the chat reads it, each turn gets a line more, which moves the messages.
    wait(&mut h, |h| {
        h.query_all_by_label("Worked for 0s").count() == 3
    });
    asked_with_files(&mut h);
    h.get_by_label_contains("12 files were last changed while this chat was not working");
    // The smallest window has room for the buttons.
    h.set_size(egui::vec2(760., 480.));
    h.run_steps(4);
    assert!(h.get_by_label("Cancel").rect().bottom() < 480.);
    Ok(())
}

#[cfg(unix)]
#[test]
fn an_undo_that_changes_files_asks_first_and_names_them() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    snapshot(&f)?;
    let (file, new) = (f.workspace().join("a"), f.workspace().join("new"));
    fs::write(&file, "two")?;
    fs::write(&new, "new")?;
    let mut h = f.window();
    asked_with_files(&mut h);
    click(&mut h, ALSO);
    click(&mut h, "Rewind chat & files");
    wait(&mut h, |h| h.query_by_label(UNDO).is_some());
    assert_eq!((fs::read(&file)?, new.exists()), (b"one".to_vec(), false));
    let ask = |h: &mut Window| {
        click(h, UNDO);
        wait(h, |h| h.query_by_label("Checking file snapshot…").is_none());
        h.get_by_label("Undo this rewind?");
    };

    // The user went on in one of them.
    fs::write(&file, "by hand")?;
    ask(&mut h);
    h.get_by_label_contains(
        "1 file changed again since the rewind. It is listed first, and this undoes that too.",
    );
    h.get_by_label_contains("This puts 2 files back as before the rewind.");
    crate::controls::dialog_tests::gets_low_again(&mut h);
    click(&mut h, "Cancel");
    assert_eq!(fs::read(&file)?, b"by hand");
    assert_eq!(f.said()?.len(), 1);

    ask(&mut h);
    fs::write(&file, "later")?;
    click(&mut h, "Undo chat & files");
    wait(&mut h, |h| {
        h.query_by_label_contains("changed since you were asked")
            .is_some()
    });
    wait(&mut h, |h| {
        h.query_by_label("Checking file snapshot…").is_none()
    });
    assert_eq!((fs::read(&file)?, new.exists()), (b"later".to_vec(), false));
    click(&mut h, "Undo chat & files");
    undone(&mut h);
    assert_eq!(f.said()?.len(), 3);
    assert_eq!(
        (fs::read(&file)?, fs::read(&new)?),
        (b"two".to_vec(), b"new".to_vec())
    );
    assert_eq!(h.state().composer(), "");
    let kept = super::replaced(&h.ctx).unwrap();
    assert_eq!(fs::read(kept.join("a"))?, b"later");

    // The chat alone, and the files stay as the rewind left them.
    asked_with_files(&mut h);
    click(&mut h, ALSO);
    click(&mut h, "Rewind chat & files");
    wait(&mut h, |h| h.query_by_label(UNDO).is_some());
    ask(&mut h);
    click(&mut h, "Also bring the workspace files back");
    click(&mut h, "Undo chat only");
    undone(&mut h);
    assert_eq!(f.said()?.len(), 3);
    assert_eq!((fs::read(&file)?, new.exists()), (b"one".to_vec(), false));
    Ok(())
}

#[cfg(unix)]
#[test]
fn ruca_closes_only_after_the_files_are_back() -> io::Result<()> {
    let f = Fixture::new(Provider::Claude)?;
    snapshot(&f)?;
    let file = f.workspace().join("a");
    fs::write(&file, "two")?;
    let mut h = f.window();
    asked_with_files(&mut h);
    click(&mut h, ALSO);
    let busy = || {
        let db = f.root.path().join("profile/sessions/chats.sqlite3");
        let db = rusqlite::Connection::open(db).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            db.execute_batch("COMMIT").unwrap();
        })
    };
    let end = |h: &Window| {
        h.state()
            .rewind
            .end(Instant::now() + Duration::from_secs(60))
    };
    let db = busy();
    click(&mut h, "Rewind chat & files");
    end(&h);
    db.join().unwrap();
    assert_eq!((fs::read(&file)?, f.said()?.len()), (b"one".to_vec(), 1));

    // The next start offers to undo it.
    let mut h = f.window();
    click(&mut h, UNDO);
    wait(&mut h, |h| {
        h.query_by_label("Checking file snapshot…").is_none()
    });
    let db = busy();
    click(&mut h, "Undo chat & files");
    end(&h);
    db.join().unwrap();
    assert_eq!((fs::read(&file)?, f.said()?.len()), (b"two".to_vec(), 3));
    Ok(())
}

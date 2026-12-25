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
    let until = Instant::now() + Duration::from_secs(20);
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
    h.get_by_label(
        "1 later message and the agent's work shown with them leave this chat for good.",
    );
    h.get_by_label("File changes on disk are kept.");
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

    let f = Fixture::new(Provider::Gemini)?;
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
    let error = h.state().error.clone().unwrap();
    assert!(error.contains("changed since you were asked"), "{error}");
    assert_eq!(fs::read(&file)?, b"three");
    assert_eq!(f.said()?.len(), 3);

    // It is not ticked again by itself.
    asked_with_files(&mut h);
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
    assert!(!Path::new(&own.path).exists());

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

//! A room drawn on its own over a scratch profile. No agent is started: the scripted worker is
//! a folder, which cannot run, and answers are written straight into the store.
use super::*;
use crate::controls::spoken::tests::heard;
use cap_std::fs::Dir;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::chat::{Provider, bots::Role};
use rusqlite::{Connection, params};

struct View {
    store: Store,
    room: Room,
    cwd: PathBuf,
    dir: Dir,
    replies: BTreeMap<Uuid, Replies>,
    behavior: crate::chat::behavior::Behavior,
    saves: crate::chat::drafts::Window,
}
type Window = Harness<'static, View>;

struct Fixture {
    h: Window,
    chats: Chats,
    db: Connection,
    group: Uuid,
    bots: [Uuid; 2],
    _root: tempfile::TempDir,
}

fn other(error: impl std::error::Error + Send + Sync + 'static) -> io::Error {
    io::Error::other(error)
}

/// A group of Sage and Ivy, seen in its main room or in a new thread.
fn fixture(thread: bool) -> io::Result<Fixture> {
    let root = tempfile::tempdir()?;
    let profile = root.path().join("profile");
    let store = Store::at(&profile)?;
    let chats = store.chats()?;
    let mut bots = [Uuid::nil(); 2];
    for (id, name) in bots.iter_mut().zip(["Sage", "Ivy"]) {
        *id = chats.register_bot(
            root.path(),
            Provider::Codex,
            Role {
                name: name.into(),
                purpose: "Review".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
    }
    let group = chats.create_group("Crew", &bots)?.id.parse().unwrap();
    let room = if thread {
        chats.new_group_room(group, NEW_THREAD)?
    } else {
        group
    };
    let view = View {
        store,
        room: Room::new(group, room),
        cwd: root.path().to_owned(),
        dir: Dir::open_ambient_dir(root.path(), cap_std::ambient_authority())?,
        replies: BTreeMap::from([(group, Replies::Bot(bots[0]))]),
        behavior: Default::default(),
        saves: Default::default(),
    };
    let mut h = Harness::builder()
        .with_size(egui::vec2(760., 640.))
        .build_ui_state(
            |ui, view: &mut View| {
                let workspace = Workspace {
                    active: true,
                    drafts: view.saves.host(None),
                    changed_files: false,
                    behavior: view.behavior,
                    pictures: None,
                    peers: &[],
                    cwd: &view.cwd,
                    files: Some(crate::terminal::LinkWorkspace {
                        path: &view.cwd,
                        root: &view.dir,
                    }),
                };
                view.room.show(
                    ui,
                    &view.store,
                    workspace,
                    "comfortable",
                    &Default::default(),
                    &mut view.replies,
                );
            },
            view,
        );
    crate::configure_style(&h.ctx);
    wait(&mut h, |h| h.state().room.current.is_some());
    Ok(Fixture {
        h,
        chats,
        db: Connection::open(profile.join("sessions/chats.sqlite3")).map_err(other)?,
        group,
        bots,
        _root: root,
    })
}

#[track_caller]
fn wait(h: &mut Window, condition: impl Fn(&Window) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(90);
    while !condition(h) {
        assert!(
            Instant::now() < deadline,
            "room timed out, notice {:?}, error {:?}",
            h.state().room.notice,
            h.state().room.read_error
        );
        h.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    h.run_steps(3);
}

/// Where a text is for a reader. Find lays a post out once more to measure it, hidden from them.
fn shown(h: &Window, text: &str) -> Vec<egui::Rect> {
    let nodes = h.query_all_by_label_contains(text).filter(|node| {
        let mut above = Some(node.accesskit_node());
        while let Some(node) = above {
            if node.is_hidden() {
                return false;
            }
            above = node.parent();
        }
        true
    });
    nodes.map(|node| node.rect()).collect()
}

impl Fixture {
    /// An owner post, with an answer in `state` from each of `from`.
    fn post(&self, text: &str, from: &[(Uuid, &str, &str, Option<&str>)]) -> io::Result<u64> {
        let room = self.h.state().room.room.to_string();
        let g = self.group.to_string();
        self.db
            .execute(
                "INSERT INTO bot_group_posts(request,g,room,revision,audience,body,at) VALUES(?,?,?,1,'\"all\"',?,1)",
                params![Uuid::new_v4().to_string(), g, room, text],
            )
            .map_err(other)?;
        let post = self.db.last_insert_rowid();
        for (bot, state, answer, error) in from {
            let bot = bot.to_string();
            let chat: Option<String> = self
                .db
                .query_row(
                    "SELECT chat FROM bot_group_chats WHERE room=? AND bot=?",
                    [&room, &bot],
                    |r| r.get(0),
                )
                .ok();
            let chat = match chat {
                Some(chat) => chat,
                None => {
                    let chat = self
                        .chats
                        .create(&self.h.state().cwd, Provider::Codex)?
                        .to_string();
                    self.db
                        .execute(
                            "INSERT INTO bot_group_chats SELECT ?1,g,bot,generation,?2 FROM bot_group_members WHERE g=?3 AND bot=?4",
                            params![room, chat, g, bot],
                        )
                        .map_err(other)?;
                    chat
                }
            };
            // Within the missing worker's grace for the whole test. One that never started has less.
            let ahead = if *state == "queued" { 10_000 } else { 600_000 };
            let at = crate::sidebar::now_ms() + ahead;
            self.db
                .execute(
                    "INSERT INTO turns(chat,session,prompt,state,answer,error,created) VALUES(?,?,'x',?,?,?,?)",
                    params![chat, Uuid::new_v4().to_string(), state, answer, error, at],
                )
                .map_err(other)?;
            self.db
                .execute(
                    "INSERT INTO bot_group_deliveries VALUES(?,?,?,?)",
                    params![post, bot, chat, self.db.last_insert_rowid()],
                )
                .map_err(other)?;
        }
        Ok(post as u64)
    }

    fn refresh(&mut self) {
        self.h.state_mut().room.invalidate();
        wait(&mut self.h, |h| h.state().room.observed.is_some());
    }

    fn drop(&mut self, path: &Path) {
        let at = self.h.get_by_label("Send").rect().center();
        self.h
            .input_mut()
            .events
            .push(egui::Event::PointerMoved(at));
        self.h.input_mut().dropped_files.push(egui::DroppedFile {
            path: Some(path.to_owned()),
            ..Default::default()
        });
        self.h.run_steps(3);
    }

    fn write(&mut self, text: &str) {
        self.h.state_mut().room.focus = true;
        self.h.run_steps(2);
        self.h
            .input_mut()
            .events
            .push(egui::Event::Text(text.into()));
        self.h.run_steps(3);
    }

    fn history(&self) -> io::Result<Vec<Post>> {
        self.chats
            .group_history(self.group, Some(self.h.state().room.room), None, 50)
    }
}

#[test]
fn a_room_shows_every_answer_live_and_loads_older_posts_on_request() -> io::Result<()> {
    let mut f = fixture(false)?;
    let [sage, ivy] = f.bots;
    // Who can run, and where, before anything is sent.
    f.h.get_by_label_contains("Ivy · Codex in ");
    for n in 0..PAGE {
        f.post(&format!("Old {n}"), &[])?;
    }
    let long = "word ".repeat(1200);
    f.post(
        "First",
        &[
            (sage, "completed", &format!("{long}the end"), None),
            (ivy, "failed", "", Some("The model is not available")),
        ],
    )?;
    let live = f.post("Second", &[(ivy, "running", "", None)])?;
    f.refresh();
    let room = &f.h.state().room;
    assert_eq!(room.posts.len(), usize::from(PAGE));
    // The whole answer, where the room's own history cuts it.
    let first = &room.posts[&(live - 1)];
    let answer = first
        .replies
        .iter()
        .find(|reply| reply.bot == sage.to_string())
        .unwrap();
    assert!(answer.answer.ends_with("the end"));
    f.h.get_by_label("The model is not available");
    f.h.get_by_label("Working");
    f.h.get_by_label("Stop Ivy");
    assert!(f.h.query_by_label("Reply to Ivy").is_some());

    // Its text, not what the walk tells a screen reader.
    let says = |h: &Window, text: &str| {
        h.query_all_by_value(text).next().is_some() || h.query_by_label(text).is_some()
    };
    // Written by another client while the room is open.
    f.db.execute(
        "UPDATE turns SET state='completed',answer='All green' WHERE state='running'",
        [],
    )
    .map_err(other)?;
    f.post("Third", &[])?;
    wait(&mut f.h, |h| {
        says(h, "All green") && h.query_by_label("Third").is_some()
    });
    assert!(f.h.query_by_label("Stop Ivy").is_none());

    // Two older pages would hold all 23 posts; the first request brings what is left.
    assert!(!f.h.state().room.posts.contains_key(&1));
    let (ctx, store) = (f.h.ctx.clone(), f.h.state().store.clone());
    assert!(f.h.state().room.more);
    f.h.state_mut().room.load_earlier(&ctx, &store, None);
    wait(&mut f.h, |h| h.state().room.posts.contains_key(&1));
    assert_eq!(f.h.state().room.posts.len(), usize::from(PAGE) + 3);
    assert!(!f.h.state().room.more);
    Ok(())
}

#[test]
fn stop_ends_one_member_or_every_answer_under_way() -> io::Result<()> {
    let mut f = fixture(false)?;
    let [sage, ivy] = f.bots;
    f.post(
        "Go",
        &[(sage, "queued", "", None), (ivy, "queued", "", None)],
    )?;
    f.refresh();
    f.h.get_by_label("Stop Sage").click();
    let states = |h: &Window| {
        let post = h.state().room.posts.values().next().unwrap();
        let mut states: Vec<_> = post
            .replies
            .iter()
            .map(|reply| (reply.bot.clone(), reply.state.clone()))
            .collect();
        states.sort();
        states
    };
    wait(&mut f.h, |h| {
        states(h).contains(&(sage.to_string(), "canceled".into()))
            && h.state().room.stopping.is_none()
    });
    assert!(states(&f.h).contains(&(ivy.to_string(), "queued".into())));
    f.h.get_by_label("Stop all bots").click();
    wait(&mut f.h, |h| {
        states(h).iter().all(|(_, state)| state == "canceled")
    });
    assert!(f.h.query_by_label("Stop all bots").is_none());
    Ok(())
}

#[test]
fn a_picked_bot_is_mentioned_by_its_whole_name() -> io::Result<()> {
    let mut f = fixture(false)?;
    f.chats.rename_bot(f.bots[1], "Ivy Bot")?;
    f.refresh();
    f.write("@iv");
    f.h.get_by_label("@Ivy Bot").click();
    f.h.run_steps(3);
    assert_eq!(f.h.state().room.draft, "@Ivy Bot ");
    f.h.get_by_label("Replies: Ivy Bot");
    Ok(())
}

#[test]
fn the_list_of_a_room_goes_by_the_keys_and_its_box_gets_what_is_typed() -> io::Result<()> {
    use egui::{Event, Key};
    let mut f = fixture(false)?;
    f.chats.rename_bot(f.bots[1], "Ivy Bot")?;
    f.refresh();
    f.write("Hi @");
    let row = |name| f.h.get_by_label(name).rect().top();
    assert!(row("@Ivy Bot").max(row("@Sage")) < row("@everyone"));
    // The members stand by their ids, which are new in each run.
    let mut names = ["@Ivy Bot", "@Sage"];
    names.sort_by(|a, b| row(a).total_cmp(&row(b)));
    f.h.key_press(Key::ArrowDown);
    f.h.key_press(Key::Enter);
    f.h.run_steps(3);
    assert_eq!(f.h.state().room.draft, format!("Hi {} ", names[1]));
    assert!(f.h.query_by_label("@everyone").is_none());
    // The name goes on behind its space, and ends with it.
    f.write("and @ivy b");
    f.h.key_press(Key::Tab);
    f.h.run_steps(3);
    let said = format!("Hi {} and @Ivy Bot ", names[1]);
    assert_eq!(f.h.state().room.draft, said);
    let field = f.h.state().room.field();
    assert_eq!(f.h.ctx.memory(|m| m.focused()), Some(field));
    // As in Orca a room does not bring back what was posted.
    f.h.state_mut().room.draft.clear();
    f.post("Posted", &[])?;
    f.refresh();
    f.h.key_press(Key::ArrowUp);
    f.h.run_steps(3);
    assert_eq!(f.h.state().room.draft, "");

    f.h.ctx.memory_mut(|m| m.surrender_focus(field));
    f.h.run_steps(3);
    f.h.input_mut().events.push(Event::Text("Go".into()));
    f.h.run_steps(3);
    assert_eq!(f.h.state().room.draft, "Go");
    assert!(f.h.state().room.sending.is_none());

    // A list that is open does not keep Shift+Tab, which leads to the messages.
    f.write(" @");
    f.h.get_by_label("@everyone");
    f.h.key_press_modifiers(egui::Modifiers::SHIFT, Key::Tab);
    f.h.run_steps(3);
    assert_ne!(f.h.ctx.memory(|m| m.focused()), Some(field));
    // Reply names the bot in front of the words, which go on at their end.
    f.h.state_mut().room.draft = "Go".into();
    f.post("Asked", &[(f.bots[0], "completed", "Answered", None)])?;
    f.refresh();
    f.h.get_by_label("Reply to Sage").click();
    f.h.run_steps(3);
    assert!(f.h.query_by_label("@everyone").is_none());
    f.h.input_mut().events.push(Event::Text(" on".into()));
    f.h.run_steps(3);
    assert_eq!(f.h.state().room.draft, "@Sage Go on");
    Ok(())
}

#[test]
fn a_note_is_posted_once_names_its_thread_and_a_changed_group_refuses_it() -> io::Result<()> {
    let mut f = fixture(true)?;
    let room = f.h.state().room.room;
    f.h.state_mut().replies.insert(f.group, Replies::Mentions);
    f.h.state_mut().room.worker = Some(PathBuf::new());
    f.write("Plan the release");
    f.h.get_by_label("Replies: Only when mentioned");
    f.h.key_press(egui::Key::Enter);
    f.h.key_press(egui::Key::Enter);
    f.h.run_steps(2);
    wait(&mut f.h, |h| {
        h.state().room.draft.is_empty() && h.state().room.sending.is_none()
    });
    let history = f.history()?;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].text, "Plan the release");
    assert!(history[0].replies.is_empty());
    assert_eq!(
        f.chats.group_thread(f.group, room)?.title,
        "Plan the release"
    );
    wait(&mut f.h, |h| {
        h.state().room.title() == Some("Plan the release")
    });

    // The members change after they were shown: the post is refused and the text stays.
    f.write("@Sage go");
    f.h.get_by_label("Replies: Sage");
    let revision = f.chats.group(f.group)?.revision;
    f.chats
        .update_group(f.group, revision, Some("Other"), &[])?;
    f.h.get_by_label("Send").click();
    wait(&mut f.h, |h| h.state().room.notice.is_some());
    f.h.get_by_label("The group changed. Review the current members, then send again.");
    assert_eq!(f.h.state().room.draft, "@Sage go");
    assert_eq!(f.history()?.len(), 1);
    assert!(f.chats.list()?.is_empty());

    // An unknown name is corrected before anything is sent.
    f.h.state_mut().room.draft = "@Nobody go".into();
    f.h.run_steps(2);
    f.h.get_by_label("Send").click();
    f.h.run_steps(3);
    f.h.get_by_label(audience::CORRECT);
    assert!(f.h.state().room.sending.is_none());
    Ok(())
}

#[test]
fn an_unconfirmed_post_is_looked_up_by_its_request_and_never_sent_again() -> io::Result<()> {
    let mut f = fixture(false)?;
    let send = |f: &Fixture, request| {
        f.chats.post_group(
            groups::Message {
                group: f.group,
                room: None,
                revision: 1,
                request,
                text: "Ship it".into(),
                audience: groups::Audience::OwnerNote,
                reply_to: None,
            },
            Path::new(""),
        )
    };
    let request = Uuid::new_v4();
    send(&f, request)?;
    // The worker thread ended without a word: the outcome is unknown.
    let ctx = f.h.ctx.clone();
    let room = &mut f.h.state_mut().room;
    room.draft = "Ship it".into();
    room.sending = Some((
        request,
        Job::start(&ctx, || -> io::Result<Sent> {
            Err(io::Error::other("lost"))
        }),
    ));
    wait(&mut f.h, |h| {
        h.state().room.sending.is_none() && h.state().room.unconfirmed.is_none()
    });
    assert!(f.h.state().room.draft.is_empty());
    assert_eq!(f.history()?.len(), 1);

    let room = &mut f.h.state_mut().room;
    room.draft = "Never arrived".into();
    room.unconfirmed = Some(Uuid::new_v4());
    room.invalidate();
    f.h.run_steps(1);
    wait(&mut f.h, |h| h.state().room.unconfirmed.is_none());
    f.h.get_by_label("The message was not posted. You can send it again.");
    assert_eq!(f.h.state().room.draft, "Never arrived");
    assert_eq!(f.history()?.len(), 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn only_the_named_bot_is_started_and_its_failure_is_shown_in_the_room() -> io::Result<()> {
    // The store looks for the agent on PATH, which a test cannot set for its own process.
    if std::env::var_os("RUCA_ROOM_TEST").is_none() {
        let bin = tempfile::tempdir()?;
        std::os::unix::fs::symlink("/usr/bin/false", bin.path().join("codex"))?;
        let name =
            "chat::room::tests::only_the_named_bot_is_started_and_its_failure_is_shown_in_the_room";
        let child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", name])
            .env("PATH", bin.path())
            .env("RUCA_ROOM_TEST", "1")
            .status()?;
        assert!(child.success());
        return Ok(());
    }
    let mut f = fixture(false)?;
    f.h.state_mut().room.worker = Some(f.h.state().cwd.clone());
    f.write("@Ivy check this");
    f.h.get_by_label("Send").click();
    wait(&mut f.h, |h| {
        h.state().room.sending.is_none() && h.state().room.draft.is_empty()
    });
    wait(&mut f.h, |h| !h.state().room.errors.is_empty());
    let history = f.history()?;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].replies.len(), 1);
    assert_eq!(history[0].replies[0].bot, f.bots[1].to_string());
    f.h.get_by_label("Failed");

    // Reply names the bot again and quotes the post it answered.
    f.h.get_by_label("Reply to Ivy").click();
    f.h.run_steps(3);
    assert_eq!(f.h.state().room.draft, "@Ivy ");
    assert_eq!(f.h.state().room.reply_to, Some(history[0].sequence));
    f.h.get_by_label("Replying to “@Ivy check this”");
    Ok(())
}

#[test]
fn a_file_is_sent_whole_or_the_draft_and_its_files_stay() -> io::Result<()> {
    let mut f = fixture(false)?;
    f.h.state_mut().replies.insert(f.group, Replies::Mentions);
    f.h.state_mut().room.worker = Some(PathBuf::new());
    let folder = tempfile::tempdir()?;
    let file = folder.path().join("plan.txt");
    fs::write(&file, "Ship on Friday")?;
    f.drop(&file);
    f.write("Read this");
    // Not until the owner has seen what would be sent.
    f.h.key_press(egui::Key::Enter);
    f.h.run_steps(3);
    assert!(f.h.state().room.sending.is_none());
    f.h.get_by_label("Review contents").click();
    wait(&mut f.h, |h| h.query_by_label("Include contents").is_some());
    let at = f.h.get_by_label("Include contents").rect().center();
    for pressed in [true, false] {
        f.h.input_mut().events.push(egui::Event::PointerMoved(at));
        f.h.input_mut().events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        });
        f.h.run_steps(1);
    }
    f.h.run_steps(3);
    // Changed since: nothing is posted and nothing is lost.
    fs::write(&file, "Ship on Monday")?;
    f.h.get_by_label("Send").click();
    wait(&mut f.h, |h| h.state().room.notice.is_some());
    f.h.get_by_label("An attached file changed. Review it again before sending.");
    assert_eq!(f.h.state().room.draft, "Read this");
    assert!(!f.h.state().room.documents.is_empty());
    assert!(f.history()?.is_empty());

    f.h.get_by_label("Review contents").click();
    wait(&mut f.h, |h| h.query_by_label("Include contents").is_some());
    f.h.get_by_label("Include contents").click_accesskit();
    f.h.run_steps(4);
    f.h.get_by_label("Send").click();
    wait(&mut f.h, |h| h.state().room.documents.is_empty());
    let history = f.history()?;
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].text,
        "Read this\n\nAttachment: plan.txt\nShip on Monday"
    );

    // A picture has nobody to go to in a note.
    let picture = folder.path().join("shot.png");
    image::RgbImage::new(40, 30).save(&picture).unwrap();
    f.drop(&picture);
    wait(&mut f.h, |h| h.state().room.pictures.ready());
    f.write("And this");
    f.h.get_by_label("Send").click();
    f.h.run_steps(3);
    f.h.get_by_label_contains("Pictures go only to the bots that answer.");
    assert!(f.h.state().room.sending.is_none());
    assert!(!f.h.state().room.pictures.is_empty());
    Ok(())
}

#[test]
fn a_paste_too_large_for_a_post_becomes_a_file() -> io::Result<()> {
    let mut f = fixture(false)?;
    f.write("See ");
    let long = "x".repeat(groups::TEXT_LIMIT);
    f.h.input_mut().events.push(egui::Event::Paste(long));
    f.h.run_steps(3);
    wait(&mut f.h, |h| h.state().room.documents.ready());
    assert_eq!(f.h.state().room.draft, "See ");
    f.h.get_by_label("Copy · Pasted text.txt · 64.0 KB");
    assert!(f.h.query_by_label("Include as text").is_none());
    Ok(())
}

#[test]
fn an_address_over_words_of_a_post_links_them() -> io::Result<()> {
    let mut f = fixture(false)?;
    f.write("docs");
    f.h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    f.h.run_steps(2);
    let url = "https://a.test/".to_owned();
    f.h.input_mut().events.push(egui::Event::Paste(url));
    f.h.run_steps(3);
    assert_eq!(f.h.state().room.draft, "[docs](https://a.test/)");
    Ok(())
}

#[test]
fn a_reference_is_refused_when_a_bot_works_in_another_folder() -> io::Result<()> {
    let (here, there) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let bot = |name: &str, folder: &tempfile::TempDir| (name.to_owned(), folder.path().to_owned());
    let same = here.path().join(".");
    reachable("@a.rs", &same, &[bot("Sage", &here)])?;
    reachable("@a.rs", &same, &[])?;
    let error = reachable("@a.rs", &same, &[bot("Sage", &here), bot("Ivy", &there)]);
    let error = error.unwrap_err().to_string();
    assert!(error.starts_with("Ivy works in another folder and cannot open @a.rs."));
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_picture_reaches_every_answering_bot_and_is_shown_in_the_room() -> io::Result<()> {
    if std::env::var_os("RUCA_ROOM_PICTURE_TEST").is_none() {
        let bin = tempfile::tempdir()?;
        std::os::unix::fs::symlink("/usr/bin/false", bin.path().join("codex"))?;
        let child = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "chat::room::tests::a_picture_reaches_every_answering_bot_and_is_shown_in_the_room",
            ])
            .env("PATH", bin.path())
            .env("RUCA_ROOM_PICTURE_TEST", "1")
            .status()?;
        assert!(child.success());
        return Ok(());
    }
    let mut f = fixture(false)?;
    f.h.state_mut().room.worker = Some(f.h.state().cwd.clone());
    let picture = f.h.state().cwd.join("shot.png");
    image::RgbImage::new(40, 30).save(&picture).unwrap();
    let ctx = f.h.ctx.clone();
    f.h.state_mut().room.pictures.pick(&ctx, [picture])?;
    wait(&mut f.h, |h| h.state().room.pictures.ready());
    // It needs no words.
    f.h.state_mut().replies.insert(f.group, Replies::All);
    f.h.run_steps(2);
    f.h.get_by_label("Send").click();
    wait(&mut f.h, |h| h.state().room.pictures.is_empty());
    let history = f.history()?;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].text, "See the attached picture.");
    assert_eq!(history[0].replies.len(), 2);
    for reply in &history[0].replies {
        let turns = f.chats.history(reply.chat.parse().unwrap(), None, 1)?;
        assert_eq!(turns[0].image_attachments.len(), 1);
    }
    f.h.get_by_label("Open image 1").click();
    wait(&mut f.h, |h| {
        h.query_by_label_contains("shot.png").is_some()
    });
    Ok(())
}

#[cfg(unix)]
#[test]
fn a_copy_of_any_file_reaches_every_answering_bot() -> io::Result<()> {
    if std::env::var_os("RUCA_ROOM_COPY_TEST").is_none() {
        let bin = tempfile::tempdir()?;
        std::os::unix::fs::symlink("/usr/bin/false", bin.path().join("codex"))?;
        let name = "chat::room::tests::a_copy_of_any_file_reaches_every_answering_bot";
        let child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", name])
            .env("PATH", bin.path())
            .env("HOME", bin.path())
            .env("RUCA_ROOM_COPY_TEST", "1")
            .status()?;
        assert!(child.success());
        return Ok(());
    }
    let mut f = fixture(true)?;
    let room = f.h.state().room.room;
    f.h.state_mut().replies.insert(f.group, Replies::Mentions);
    f.h.state_mut().room.worker = Some(f.h.state().cwd.clone());
    // One of this workspace too: a bot can work in another folder, where a reference says nothing.
    let file = f.h.state().cwd.join("report.pdf");
    fs::write(&file, b"%PDF\0")?;
    f.drop(&file);
    f.h.get_by_label("Use @reference");
    f.h.get_by_label("Attach a copy").click();
    wait(&mut f.h, |h| h.state().room.documents.ready());
    f.h.get_by_label("Copy · report.pdf · 5 B");
    f.h.get_by_label_contains("each bot that answers gets its own copy");
    let laid = f.h.state().cwd.join("profile/sessions/chat-files");
    f.h.get_by_label("Send").click();
    f.h.run_steps(3);
    f.h.get_by_label_contains("Copies of files go only to the bots that answer.");

    // It changed since it was chosen: nothing is posted, stored or lost.
    f.h.state_mut().replies.insert(f.group, Replies::All);
    fs::write(&file, b"%PDF\0 longer")?;
    f.h.run_steps(2);
    f.h.get_by_label("Send").click();
    let changed = "An attached file changed. Attach the copy again before sending.";
    wait(&mut f.h, |h| h.query_by_label(changed).is_some());
    assert!(f.history()?.is_empty() && !laid.exists());

    f.h.get_by_label("Attach a copy").click();
    wait(&mut f.h, |h| {
        h.query_by_label("Copy · report.pdf · 12 B").is_some()
    });
    f.h.get_by_label("Send").click();
    wait(&mut f.h, |h| h.state().room.documents.is_empty());
    // Without a word, the file names the thread and stands for the message.
    assert_eq!(f.chats.group_thread(f.group, room)?.title, "report.pdf");
    let history = f.history()?;
    assert_eq!((history.len(), history[0].replies.len()), (1, 2));
    assert_eq!(
        (history[0].text.as_str(), history[0].words()),
        ("report.pdf", "")
    );
    f.h.get_by_label("report.pdf · PDF, 12 B");
    for reply in &history[0].replies {
        let turn = f.chats.history(reply.chat.parse().unwrap(), None, 1)?;
        let own = ruca_sessions::chat::files::split(&turn[0].prompt).1;
        assert!(own[0].path.contains(&reply.chat));
        assert_eq!(fs::read(&own[0].path)?, b"%PDF\0 longer");
    }
    let owner = history[0].file_owner.unwrap();
    let id = history[0].files[0].id;
    f.h.get_by_label("report.pdf · PDF, 12 B").click();
    wait(&mut f.h, |h| h.query_by_label("Close preview").is_some());
    assert_eq!(f.h.state().room.pictures.open_copy(), Some((owner, id)));
    f.chats.remove_attachment(owner, id, false)?;
    f.h.state_mut().room.invalidate();
    wait(&mut f.h, |h| h.state().room.pictures.open_copy().is_none());
    assert!(f.h.query_by_label("Close preview").is_none());
    Ok(())
}

#[test]
fn find_reaches_a_match_in_an_older_post_and_in_an_answer() -> io::Result<()> {
    let mut f = fixture(false)?;
    let [sage, ivy] = f.bots;
    let folded = format!("{}needle at the end", "line\n".repeat(30));
    let first = f.post(&folded, &[])?;
    for n in 0..usize::from(PAGE) * 2 {
        f.post(&format!("Note {n}"), &[])?;
    }
    f.post(
        "Go",
        &[
            (sage, "completed", "Nothing here", None),
            (ivy, "completed", "A **Needle** here", None),
        ],
    )?;
    f.refresh();
    assert!(!f.h.state().room.posts.contains_key(&first));
    f.h.get_by_label("Find in chat").click();
    f.h.run_steps(3);
    let event = egui::Event::Text("needle".into());
    f.h.input_mut().events.push(event);
    let settled = |status: &'static str| {
        move |h: &Window| {
            h.query_by_label(status).is_some() && h.state().room.find.destination().is_none()
        }
    };
    wait(&mut f.h, settled("2/2"));
    f.h.key_press(egui::Key::Enter);
    let once = settled("1/2");
    wait(&mut f.h, |h| {
        let there = shown(h, "needle at the end").len();
        assert!(there < 2, "a post is there twice while it is measured");
        once(h)
    });
    assert!(f.h.state().room.posts.contains_key(&first));
    let view = f.h.ctx.screen_rect();
    let post = shown(&f.h, "needle at the end");
    assert!(view.contains(post[0].center_bottom()), "{post:?}");

    // An answer under way is searched and shown whole, however long, and the place is kept.
    let long = format!("{}needle", "word ".repeat(1200));
    let live = f.post("Again", &[(sage, "running", &long, None)])?;
    f.refresh();
    wait(&mut f.h, settled("1/3"));
    assert_eq!(f.h.state().room.posts[&live].replies[0].answer, long);
    f.db.execute(
        "UPDATE turns SET answer=answer||' and needle' WHERE state='running'",
        [],
    )
    .map_err(other)?;
    f.refresh();
    wait(&mut f.h, settled("1/4"));
    f.h.key_press(egui::Key::Escape);
    f.h.run_steps(3);
    assert!(!f.h.state().room.find.open);
    f.h.get_by_label("Show more");
    Ok(())
}

#[test]
fn an_answer_s_link_is_read_for_its_card_only_while_link_previews_are_on() -> io::Result<()> {
    use crate::chat::github_links::tests::{answer, hover, install};
    use std::sync::atomic::{AtomicUsize, Ordering};
    static READS: AtomicUsize = AtomicUsize::new(0);
    let mut f = fixture(false)?;
    install(&f.h.ctx, |cwd, link| {
        READS.fetch_add(1, Ordering::SeqCst);
        answer(cwd, link)
    });
    let said = "See [the fix](https://github.com/acme/app/pull/12).";
    f.post("Fix it", &[(f.bots[0], "completed", said, None)])?;
    f.h.state_mut().behavior.link_previews = false;
    f.refresh();
    hover(&mut f.h, "the fix");
    assert_eq!(READS.load(Ordering::SeqCst), 0);
    f.h.state_mut().behavior.link_previews = true;
    hover(&mut f.h, "the fix");
    wait(&mut f.h, |h| h.query_by_label("Fix the build").is_some());
    assert_eq!(READS.load(Ordering::SeqCst), 1);
    Ok(())
}

#[test]
fn a_room_s_messages_are_walked_with_the_keyboard() -> io::Result<()> {
    use egui::{Key, Modifiers};
    use egui_kittest::kittest::NodeT;
    let mut f = fixture(false)?;
    let sage = f.bots[0];
    f.post("First", &[(sage, "completed", "Looks good", None)])?;
    f.post("Second", &[(sage, "completed", "Still good", None)])?;
    f.refresh();
    f.write("a");
    let press = |f: &mut Fixture, modifiers, key| {
        f.h.key_press_modifiers(modifiers, key);
        f.h.run_steps(5);
        let node = f.h.root().children_recursive().find(|n| n.is_focused());
        node.and_then(|n| n.accesskit_node().label())
            .unwrap_or_default()
    };
    assert_eq!(
        press(&mut f, Modifiers::SHIFT, Key::Tab),
        "Sage: Still good"
    );
    let post = press(&mut f, Modifiers::NONE, Key::ArrowUp);
    assert!(
        post.starts_with("You, ") && post.ends_with(": Second"),
        "{post}"
    );
    let answer = press(&mut f, Modifiers::NONE, Key::ArrowUp);
    assert_eq!(answer, "Sage: Looks good");
    assert_eq!(press(&mut f, Modifiers::NONE, Key::Tab), "Reply to Sage");
    press(&mut f, Modifiers::NONE, Key::Enter);
    assert_eq!(f.h.state().room.draft(), "@Sage a");
    assert_eq!(f.h.ctx.memory(|m| m.focused()), f.h.state().room.input);

    // From the end of a long one the view goes along, and comes back to follow new answers.
    let long = "More\n\n".repeat(60);
    f.post(
        "Long",
        &[(sage, "completed", &format!("{long}The end"), None)],
    )?;
    f.refresh();
    f.h.run_steps(4);
    let seen = |f: &Fixture, text| crate::chat::walk::tests::painted(&f.h, text).is_some();
    assert!(seen(&f, "The end") && !seen(&f, "Looks good"));
    // Cancel reply stands before the field.
    let found = (0..5).any(|_| press(&mut f, Modifiers::SHIFT, Key::Tab).starts_with("Sage: "));
    assert!(found);
    let first = press(&mut f, Modifiers::NONE, Key::Home);
    assert!(first.ends_with(": First"), "{first}");
    assert!(seen(&f, "Looks good") && !seen(&f, "The end"));
    press(&mut f, Modifiers::NONE, Key::End);
    f.post(
        "Third",
        &[(sage, "completed", &format!("{long}Over"), None)],
    )?;
    f.refresh();
    f.h.run_steps(4);
    assert!(f.h.state().room.at_end);
    Ok(())
}

#[test]
fn selected_text_of_a_room_is_quoted_behind_what_is_written() -> io::Result<()> {
    use crate::chat::selection::tests::{add, select};
    let mut f = fixture(false)?;
    let sage = f.bots[0];
    f.post(
        "Which way?",
        &[(sage, "completed", "Ask\u{200B} @Ivy first", None)],
    )?;
    f.h.state_mut().room.invalidate();
    wait(&mut f.h, |h| !shown(h, "first").is_empty());
    f.h.state_mut().room.draft = "Hm.".into();
    select(&mut f.h, "Which", "first");
    add(&mut f.h);
    let draft = f.h.state().room.draft().to_owned();
    assert!(draft.starts_with("Hm.\n\n> Which way?\n"), "{draft}");
    assert!(draft.ends_with("> Ask @Ivy first\n\n"), "{draft}");
    assert!(toast::said(&f.h.ctx)[0].starts_with("1 hidden character removed"));
    // It stands in the box, and names nobody for an answer.
    assert!(f.h.state().room.sending.is_none());
    f.h.input_mut().events.push(egui::Event::Text("So?".into()));
    f.h.run_steps(2);
    assert_eq!(f.h.state().room.draft(), format!("{draft}So?"));
    // With the quote first, an answer to a bot still goes to that bot only.
    f.h.state_mut().room.draft = "> Ask @Ivy first\n\n".into();
    f.h.get_by_label("Reply to Sage").click();
    f.h.run_steps(3);
    assert_eq!(f.h.state().room.draft(), "@Sage \n> Ask @Ivy first\n\n");
    f.h.get_by_label("Replies: Sage");
    Ok(())
}

#[test]
fn a_room_waits_for_selected_text_and_goes_on_from_the_end() -> io::Result<()> {
    use crate::chat::selection::tests::select;
    let mut f = fixture(false)?;
    let sage = f.bots[0];
    let long = "More\n\n".repeat(60);
    f.post(
        "Long",
        &[(sage, "completed", &format!("{long}The end"), None)],
    )?;
    f.refresh();
    f.h.run_steps(4);
    select(&mut f.h, "The end", "The end");
    f.post("Next", &[(sage, "completed", &format!("{long}Over"), None)])?;
    f.refresh();
    f.h.run_steps(4);
    let seen = |f: &Fixture, text| crate::chat::walk::tests::painted(&f.h, text).is_some();
    assert!(seen(&f, "The end") && !seen(&f, "Over") && !f.h.state().room.at_end);
    f.h.key_press(egui::Key::Escape);
    f.h.run_steps(5);
    assert!(seen(&f, "Over") && f.h.state().room.at_end);
    Ok(())
}

#[test]
fn a_member_s_answer_that_ends_in_view_is_said() -> io::Result<()> {
    let mut f = fixture(false)?;
    let [sage, ivy] = f.bots;
    f.post("Old", &[(sage, "completed", "Long ago", None)])?;
    f.post(
        "New",
        &[(sage, "running", "", None), (ivy, "running", "", None)],
    )?;
    f.refresh();
    let said = |f: &mut Fixture, count: usize| {
        let limit = Instant::now() + Duration::from_secs(60);
        let mut said = vec![];
        while said.len() < count {
            assert!(Instant::now() < limit, "{said:?}");
            said.extend(heard(&mut f.h, 1));
            std::thread::sleep(Duration::from_millis(5));
        }
        said.extend(heard(&mut f.h, 8));
        said
    };
    assert_eq!(said(&mut f, 0), [""; 0]);
    let end = |f: &Fixture, bot: Uuid, state: &str, error: Option<&str>| {
        let sql = "UPDATE turns SET state=?,error=? WHERE state='running' AND chat IN \
                   (SELECT chat FROM bot_group_chats WHERE bot=?)";
        let changed = f.db.execute(sql, params![state, error, bot.to_string()]);
        assert_eq!(changed.unwrap(), 1);
    };
    end(&f, sage, "completed", None);
    assert_eq!(said(&mut f, 1), ["Sage finished"]);
    end(&f, ivy, "failed", Some("No such model"));
    assert_eq!(said(&mut f, 1), ["Ivy failed: No such model"]);
    Ok(())
}

#[test]
fn a_message_of_a_room_comes_back_and_is_posted_once() -> io::Result<()> {
    use crate::chat::drafts::tests::flushed;
    let mut f = fixture(false)?;
    let ctx = f.h.ctx.clone();
    let profile = f._root.path().join("profile");
    f.h.state_mut().saves.sync(&ctx, &profile, &mut true);
    f.h.state_mut().replies.insert(f.group, Replies::Mentions);
    f.h.state_mut().room.worker = Some(PathBuf::new());
    f.h.run_steps(2);
    let kept = |f: &mut Fixture| {
        f.h.run_steps(1);
        flushed(&f.h.state().saves);
        f.h.run_steps(2);
    };
    // As another window has it, or this one after a crash.
    let again = |f: &mut Fixture| {
        let room = f.h.state().room.room;
        f.h.state_mut().room = Room::new(f.group, room);
        f.h.state_mut().room.worker = Some(PathBuf::new());
        // Only then it asks for its draft.
        wait(&mut f.h, |h| h.state().room.observed.is_some());
        kept(f);
        f.h.state().room.draft.clone()
    };
    kept(&mut f);
    f.write("Plan the release");
    kept(&mut f);
    assert!(!f.h.state().room.loses_words());
    assert_eq!(again(&mut f), "Plan the release");

    // It is posted, and Ruca ends before the draft is gone.
    let request = f.h.state_mut().room.request();
    f.chats.post_group(
        groups::Message {
            group: f.group,
            room: None,
            revision: f.chats.group(f.group)?.revision,
            request,
            text: "Plan the release".into(),
            audience: groups::Audience::OwnerNote,
            reply_to: None,
        },
        Path::new(""),
    )?;
    assert_eq!(again(&mut f), "");

    f.write("And the notes");
    f.h.key_press(egui::Key::Enter);
    wait(&mut f.h, |h| {
        h.state().room.draft.is_empty() && h.state().room.sending.is_none()
    });
    assert_eq!(f.history()?.len(), 2);
    assert_eq!(again(&mut f), "");
    Ok(())
}

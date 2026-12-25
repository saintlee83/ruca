use super::*;
use crate::chat::{Chat, Provider, Quote, Store, Workspace, split_mentions};
use eframe::egui;
use egui_kittest::{Harness, kittest::Queryable};
use std::{
    io,
    time::{Duration, Instant},
};

type Window = Harness<'static, Chat>;

struct Fixture {
    h: Window,
    sessions: Store,
    id: Uuid,
    db: rusqlite::Connection,
    _root: tempfile::TempDir,
}

/// A chat beside `peers`, in a repository with one file.
fn fixture(peers: impl FnOnce(Uuid, Uuid) -> Vec<Peer>) -> io::Result<Fixture> {
    let root = tempfile::tempdir()?;
    let work = root.path().join("work");
    std::fs::create_dir(&work)?;
    std::fs::write(work.join("fix.md"), "")?;
    let git = std::process::Command::new("git")
        .arg("-C")
        .arg(&work)
        .args(["init", "-q"])
        .status()?;
    assert!(git.success());
    let profile = root.path().join("profile");
    let sessions = Store::at(&profile)?;
    let id = sessions.chats()?.create(&work, Provider::Claude)?;
    let other = sessions.chats()?.create(&work, Provider::Codex)?;
    let mut chat = Chat::of(id);
    chat.providers = Some(vec![Provider::Claude]);
    chat.focus_composer = true;
    let (store, peers) = (sessions.clone(), peers(id, other));
    let mut h = Harness::builder()
        .with_size(egui::vec2(900., 820.))
        .build_ui_state(
            move |ui, chat: &mut Chat| {
                let workspace = Workspace {
                    active: true,
                    cwd: &work,
                    files: None,
                    pictures: None,
                    peers: &peers,
                    drafts: None,
                    changed_files: true,
                    behavior: Default::default(),
                };
                let (mut width, mut look) = ("comfortable".to_owned(), Default::default());
                chat.show_styled(ui, &store, workspace, &mut width, &mut look, None);
            },
            chat,
        );
    crate::configure_style(&h.ctx);
    h.run_steps(4);
    Ok(Fixture {
        h,
        sessions,
        id,
        db: rusqlite::Connection::open(profile.join("sessions/chats.sqlite3")).unwrap(),
        _root: root,
    })
}

fn chat(id: Uuid, title: &str) -> Peer {
    Peer::new(Target::Chat(id), title, "codex", "Working")
}

fn terminal(title: &str) -> Peer {
    Peer::new(
        Target::Terminal(Uuid::new_v4()),
        title,
        "claude",
        "Needs attention",
    )
}

fn write(h: &mut Window, prompt: &str) {
    h.state_mut().prompt = prompt.to_owned();
    h.run_steps(3);
}

fn wait(h: &mut Window, ready: impl Fn(&Window) -> bool) {
    let until = Instant::now() + Duration::from_secs(90);
    while !ready(h) {
        assert!(Instant::now() < until, "timed out");
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn agents_and_other_chats_stand_below_the_files_and_are_filtered() -> io::Result<()> {
    let mut f = fixture(|own, other| {
        vec![
            terminal("Fix the build"),
            terminal(""),
            chat(own, "Fix this chat"),
            chat(other, "Fix the parser"),
        ]
    })?;
    write(&mut f.h, "See @fix");
    wait(&mut f.h, |h| h.query_by_label("fix.md").is_some());
    let top = |label: &str| f.h.get_by_label(label).rect().top();
    let agent = top("Agent · Fix the build · Needs attention");
    assert!(top("fix.md") < agent);
    assert!(agent < top("Chat · Fix the parser · Working"));
    // The chat itself is not another one.
    assert!(f.h.query_by_label_contains("Fix this chat").is_none());
    assert!(f.h.query_by_label_contains("claude").is_none());

    // An agent is also found by what it is, and one without a title is called that.
    write(&mut f.h, "See @claude");
    f.h.get_by_label("Agent · claude · Needs attention");
    f.h.get_by_label("Agent · Fix the build · Needs attention");
    assert!(f.h.query_by_label_contains("Fix the parser").is_none());
    write(&mut f.h, "/claude");
    assert!(f.h.query_by_label_contains("Agent ·").is_none());
    Ok(())
}

#[test]
fn the_agent_gets_the_command_and_the_user_sees_the_name() -> io::Result<()> {
    let mut f = fixture(|_, other| vec![chat(other, "Fix the parser")])?;
    write(&mut f.h, "Do as @pars");
    f.h.get_by_label("Chat · Fix the parser · Working").click();
    f.h.run_steps(3);
    let body = "Do as @\"Fix the parser\" ";
    assert_eq!(f.h.state().composer(), body);

    f.h.state_mut().enqueue(&f.sessions, None)?;
    assert_eq!(f.h.state().composer(), "");
    let chats = f.sessions.chats()?;
    let queued = chats.queue_list(f.id)?.pop().unwrap();
    let (said, mentions) = split_mentions(&queued.prompt);
    assert_eq!((said, mentions.len()), (body, 1));
    let Target::Chat(other) = mentions[0].target else {
        panic!("{mentions:?}")
    };
    let command = format!("`ruca-session chat history {other} --limit 5`");
    assert!(queued.prompt.contains(&command), "{}", queued.prompt);
    // Before another frame can start the queue.
    chats.queue_edit(f.id, queued.id, queued.revision, None)?;

    f.db.execute(
        "INSERT INTO turns(chat,session,prompt,answer,state,created,finished)
         VALUES(?,?,?,'Done','completed',1,2)",
        rusqlite::params![f.id.to_string(), Uuid::new_v4().to_string(), queued.prompt],
    )
    .unwrap();
    f.h.state_mut().updated = None;
    f.h.run_steps(4);
    f.h.get_by_label(body);
    assert!(f.h.query_by_label_contains("ruca-session").is_none());
    let quote = Quote::from_message(&queued.prompt, None).unwrap();
    assert_eq!(quote.excerpt(), body.trim());
    // Neither does the chat's name have it.
    let named = chats.list()?.into_iter().find(|chat| chat.id == f.id);
    assert_eq!(named.unwrap().title.as_deref(), Some(body.trim()));
    Ok(())
}

#[test]
fn a_mention_of_something_gone_keeps_the_draft_and_sends_nothing() -> io::Result<()> {
    let mut f = fixture(|_, _| vec![terminal("Fix the build")])?;
    write(&mut f.h, "Ask @build");
    f.h.get_by_label("Agent · Fix the build · Needs attention")
        .click();
    f.h.run_steps(3);
    let draft = f.h.state().composer().to_owned();
    let refused = "Nothing was sent: @\"Fix the build\" is a terminal that has ended. Take it out of your message.";
    let error = f.h.state_mut().enqueue(&f.sessions, None).unwrap_err();
    assert_eq!(error.to_string(), refused);

    // The same when it would start a turn. No agent may start should this fail.
    f.db.execute("UPDATE chats SET provider='later'", [])
        .unwrap();
    f.h.state_mut().updated = Some(Instant::now() + Duration::from_secs(3600));
    f.h.key_press(egui::Key::Enter);
    wait(&mut f.h, |h| h.state().error.is_some());
    assert_eq!(f.h.state().error.as_deref(), Some(refused));
    assert_eq!(f.h.state().composer(), draft);
    let chats = f.sessions.chats()?;
    assert!(chats.queue_list(f.id)?.is_empty());
    assert!(chats.history(f.id, None, 1)?.is_empty());
    Ok(())
}

#[test]
fn a_name_stands_for_one_thing_in_one_draft() {
    let (here, there) = (Some(Uuid::new_v4()), None);
    let (one, two) = (terminal("Build \"it\""), terminal("Build it"));
    let mut mentions = Mentions::default();
    let mut pick = |chat, draft: &str, peer| mentions.pick(chat, draft, peer).unwrap();
    assert_eq!(pick(here, "", &one), "@\"Build it\"");
    let draft = "@\"Build it\" ";
    assert_eq!(pick(here, draft, &one), "@\"Build it\"");
    assert_eq!(pick(here, draft, &two), "@\"Build it (2)\"");
    assert_eq!(pick(there, "", &two), "@\"Build it\"");
    let both = "@\"Build it\" @\"Build it (2)\"";
    let targets = |found: Vec<Mention>| found.iter().map(|m| m.target).collect::<Vec<_>>();
    assert_eq!(
        targets(mentions.named(here, both)),
        [one.target, two.target]
    );
    assert_eq!(targets(mentions.named(here, draft)), [one.target]);
    assert_eq!(targets(mentions.named(there, both)), [two.target]);
    // One taken out of the draft gives its name back.
    assert_eq!(mentions.pick(here, "", &two).unwrap(), "@\"Build it\"");
    assert_eq!(targets(mentions.named(here, both)), [two.target]);
    mentions.keep(here, "");
    assert!(mentions.named(here, both).is_empty());
}

#[test]
fn the_command_s_path_is_quoted_where_a_shell_needs_it() {
    let plain = "/opt/ruca/bin/ruca-session";
    assert_eq!(quoted(Path::new(plain)).as_deref(), Some(plain));
    let spaced = "/Applications/My Ruca.app/ruca-session";
    let expected = format!("\"{spaced}\"");
    assert_eq!(quoted(Path::new(spaced)), Some(expected));
    assert_eq!(quoted(Path::new("/a $(b)/ruca-session")), None);
}

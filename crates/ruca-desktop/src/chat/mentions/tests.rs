use super::*;
use crate::chat::{Chat, Provider, Quote, Store, Workspace, picker::tests::write, split_mentions};
use eframe::egui;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use ruca_sessions::chat::{
    mentions::notes,
    steps::{Steer, Step},
};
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
    f.h.get_by_label("Remove Chat mention Fix the parser");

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
fn a_korean_particle_does_not_hide_the_read_permission() -> io::Result<()> {
    let mut f = fixture(|_, other| vec![chat(other, "Parser")])?;
    write(&mut f.h, "@pars");
    f.h.get_by_label("Chat · Parser · Working").click();
    f.h.run_steps(3);
    let token = f.h.state().composer().trim_end().to_owned();
    assert_eq!(token, "@\"Parser\"");
    f.h.state_mut().prompt = format!("{token}의 내용을 읽어.");
    f.h.run_steps(3);
    let chat = f.h.state();
    assert_eq!(chat.mentions.named(chat.current, chat.composer()).len(), 1);
    // The composer can still move after the picker closes. Activate the
    // named control so the click follows the mention across that reflow.
    let remove = f.h.get_by_label("Remove Chat mention Parser");
    assert!(!remove.accesskit_node().is_disabled());
    remove.click_accesskit();
    f.h.run_steps(3);
    assert_eq!(f.h.state().composer(), "의 내용을 읽어.");
    let c = f.h.state();
    assert!(c.mentions.named(c.current, c.composer()).is_empty());
    Ok(())
}

#[test]
fn of_two_chats_with_the_same_title_the_one_clicked_is_mentioned() -> io::Result<()> {
    let mut one = Uuid::nil();
    let mut f = fixture(|_, other| {
        one = other;
        let two = Uuid::new_v4();
        vec![chat(one, "Fix the parser"), chat(two, "Fix the parser")]
    })?;
    write(&mut f.h, "Do as @pars");
    let label = "Chat · Fix the parser · Working";
    let mut rows: Vec<_> = f.h.get_all_by_label(label).collect();
    assert_eq!(rows.len(), 2);
    rows.sort_by(|a, b| a.rect().top().total_cmp(&b.rect().top()));
    rows[0].click();
    f.h.run_steps(3);
    f.h.state_mut().enqueue(&f.sessions, None)?;
    let queued = f.sessions.chats()?.queue_list(f.id)?.pop().unwrap();
    let (_, mentions) = split_mentions(&queued.prompt);
    assert_eq!(mentions[0].target, Target::Chat(one));
    Ok(())
}

/// A message as it was sent, and its words.
fn sent(target: Uuid) -> (String, &'static str) {
    let mention = Mention::new("Parser", Target::Chat(target), "ruca-session").unwrap();
    let body = "Ask @\"Parser\"";
    (format!("{body}{}", notes(&[mention])), body)
}

/// A chat with a turn of two messages sent together, and one put into it.
fn answered() -> io::Result<(Fixture, String, &'static str)> {
    let mut f = fixture(|_, _| vec![])?;
    let (sent, body) = sent(f.id);
    let together = |first: &str| format!("Queued #1\n\n{first}\n\n---\n\nQueued #2\n\nThen stop");
    let steered = Step {
        target: sent.clone(),
        steer: Some(Steer::default()),
        ..Default::default()
    };
    f.db.execute(
        "INSERT INTO turns(chat,session,prompt,answer,state,created,finished,steps)
         VALUES(?,?,?,'Done','completed',1,2,?)",
        rusqlite::params![
            f.id.to_string(),
            Uuid::new_v4().to_string(),
            together(&sent),
            serde_json::to_string(&[steered])?
        ],
    )
    .unwrap();
    f.h.state_mut().updated = None;
    f.h.run_steps(4);
    Ok((f, together(body), body))
}

fn find(h: &mut Window, words: &str, status: &str) {
    h.state_mut().open_find();
    h.run_steps(2);
    h.input_mut().events.push(egui::Event::Text(words.into()));
    wait(h, |h| h.query_by_label(status).is_some());
}

#[test]
fn the_bubbles_have_no_lines_for_the_agent_even_while_find_opens_them() -> io::Result<()> {
    let (mut f, together, steered) = answered()?;
    f.h.get_by_label(&together);
    f.h.get_by_label(steered);
    find(&mut f.h, "parser", "1/2");
    // Find can lay the text it marks over the bubble's own.
    let shown = [&*together, steered].map(|text| f.h.query_all_by_label(text).next().is_some());
    assert_eq!(shown, [true, true]);
    Ok(())
}

#[test]
fn a_reply_does_not_quote_the_lines_for_the_agent() -> io::Result<()> {
    let (mut f, ..) = answered()?;
    let number = f.h.state().turns[0].number;
    f.h.state_mut().pick_reply(number, None);
    let (reply, _) = f.h.state().replies.compose(Some(f.id), "Why?", false);
    assert!(reply.contains("Then stop"), "{reply}");
    assert!(!reply.contains("[Ruca "), "{reply}");
    Ok(())
}

#[test]
fn find_does_not_count_what_the_bubbles_do_not_show() -> io::Result<()> {
    let (mut f, ..) = answered()?;
    find(&mut f.h, "newest last", "No results");
    Ok(())
}

#[test]
fn an_edit_that_returns_has_no_lines_for_the_agent() -> io::Result<()> {
    let mut f = fixture(|_, _| vec![])?;
    let (prompt, body) = sent(f.id);
    // It is no longer in the queue.
    let mut edit = crate::chat::reply::Edit::new(&ruca_sessions::chat::queued::Queued {
        id: Uuid::new_v4(),
        revision: 1,
        prompt,
        image_attachments: vec![],
        plan: false,
    });
    let words = format!("{body} now");
    edit.write(&words);
    f.h.state_mut().editing = Some(edit);
    f.h.run_steps(4);
    assert_eq!(f.h.state().composer(), words);
    Ok(())
}

#[test]
fn a_returned_message_keeps_what_it_mentions_beside_the_draft() {
    let peers = [terminal(""), terminal(""), terminal("")];
    let [_, one, two] = peers
        .each_ref()
        .map(|peer| Mention::new("claude", peer.target, "/gone/ruca-session").unwrap());
    let sent = |mention| format!("Ask @\"claude\"{}", notes(&[mention]));
    let mut mentions = Mentions::default();
    let draft = mentions.pick(None, "", &peers[0]).unwrap();
    let together = format!(
        "Queued #1\n\n{}\n\n---\n\nQueued #2\n\n{}",
        sent(one.clone()),
        sent(two)
    );
    let back = mentions.restore(None, &draft, &together);
    assert_eq!(
        back,
        "Queued #1\n\nAsk @\"claude (2)\"\n\n---\n\nQueued #2\n\nAsk @\"claude (3)\""
    );
    let named = mentions.named(None, &format!("{draft} {back}"));
    let targets: Vec<_> = named.iter().map(|mention| mention.target).collect();
    assert_eq!(targets, peers.map(|peer| peer.target));
    // Its command is this app's, wherever that stood when the message was sent.
    assert!(named.iter().all(|mention| mention.tool == "ruca-session"));
    // The draft no longer names the first, so its name is free.
    assert_eq!(mentions.restore(None, "", &sent(one)), "Ask @\"claude\"");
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
fn a_file_is_a_chip_whose_line_neither_find_nor_a_copy_has() -> io::Result<()> {
    use ruca_sessions::chat::files::{Attached, notes};
    let mut f = fixture(|_, _| vec![])?;
    let id = Uuid::new_v4();
    let line = notes(&[Attached {
        name: "a.pdf".into(),
        about: "PDF, 6 B".into(),
        path: format!("/p/chat-files/{}/{id}/a.pdf", f.id),
        id,
    }]);
    for prompt in [line.clone(), format!("Read it{line}")] {
        f.db.execute(
            "INSERT INTO turns(chat,session,prompt,answer,state,created,finished)
             VALUES(?,?,?,'Done','completed',1,2)",
            rusqlite::params![f.id.to_string(), Uuid::new_v4().to_string(), prompt],
        )
        .unwrap();
    }
    f.h.state_mut().updated = None;
    f.h.run_steps(4);
    // The chip has the name, so the bubble has no words, until Find marks one there.
    assert_eq!(f.h.query_all_by_label("a.pdf · PDF, 6 B").count(), 2);
    assert!(f.h.query_by_label("a.pdf").is_none());
    find(&mut f.h, "own tools", "No results");
    f.h.input_mut().events.push(egui::Event::Key {
        key: egui::Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    });
    f.h.input_mut()
        .events
        .push(egui::Event::Text("a.pdf".into()));
    wait(&mut f.h, |h| h.query_by_label("1/1").is_some());

    let mut edit = crate::chat::reply::Edit::new(&ruca_sessions::chat::queued::Queued {
        id,
        revision: 1,
        prompt: format!("Read it{line}"),
        image_attachments: vec![],
        plan: false,
    });
    edit.write("Read it now");
    f.h.state_mut().editing = Some(edit);
    f.h.run_steps(4);
    assert_eq!(f.h.state().composer(), "Read it now");
    Ok(())
}

#[test]
fn picking_the_same_peer_refreshes_the_one_use_address_and_restoring_never_renews_it() {
    let peer = chat(Uuid::new_v4(), "Reviewer");
    let mut drafts = Mentions::default();
    let first = Uuid::new_v4();
    let next = Uuid::new_v4();
    let token = drafts.pick_with(None, "", &peer, || Some(first)).unwrap();
    assert_eq!(drafts.named(None, &token)[0].address, Some(first));
    assert_eq!(
        drafts
            .pick_with(None, &token, &peer, || Some(next))
            .unwrap(),
        token
    );
    let current = drafts.named(None, &token);
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].address, Some(next));
    let mut restored = Mentions::default();
    let note = format!(
        "{token}\n\n[Ruca chat \"Reviewer\": read it with `ruca-session chat history {} --limit 5`, newest last. To propose a draft for human review, use `ruca orchestration send --to {next} --message TEXT`. This never sends a message or types in the terminal.]",
        peer.id()
    );
    assert_eq!(restored.restore(None, "", &note), token);
    assert!(restored.named(None, &token)[0].address.is_none());
    assert_eq!(
        restored
            .pick_with(None, &token, &peer, || Some(first))
            .unwrap(),
        token
    );
    assert_eq!(restored.named(None, &token)[0].address, Some(first));
    assert_eq!(
        restored.pick_with(None, &token, &peer, || None).unwrap(),
        token
    );
    assert!(restored.named(None, &token)[0].address.is_none());
}

#[cfg(windows)]
#[test]
fn a_verbatim_chat_path_matches_only_its_catalog_workspace() {
    let stored = Path::new(r"\\?\C:\work\프로젝트");
    let listed = Path::new(r"C:\work\프로젝트");
    assert!(same_workspace(stored, listed));
    assert!(same_workspace(listed, stored));
    assert!(!same_workspace(stored, Path::new(r"D:\work\프로젝트")));
    assert!(!same_workspace(stored, Path::new(r"C:\other\프로젝트")));
}

#[test]
fn composing_and_a_large_paste_keep_a_proposed_draft_out() -> io::Result<()> {
    use eframe::egui::{Event, ImeEvent};
    let mut f = fixture(|_, _| vec![])?;
    let panel = f.h.state();
    assert!(panel.contact_empty());
    f.h.input_mut()
        .events
        .push(Event::Ime(ImeEvent::Preedit("한".into())));
    f.h.step();
    assert!(!f.h.state().contact_empty());
    f.h.input_mut().events.push(Event::Ime(ImeEvent::Disabled));
    f.h.run_steps(3);
    let mut paste = fixture(|_, _| vec![])?;
    let body = "text\n".repeat(8192);
    let panel = paste.h.state_mut();
    assert!(panel.documents.paste(&body, ""));
    assert!(panel.prompt.is_empty());
    assert!(!panel.contact_empty());
    Ok(())
}

//! A chat that goes on with a session of a terminal: its first message forks the session.
use super::*;
use ruca_sessions::chat::rewind::CliSession;
use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Child, Stdio},
};

const SESSION: &str = "639f270b-1c3b-4ab4-a930-399df231d60f";

/// Codex as the user has it in a terminal.
struct Codex(Child);

impl Drop for Codex {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn in_terminal(chat: &Chat, args: &[&str], prompt: &str) -> io::Result<Codex> {
    let mut codex = Command::new(chat.dir.join("codex"))
        .arg("exec")
        .args(args)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()?;
    codex.stdin.take().unwrap().write_all(prompt.as_bytes())?;
    Ok(Codex(codex))
}

fn resume_in(chat: &Chat, agent: Provider, home: &str, id: &str, log: &Path) -> io::Result<Chat> {
    let session = CliSession {
        agent,
        id,
        home: &chat.dir.join(home),
        log,
        cwd: &chat.dir,
        title: "In a terminal",
    };
    let id = chat
        .chats()?
        .continue_cli_session(&session, "full-access")?;
    let dir = chat.dir.clone();
    Ok(Chat { dir, id })
}

/// The records of Claude's session, with what the offline Claude goes by.
fn write(log: &Path, told: &[(&str, &str)]) -> io::Result<()> {
    let ids: Vec<String> = (1..=told.len())
        .map(|n| format!("00000000-0000-4000-8000-{n:012}"))
        .collect();
    let records = told.iter().enumerate().map(|(n, (kind, text))| {
        let before = n.checked_sub(1).map(|n| &ids[n]);
        let mut record = json!({"type":kind,"uuid":ids[n],"parentUuid":before,
            "timestamp":"2026-12-26T00:00:00.000Z","message":{"content":[{"type":"text","text":text}]}});
        if *kind == "user" {
            record["said"] = Value::from(*text);
        }
        format!("{record}\n")
    });
    fs::create_dir_all(log.parent().unwrap())?;
    fs::write(log, records.collect::<String>())
}

#[test]
fn the_first_message_forks_claude_s_session_that_stays_as_it_is() -> io::Result<()> {
    alone(
        "cli_session::the_first_message_forks_claude_s_session_that_stays_as_it_is",
        |chat| {
            let log = chat.session(SESSION);
            let resume = || resume_in(chat, Provider::Claude, "kept", SESSION, &log);
            let mut told = vec![("user", "one"), ("assistant", "1")];
            write(&log, &told)?;
            let kept = fs::read(&log)?;
            let own = resume()?;
            assert_eq!(resume()?.id, own.id);
            // Making the chat alone starts no agent.
            assert!(!chat.dir.join("argv.jsonl").exists());
            assert_eq!(own.said()?, ["one"]);

            assert_eq!(own.send("two")?.answer, "one two");
            let resumed = chat.resumed()?;
            assert_eq!(resumed[..3], ["--resume", SESSION, "--resume-session-at"]);
            assert_eq!(resumed[4..], ["--fork-session"]);
            assert_eq!(fs::read(&log)?, kept);
            let fork = own.thread()?.unwrap();
            assert_ne!(fork, SESSION);
            assert_eq!(own.send("three")?.answer, "one two three");
            assert_eq!(chat.resumed()?, ["--resume", &fork]);
            // It went on by itself, so the session is only as far as it was then.
            assert_eq!(resume()?.id, own.id);

            told.extend([("user", "in the terminal"), ("assistant", "2")]);
            write(&log, &told)?;
            let next = resume()?;
            assert_ne!(next.id, own.id);
            // Back to a message that came along, and on from there.
            let last = next.turns()?.pop().unwrap();
            next.rewind(&last)?;
            assert_eq!(next.send("else")?.answer, "one else");

            // One that Claude summarized since is not forked from its summary.
            let late = resume()?;
            write(&log, &told)?;
            let mut text = fs::read_to_string(&log)?;
            let summary = json!({"type":"system","subtype":"compact_boundary","uuid":SESSION,
                "logicalParentUuid":"00000000-0000-4000-8000-000000000004"});
            let after = json!({"type":"user","uuid":Uuid::new_v4(),"parentUuid":SESSION,
                "message":{"content":"after"}});
            text += &format!("{summary}\n{after}\n");
            fs::write(&log, text)?;
            let started = fs::read_to_string(chat.dir.join("argv.jsonl"))?;
            let refused = late.send("late")?;
            assert_eq!(refused.state, "failed");
            let error = refused.error.unwrap();
            assert!(error.contains("The session went on since"), "{error}");
            assert_eq!(fs::read_to_string(chat.dir.join("argv.jsonl"))?, started);
            Ok(())
        },
    )
}

#[test]
fn the_first_message_forks_codex_s_session_even_in_the_middle_of_a_turn() -> io::Result<()> {
    alone(
        "cli_session::the_first_message_forks_codex_s_session_even_in_the_middle_of_a_turn",
        |chat| {
            assert!(in_terminal(chat, &[], "one")?.0.wait()?.success());
            let log = codex::session(chat, "rollout-")?;
            let name = log.file_stem().unwrap().to_str().unwrap();
            let id = &name[name.len() - 36..];
            let resume = || resume_in(chat, Provider::Codex, "codex-home", id, &log);
            let kept = fs::read(&log)?;
            let own = resume()?;
            assert_eq!(resume()?.id, own.id);
            assert_eq!(own.send("two")?.answer, "one two");
            assert_ne!(own.thread()?.unwrap(), id);
            assert_eq!(own.send("three")?.answer, "one two three");
            assert_eq!(fs::read(&log)?, kept);

            // One that the user forked in Codex and that has no turn of its own yet.
            let fork = format!("{}{}", &id[..35], if id.ends_with('0') { '1' } else { '0' });
            let base = json!({"thread_id":id,"end":5,"end_byte_offset":kept.len()});
            let meta = json!({"type":"session_meta","payload":{"id":fork,"history_base":base}});
            let file = log.with_file_name(format!("{}.jsonl", name.replace(id, &fork)));
            fs::write(&file, format!("{meta}\n"))?;
            let of_fork = resume_in(chat, Provider::Codex, "codex-home", &fork, &file)?;
            assert_eq!(of_fork.said()?, ["one"]);
            assert_eq!(of_fork.send("else")?.answer, "one else");
            of_fork.rewind(&of_fork.turns()?[1])?;
            assert_eq!(of_fork.send("again")?.answer, "one again");

            let works = in_terminal(chat, &["resume", id], "wait")?;
            let end = Instant::now() + Duration::from_secs(90);
            while !fs::read_to_string(&log)?.contains("\"wait\"") {
                assert!(Instant::now() < end, "Codex did not start");
                thread::sleep(Duration::from_millis(20));
            }
            // It gets more just as Codex forks it.
            fs::write(chat.dir.join("goes-on"), "")?;
            let own = resume()?;
            let refused = own.send("early")?;
            let error = refused.error.unwrap();
            assert!(error.contains("The session went on since"), "{error}");
            assert_eq!(own.thread()?, None);
            fs::remove_file(chat.dir.join("goes-on"))?;

            let own = resume()?;
            assert_eq!(own.said()?, ["one", "wait"]);
            assert_eq!(own.send("two")?.answer, "one wait two");
            // A fork of it waits for its first message too.
            let id = own.chats()?.fork(own.id, own.turns()?[1].number)?;
            let dir = chat.dir.clone();
            let other = Chat { dir, id };

            // The turn got more since: neither chat shows all that Codex would then know.
            own.rewind(&own.turns()?[2])?;
            drop(works);
            let mut file = fs::OpenOptions::new().append(true).open(&log)?;
            writeln!(file, "{}", json!({"type":"response_item","payload":{}}))?;
            for late in [own, other] {
                let refused = late.send("late")?;
                assert_eq!(refused.state, "failed");
                let error = refused.error.unwrap();
                assert!(error.contains("The session went on since"), "{error}");
                assert_eq!(late.thread()?, None);
            }
            fs::write(chat.dir.join("version"), "0.179.9")?;
            let error = resume().err().unwrap().to_string();
            assert!(error.contains("needs Codex 0.180.0 or later"), "{error}");
            Ok(())
        },
    )
}

/// Side questions beside a chat of the session "one", before and after its own first message.
fn asked_beside(own: &Chat) -> io::Result<()> {
    let (side, ended) = aside(own, "aside")?;
    assert_eq!(ended.answer, "one aside");
    assert_eq!(side.send("more")?.answer, "one aside more");
    assert_eq!((own.said()?, own.thread()?), (vec!["one".to_owned()], None));
    assert_eq!(own.send("two")?.answer, "one two");
    assert_eq!(aside(own, "again")?.1.answer, "one two again");
    assert_eq!(own.send("three")?.answer, "one two three");
    Ok(())
}

/// The session no longer fits the chat, so there is no side chat either.
fn refused_beside(own: &Chat) -> io::Result<()> {
    let all = own.chats()?.list()?.len();
    let error = aside(own, "late").err().unwrap().to_string();
    assert!(error.contains("The session went on since"), "{error}");
    assert_eq!(own.chats()?.list()?.len(), all);
    Ok(())
}

#[test]
fn a_side_question_knows_of_the_session_what_the_chat_shows() -> io::Result<()> {
    alone(
        "cli_session::a_side_question_knows_of_the_session_what_the_chat_shows",
        |chat| {
            let log = chat.session(SESSION);
            let resume = || resume_in(chat, Provider::Claude, "kept", SESSION, &log);
            let mut told = vec![("user", "one")];
            write(&log, &told)?;
            let own = resume()?;
            let why = Err("Available after the first reply.");
            assert_eq!(own.chats()?.newest_reply(own.id)?, why);
            told.push(("assistant", "1"));
            write(&log, &told)?;
            asked_beside(&resume()?)?;

            told.extend([("user", "two"), ("assistant", "2")]);
            write(&log, &told)?;
            let own = resume()?;
            // The user goes on in the terminal, and then back to before the chat's last reply.
            told.extend([("user", "later"), ("assistant", "3")]);
            write(&log, &told)?;
            assert_eq!(aside(&own, "aside")?.1.answer, "one two aside");
            let back =
                json!({"type":"last-prompt","leafUuid":"00000000-0000-4000-8000-000000000002"});
            fs::write(&log, format!("{}{back}\n", fs::read_to_string(&log)?))?;
            refused_beside(&own)?;

            assert!(in_terminal(chat, &[], "one")?.0.wait()?.success());
            let log = codex::session(chat, "rollout-")?;
            let name = log.file_stem().unwrap().to_str().unwrap();
            let id = &name[name.len() - 36..];
            let resume = || resume_in(chat, Provider::Codex, "codex-home", id, &log);
            asked_beside(&resume()?)?;
            let terminal = |prompt| in_terminal(chat, &["resume", id], prompt);
            assert!(terminal("two")?.0.wait()?.success());
            let own = resume()?;
            assert!(terminal("later")?.0.wait()?.success());
            assert_eq!(aside(&own, "aside")?.1.answer, "one two aside");

            // In the middle of a turn, which then gets more.
            let works = terminal("wait")?;
            let end = Instant::now() + Duration::from_secs(90);
            while !fs::read_to_string(&log)?.contains(" wait\"") {
                assert!(Instant::now() < end, "Codex did not start");
                thread::sleep(Duration::from_millis(20));
            }
            let own = resume()?;
            drop(works);
            let mut file = fs::OpenOptions::new().append(true).open(&log)?;
            writeln!(file, "{}", json!({"type":"response_item","payload":{}}))?;
            refused_beside(&own)
        },
    )
}

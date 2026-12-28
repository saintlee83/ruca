//! Exercise the detached worker's actual ACP pipes with an offline provider
//! and a private profile. No command or tool from a permission request runs.
#![cfg(unix)]

use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
use ruca_sessions::{
    Store, Uuid,
    chat::{Chats, Provider, approvals::Offer},
};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::Barrier,
    time::{Duration, Instant},
};

#[path = "fixtures/program.rs"]
mod program;

struct Fixture {
    chats: Chats,
    profile: PathBuf,
    work: PathBuf,
    bot: PathBuf,
    chat: Uuid,
    image: Uuid,
    temp: tempfile::TempDir,
}

impl Fixture {
    fn new() -> io::Result<Self> {
        let temp = tempfile::tempdir()?;
        let profile = temp.path().join("profile");
        let work = temp.path().join("work");
        let bot = temp.path().join("bin");
        fs::create_dir(&work)?;
        fs::create_dir(&bot)?;
        let path = bot.join("gemini");
        fs::write(&path, include_bytes!("fixtures/image-provider.py"))?;
        program::executable(path)?;
        let chats = Store::at(&profile)?.chats()?;
        let chat = chats.create(&work, Provider::Gemini)?;
        let mut png = vec![];
        PngEncoder::new(&mut png)
            .write_image(&[20, 80, 90], 1, 1, ExtendedColorType::Rgb8)
            .unwrap();
        let image = chats
            .attachment_start(chat, "photo.png", png.len() as u64, None)?
            .id;
        chats.attachment_append(chat, image, 0, &png)?;
        chats.attachment_commit(chat, image)?;
        Ok(Self {
            chats,
            profile,
            work,
            bot,
            chat,
            image,
            temp,
        })
    }

    fn cli(&self, args: &[&str]) -> io::Result<String> {
        let output = self.command(args).output()?;
        assert!(output.status.success(), "{args:?} {output:?}");
        Ok(String::from_utf8(output.stdout).unwrap().trim().to_owned())
    }

    fn command(&self, args: &[&str]) -> Command {
        let path =
            std::env::join_paths([self.bot.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
                .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_ruca-session"));
        command
            .current_dir(&self.work)
            .env("PATH", path)
            .env("HOME", self.temp.path())
            .env("RUCA_HOME", &self.profile)
            .env_remove("RUCA_CHAT_ID")
            .env_remove("RUCA_TURN")
            .arg("chat")
            .args(args);
        command
    }

    fn send(&self, prompt: &str, supervised: bool) -> io::Result<u64> {
        let chat = self.chat.to_string();
        let image = self.image.to_string();
        let mut args = vec!["send", &chat, "--prompt", prompt, "--attach-image", &image];
        if supervised {
            args.push("--interactive-approvals");
        }
        Ok(self.cli(&args)?.parse().unwrap())
    }

    fn request(&self, prompt: &str) -> io::Result<Offer> {
        let turn = self.send(prompt, true)?;
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(offer) = self.chats.pending_approvals(self.chat)?.pop() {
                assert_eq!(offer.session_id, self.chat);
                assert_eq!(offer.turn, turn);
                assert_eq!(offer.revision, 1);
                return Ok(offer);
            }
            let latest = self.chats.history(self.chat, None, 1)?.pop().unwrap();
            assert!(
                Instant::now() < until && matches!(latest.state.as_str(), "queued" | "running"),
                "No live request for {prompt}: {latest:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn settled(&self) -> io::Result<String> {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let turn = self.chats.history(self.chat, None, 1)?.pop().unwrap();
            if !matches!(turn.state.as_str(), "queued" | "running") {
                return Ok(turn.state);
            }
            assert!(
                Instant::now() < until,
                "ACP worker did not finish: {turn:?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn decisions(&self) -> io::Result<Vec<Value>> {
        let path = self.work.join("decisions.jsonl");
        if !path.exists() {
            return Ok(vec![]);
        }
        Ok(fs::read_to_string(path)?
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect())
    }
}

#[test]
fn opt_in_is_one_turn_and_the_owner_selects_only_a_current_one_time_option() -> io::Result<()> {
    let f = Fixture::new()?;
    f.send("approval:single", false)?;
    assert_eq!(f.settled()?, "completed");
    assert_eq!(f.decisions()?, [json!({"outcome":"cancelled"})]);

    let offer = f.request("approval:single")?;
    let chat = f.chat;
    let turn = offer.turn_id;
    let item = offer.item_id;
    let request = Uuid::new_v4();
    assert_eq!(offer.options.len(), 2);
    assert_eq!(offer.options[0].kind, "allow_once");
    assert_eq!(offer.options[1].kind, "reject_once");
    let listed = f.cli(&["approvals", &chat.to_string()])?;
    assert!(listed.contains("Inspect the fixture note"));
    assert!(!listed.contains("DO_NOT_EXPOSE_TOOL_INPUT"));
    assert!(!listed.contains("always"));
    let other = f.chats.create(&f.work, Provider::Gemini)?;
    for (id, sid, ticket, rev, option) in [
        (other, turn, item, 1, "once"),
        (chat, Uuid::new_v4(), item, 1, "once"),
        (chat, turn, Uuid::new_v4(), 1, "once"),
        (chat, turn, item, 2, "once"),
        (chat, turn, item, 1, "always"),
        (chat, turn, item, 1, "never"),
        (chat, turn, item, 1, "unoffered"),
    ] {
        assert!(
            f.chats
                .respond_to_approval(id, sid, ticket, rev, option, request)
                .is_err()
        );
    }
    assert_eq!(f.decisions()?.len(), 1);
    let ids = [chat, turn, item, request].map(|id| id.to_string());
    let answer = [
        "respond-to-approval",
        &ids[0],
        "--turn-id",
        &ids[1],
        "--item-id",
        &ids[2],
        "--expected-revision",
        "1",
        "--option-id",
        "once",
        "--request-id",
        &ids[3],
    ];
    // The agent of this chat, and that of another one.
    for (name, value) in [("RUCA_CHAT_ID", &*ids[0]), ("RUCA_TURN", "another")] {
        let refused = f.command(&answer).env(name, value).output()?;
        assert!(!refused.status.success(), "{refused:?}");
        let said = String::from_utf8_lossy(&refused.stderr);
        assert!(said.contains("An agent cannot answer"), "{said}");
    }
    assert_eq!(f.chats.pending_approvals(chat)?.len(), 1);
    let accepted: Value = serde_json::from_str(&f.cli(&answer)?)?;
    assert_eq!(accepted["status"], "recorded");
    assert_eq!(accepted["replayed"], false);
    assert_eq!(f.settled()?, "completed");
    let reopened = Store::at(&f.profile)?.chats()?;
    let replay = reopened.respond_to_approval(chat, turn, item, 1, "once", request)?;
    assert!(replay.replayed);
    assert_eq!(replay.status, "written");
    assert!(
        reopened
            .respond_to_approval(chat, turn, item, 1, "reject", request)
            .is_err()
    );

    let next = f.request("approval:single")?;
    assert_ne!(next.turn_id, turn);
    assert_ne!(next.item_id, item);
    assert!(
        reopened
            .respond_to_approval(chat, turn, next.item_id, 1, "once", Uuid::new_v4())
            .is_err()
    );
    assert!(
        reopened
            .respond_to_approval(chat, next.turn_id, next.item_id, 1, "once", request)
            .is_err()
    );
    assert!(
        reopened
            .respond_to_approval(chat, turn, item, 1, "once", request)?
            .replayed
    );
    reopened.respond_to_approval(
        chat,
        next.turn_id,
        next.item_id,
        1,
        "reject",
        Uuid::new_v4(),
    )?;
    assert_eq!(f.settled()?, "completed");
    f.send("approval:single", false)?;
    assert_eq!(f.settled()?, "completed");
    assert_eq!(
        f.decisions()?,
        [
            json!({"outcome":"cancelled"}),
            json!({"outcome":"selected","optionId":"once"}),
            json!({"outcome":"selected","optionId":"reject"}),
            json!({"outcome":"cancelled"}),
        ]
    );
    Ok(())
}

#[test]
fn concurrent_opposite_decisions_deliver_only_the_winner() -> io::Result<()> {
    let f = Fixture::new()?;
    let offer = f.request("approval:progress")?;
    let a = Store::at(&f.profile)?.chats()?;
    let b = Store::at(&f.profile)?.chats()?;
    let barrier = Barrier::new(2);
    let send = |chats: Chats, option: &str| {
        barrier.wait();
        chats.respond_to_approval(
            offer.session_id,
            offer.turn_id,
            offer.item_id,
            1,
            option,
            Uuid::new_v4(),
        )
    };
    let results = std::thread::scope(|scope| {
        let allow = scope.spawn(|| send(a, "once"));
        let reject = scope.spawn(|| send(b, "reject"));
        [allow.join().unwrap(), reject.join().unwrap()]
    });
    assert_eq!(
        results.iter().filter(|r| r.is_ok()).count(),
        1,
        "{results:?}"
    );
    let winner = results.into_iter().find_map(Result::ok).unwrap();
    assert_eq!(f.settled()?, "completed");
    assert_eq!(
        f.decisions()?,
        [json!({"outcome":"selected","optionId":winner.option_id})]
    );
    Ok(())
}

#[test]
fn continuous_queued_progress_keeps_text_and_delivers_one_recorded_selection() -> io::Result<()> {
    let f = Fixture::new()?;
    let offer = f.request("approval:flood")?;
    let until = Instant::now() + Duration::from_secs(5);
    while !f.work.join("progress-ready").exists() {
        assert!(
            Instant::now() < until,
            "Provider did not start streaming progress"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let request = Uuid::new_v4();
    let select = || {
        f.chats.respond_to_approval(
            f.chat,
            offer.turn_id,
            offer.item_id,
            offer.revision,
            "once",
            request,
        )
    };
    assert_eq!(select()?.status, "recorded");
    assert_eq!(f.settled()?, "completed");
    let count = fs::read_to_string(f.work.join("progress-count"))?
        .parse::<usize>()
        .unwrap();
    assert!(count > 0);
    let turn = f.chats.history(f.chat, None, 1)?.pop().unwrap();
    assert_eq!(turn.answer, format!("{}fixture reply", "+".repeat(count)));
    let replay = select()?;
    assert!(replay.replayed);
    assert_eq!(replay.status, "written");
    assert_eq!(
        f.decisions()?,
        [json!({"outcome":"selected","optionId":"once"})]
    );
    Ok(())
}

#[test]
fn provider_withdrawal_eof_timeout_and_owner_stop_reject_late_answers() -> io::Result<()> {
    for mode in [
        "withdraw",
        "disconnect",
        "final",
        "timeout",
        "stop",
        "changed",
    ] {
        let f = Fixture::new()?;
        let offer = f.request(&format!("approval:{mode}"))?;
        match mode {
            "timeout" => {
                // Advance the isolated receipt beyond its deadline without a minute-long test.
                let db =
                    rusqlite::Connection::open(f.profile.join("sessions/chats.sqlite3")).unwrap();
                db.execute(
                    "UPDATE chat_tool_approvals SET expires=0 WHERE item=?",
                    [offer.item_id.to_string()],
                )
                .unwrap();
            }
            "stop" => f.chats.cancel(f.chat)?,
            "changed" => {
                f.chats.set_permission(f.chat, Some("accept-edits"))?;
                assert!(
                    f.chats
                        .respond_to_approval(
                            f.chat,
                            offer.turn_id,
                            offer.item_id,
                            1,
                            "once",
                            Uuid::new_v4()
                        )
                        .is_err()
                );
            }
            _ => fs::write(f.work.join("release-approval"), "")?,
        }
        let state = f.settled()?;
        if matches!(mode, "withdraw" | "timeout" | "changed") {
            assert_eq!(state, "completed");
            assert_eq!(f.decisions()?, [json!({"outcome":"cancelled"})]);
        } else if mode == "final" {
            assert_eq!(state, "completed");
            assert_eq!(
                f.chats.history(f.chat, None, 1)?.pop().unwrap().answer,
                "last update"
            );
            assert!(f.decisions()?.is_empty());
        } else {
            assert!(
                matches!(state.as_str(), "failed" | "interrupted" | "canceled"),
                "{state}"
            );
            assert!(f.decisions()?.is_empty());
        }
        assert!(f.chats.pending_approvals(f.chat)?.is_empty());
        assert!(
            f.chats
                .respond_to_approval(
                    f.chat,
                    offer.turn_id,
                    offer.item_id,
                    1,
                    "once",
                    Uuid::new_v4()
                )
                .is_err()
        );
    }
    Ok(())
}

//! Exercise the owner CLI against two real, separately pinned loopback hosts.
use super::*;

struct Pair {
    sender: Peer,
    recipient: Peer,
    bot: String,
    chat: String,
    key: String,
}
impl Pair {
    fn new() -> Result<Self> {
        let sender = Peer::new()?;
        let recipient = Peer::new()?;
        let bot = recipient.bot("Inbox")?;
        let chat = sender.chat()?;
        sender.save("away", &recipient)?;
        recipient.save("home", &sender)?;
        recipient.cli(&["allow", "--bot", &bot, "--environment", "home"])?;
        let key = recipient.mail(&["allow", "--bot", &bot, "--environment", "home"])?["serverKey"]
            .as_str()
            .unwrap()
            .to_owned();
        Ok(Self {
            sender,
            recipient,
            bot,
            chat,
            key,
        })
    }
    fn sender(&self, action: &str, message: &str, extra: &[&str]) -> Result<Value> {
        self.sender.mail(
            &[
                &[
                    action,
                    "--environment",
                    "away",
                    "--bot",
                    &self.bot,
                    "--conversation",
                    &self.chat,
                    "--message-id",
                    message,
                ][..],
                extra,
            ]
            .concat(),
        )
    }
    fn recipient(&self, action: &str, message: &str, extra: &[&str]) -> Result<Value> {
        self.recipient.mail(
            &[
                &[
                    action,
                    "--environment",
                    "home",
                    "--bot",
                    &self.bot,
                    "--conversation",
                    &self.chat,
                    "--message-id",
                    message,
                ][..],
                extra,
            ]
            .concat(),
        )
    }
    fn ask(&self, message: &str) -> Result<Value> {
        self.sender(
            "ask",
            message,
            &["--subject", "Review", "--body", "Which plan?"],
        )
    }
    fn answer(&self, message: &str, reply: &str, text: &str) -> Result<Value> {
        self.recipient("answer", message, &["--reply-id", reply, "--body", text])
    }
    fn inbox(&self) -> Result<Value> {
        self.recipient.mail(&[
            "inbox",
            "--bot",
            &self.bot,
            "--environment",
            "home",
            "--unacknowledged",
        ])
    }
}

#[test]
fn pull_persists_one_reply_before_ack_and_does_not_advance_the_inbox() -> Result<()> {
    let mut p = Pair::new()?;
    let q = uuid();
    let id = uuid();
    let receipt = p.ask(&q)?;
    assert_eq!(receipt, p.ask(&q)?);
    assert_eq!(receipt["sequence"], 1);
    assert_eq!(p.inbox()?[0]["replyStatus"], "pending");
    assert_eq!(p.sender("pull", &q, &[])?["status"], "pending");
    assert!(
        p.sender("ask", &q, &["--subject", "Review", "--body", "Changed"])
            .is_err()
    );
    assert!(
        p.sender(
            "send",
            &q,
            &["--subject", "Review", "--body", "Which plan?"]
        )
        .is_err()
    );
    assert!(p.answer(&q, &q, "no").is_err());
    let text = "검토 완료 🙂\nKeep this as text. /do-not-execute";
    let file = p.recipient.home.path().join("reply.txt");
    fs::write(&file, text)?;
    let saved = p.recipient(
        "answer",
        &q,
        &["--reply-id", &id, "--body-file", file.to_str().unwrap()],
    )?;
    assert_eq!(saved["status"], "ready");
    assert!(!saved.to_string().contains(text));
    assert_eq!(p.answer(&q, &id, text)?["replayed"], true);
    assert!(p.answer(&q, &id, "different").is_err());
    assert!(p.answer(&q, &uuid(), text).is_err());
    p.recipient.restart()?;
    let first = p.sender("pull", &q, &[])?;
    assert_eq!(first["body"], text);
    assert_eq!(first["replyId"], id);
    assert_eq!(first["replayed"], false);
    p.sender.restart()?;
    assert_eq!(p.sender("pull", &q, &[])?["replayed"], true);
    assert_eq!(p.sender("response", &q, &[])?["body"], text);
    assert_eq!(p.recipient("return", &q, &[])?["replayed"], true);
    let inbox = p.inbox()?;
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["replyStatus"], "acknowledged");
    assert_eq!(inbox[0]["acknowledgedThrough"], 0);
    assert!(
        Sessions::at(p.sender.home.path())?
            .chats()?
            .history(p.chat.parse()?, None, 1)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn return_and_pull_can_race_without_crossing_conversations_or_replaying_a_turn() -> Result<()> {
    let p = Pair::new()?;
    let q1 = uuid();
    let q2 = uuid();
    p.ask(&q1)?;
    p.ask(&q2)?;
    let id = uuid();
    p.answer(&q1, &id, "first")?;
    assert!(p.answer(&q2, &id, "reused").is_err());
    p.answer(&q2, &uuid(), "second")?;
    let reply = p.recipient("return", &q2, &[])?;
    assert_eq!(reply["status"], "acknowledged");
    assert_eq!(p.sender("response", &q2, &[])?["body"], "second");
    assert_eq!(p.sender("response", &q1, &[])?["status"], "pending");
    std::thread::scope(|scope| -> Result<()> {
        let push = scope.spawn(|| p.recipient("return", &q1, &[]));
        let pull = scope.spawn(|| p.sender("pull", &q1, &[]));
        assert_eq!(push.join().unwrap()?["replyId"], id);
        assert_eq!(pull.join().unwrap()?["body"], "first");
        Ok(())
    })?;
    assert_eq!(p.sender("response", &q1, &[])?["body"], "first");
    assert_eq!(p.recipient("return", &q1, &[])?["replayed"], true);
    assert_eq!(p.sender("pull", &q2, &[])?["body"], "second");
    Ok(())
}

#[test]
fn plain_delivery_cannot_be_upgraded_and_revocation_blocks_pull_and_return() -> Result<()> {
    let p = Pair::new()?;
    let plain = uuid();
    p.sender(
        "send",
        &plain,
        &["--subject", "Review", "--body", "Which plan?"],
    )?;
    assert!(p.ask(&plain).is_err());
    assert!(p.answer(&plain, &uuid(), "no").is_err());
    assert!(p.sender("pull", &plain, &[]).is_err());
    assert!(p.sender("response", &plain, &[]).is_err());
    let q = uuid();
    p.ask(&q)?;
    p.answer(&q, &uuid(), "retained reply")?;
    p.recipient
        .mail(&["revoke", "--bot", &p.bot, "--server-key", &p.key])?;
    assert!(p.sender("pull", &q, &[]).is_err());
    assert!(p.recipient("return", &q, &[]).is_err());
    assert_eq!(p.sender("response", &q, &[])?["status"], "pending");
    let stranger = Peer::new()?;
    stranger.save("away", &p.recipient)?;
    assert!(
        stranger
            .mail(&[
                "pull",
                "--environment",
                "away",
                "--bot",
                &p.bot,
                "--conversation",
                &p.chat,
                "--message-id",
                &q
            ])
            .is_err()
    );
    assert!(
        p.sender
            .mail(&[
                "response",
                "--environment",
                "away",
                "--bot",
                &p.bot,
                "--conversation",
                &p.sender.chat()?,
                "--message-id",
                &q
            ])
            .is_err()
    );
    p.recipient
        .mail(&["allow", "--bot", &p.bot, "--environment", "home"])?;
    assert_eq!(p.sender("pull", &q, &[])?["body"], "retained reply");
    Ok(())
}

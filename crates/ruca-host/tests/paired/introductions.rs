#[path = "introductions/federation.rs"]
mod federation;
#[path = "introductions/peer_replies.rs"]
mod peer_replies;
use super::{Host, start};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ruca_remote::Offer;
use ruca_sessions::{
    Store as Sessions,
    chat::{Provider, bots::Role},
};
use ruca_workspace::{Environment, Store};
use serde_json::Value;
use std::{fs, path::Path, process::Command};
use tempfile::{TempDir, tempdir};
use uuid::Uuid;

struct Peer {
    home: TempDir,
    _host: Host,
}
impl Peer {
    fn new() -> Result<Self> {
        let home = tempdir()?;
        let host = start(
            home.path(),
            "127.0.0.1:0",
            &home.path().join("runtime.link"),
            Some(&home.path().join("mobile.link")),
            false,
            &[],
        )?;
        Ok(Self { home, _host: host })
    }
    fn save(&self, name: &str, peer: &Self) -> Result<()> {
        let file = peer.home.path().join("runtime.link");
        Store::new(self.home.path().to_owned()).add_environment(
            name,
            Environment {
                host_key: Offer::read_file(&file)?.pinned_host_key(),
                pairing_file: file,
                ssh: None,
            },
        )?;
        Ok(())
    }
    fn cli(&self, args: &[&str]) -> Result<Value> {
        self.command("introductions", args)
    }
    fn mail(&self, args: &[&str]) -> Result<Value> {
        self.command("mail", args)
    }
    fn command(&self, name: &str, args: &[&str]) -> Result<Value> {
        let result = Command::new(env!("CARGO_BIN_EXE_ruca-host"))
            .env("RUCA_HOME", self.home.path())
            .arg("--identity-file")
            .arg(self.home.path().join("host.db"))
            .arg(name)
            .args(args)
            .output()?;
        ensure!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(serde_json::from_slice(&result.stdout)?)
    }
    fn bot(&self, name: &str) -> Result<String> {
        let chats = Sessions::at(self.home.path())?.chats()?;
        Ok(chats
            .register_bot(
                self.home.path(),
                Provider::Codex,
                Role {
                    name: name.into(),
                    purpose: "Review".into(),
                    watches: None,
                    does: None,
                    reports: None,
                },
            )?
            .to_string())
    }
    fn chat(&self) -> Result<String> {
        Ok(Sessions::at(self.home.path())?
            .chats()?
            .create(self.home.path(), Provider::Codex)?
            .to_string())
    }
    fn send(&self, bot: &str, root: &str, request: &str, subject: &str) -> Result<Value> {
        self.cli(&[
            "introduce",
            "--environment",
            "destination",
            "--bot",
            bot,
            "--root-session",
            root,
            "--request-id",
            request,
            "--subject",
            subject,
            "--body",
            "Review the design.",
        ])
    }
    fn restart(&mut self) -> Result<()> {
        self._host.0.kill()?;
        self._host.0.wait()?;
        let link = self.home.path().join("runtime.link");
        fs::remove_file(&link)?;
        self._host = start(self.home.path(), "127.0.0.1:0", &link, None, false, &[])?;
        Ok(())
    }
}
fn uuid() -> String {
    Uuid::new_v4().to_string()
}

#[test]
fn paired_introductions_owner_decisions_and_scope() -> Result<()> {
    let sender = Peer::new()?;
    let mut target = Peer::new()?;
    sender.save("destination", &target)?;
    let bot = target.bot("Owner")?;
    let second = target.bot("Other")?;
    let root = sender.chat()?;
    let id = uuid();
    let submit = |id: &str| sender.send(&bot, &root, id, "Review");
    assert!(
        submit(&id)
            .unwrap_err()
            .to_string()
            .contains("did not authorize")
    );
    assert_eq!(target.cli(&["list"])?, serde_json::json!([]));
    target.save("origin", &sender)?;
    assert!(
        sender
            .send(&bot, &uuid(), &id, "Review")
            .unwrap_err()
            .to_string()
            .contains("Unknown local root chat")
    );
    assert!(
        sender
            .send(&uuid(), &root, &id, "Review")
            .unwrap_err()
            .to_string()
            .contains("did not authorize")
    );
    let first = submit(&id)?;
    assert_eq!(first["status"], "pending");
    let message = first["messageId"].as_str().unwrap();
    assert_eq!(submit(&id)?, first);
    assert!(
        sender
            .send(&bot, &root, &id, "Changed")
            .unwrap_err()
            .to_string()
            .contains("different contents")
    );
    let list = target.cli(&["list", "--bot", &bot])?;
    assert_eq!(list.as_array().unwrap().len(), 1);
    let card = &list[0];
    assert_eq!(card["environment"], "origin");
    assert_eq!(card["rootSession"], root);
    assert_eq!(card["bot"], bot);
    assert_eq!(card["body"], "Review the design.");
    let sender_key = card["serverKey"].as_str().unwrap();
    assert_eq!(
        target.cli(&["list", "--before", &card["cursor"].to_string()])?,
        serde_json::json!([])
    );
    assert_eq!(target.cli(&["decide", message, "once"])?["status"], "once");
    assert_eq!(submit(&id)?["status"], "once");
    assert!(target.cli(&["decide", message, "always"]).is_err());
    let id2 = uuid();
    let next = submit(&id2)?;
    assert_eq!(next["status"], "pending");
    let second_message = next["messageId"].as_str().unwrap();
    target.cli(&["decide", second_message, "deny"])?;
    assert_eq!(submit(&id2)?["status"], "deny");
    let third = submit(&uuid())?;
    let always = third["messageId"].as_str().unwrap();
    target.cli(&["decide", always, "always"])?;
    assert_eq!(
        target.cli(&["allowances", "--bot", &bot])?["serverKeys"],
        serde_json::json!([sender_key])
    );
    target.restart()?;
    assert_eq!(submit(&uuid())?["status"], "allowed");
    assert!(
        sender
            .send(&second, &root, &id2, "Another bot")
            .unwrap_err()
            .to_string()
            .contains("different contents")
    );
    assert_eq!(
        sender.send(&second, &root, &uuid(), "Another bot")?["status"],
        "pending"
    );
    // Another reciprocally paired host may use the same sender-local request ID.
    // It receives its own card and inherits no grant from the first host.
    let other = Peer::new()?;
    other.save("destination", &target)?;
    target.save("second-origin", &other)?;
    let other_request = other.send(&bot, &other.chat()?, &id, "Independent")?;
    assert_eq!(other_request["status"], "pending");
    assert_ne!(other_request["messageId"], first["messageId"]);
    target.cli(&["disallow", "--bot", &bot, "--server-key", sender_key])?;
    target.cli(&["decide", always, "always"])?;
    assert_eq!(submit(&uuid())?["status"], "pending");
    target.cli(&["allow", "--bot", &bot, "--environment", "origin"])?;
    assert_eq!(submit(&uuid())?["status"], "allowed");
    Store::new(target.home.path().to_owned()).remove_environment("origin")?;
    assert!(
        submit(&uuid())
            .unwrap_err()
            .to_string()
            .contains("did not authorize")
    );
    target.cli(&["disallow", "--bot", &bot, "--server-key", sender_key])?;
    assert_eq!(
        target.cli(&["allowances", "--bot", &bot])?["serverKeys"],
        serde_json::json!([])
    );
    Ok(())
}

#[test]
fn paired_introductions_reject_mobile_and_replaced_pins() -> Result<()> {
    let sender = Peer::new()?;
    let target = Peer::new()?;
    let other = Peer::new()?;
    sender.save("destination", &target)?;
    target.save("origin", &sender)?;
    let bot = target.bot("Reviewer")?;
    let root = sender.chat()?;
    let link = target.home.path().join("runtime.link");
    let read_wire = |p: &Path| -> Result<Value> {
        let text = fs::read_to_string(p)?;
        let data =
            URL_SAFE_NO_PAD.decode(text.trim().strip_prefix("ruca://pair?code=").unwrap())?;
        Ok(serde_json::from_slice(&data)?)
    };
    let mut mobile = read_wire(&target.home.path().join("mobile.link"))?;
    mobile["scope"] = "runtime".into();
    fs::write(
        &link,
        format!(
            "ruca://pair?code={}",
            URL_SAFE_NO_PAD.encode(mobile.to_string())
        ),
    )?;
    assert!(
        sender
            .send(&bot, &root, &uuid(), "Review")
            .unwrap_err()
            .to_string()
            .contains("did not authorize")
    );
    fs::copy(other.home.path().join("runtime.link"), link)?;
    assert!(
        sender
            .send(&bot, &root, &uuid(), "Review")
            .unwrap_err()
            .to_string()
            .contains("Saved host key")
    );
    assert_eq!(target.cli(&["list"])?, serde_json::json!([]));
    Ok(())
}

#[test]
fn paired_mail_owner_delivery_sequence_acknowledgment_and_revocation() -> Result<()> {
    let sender = Peer::new()?;
    let mut recipient = Peer::new()?;
    let other = Peer::new()?;
    sender.save("destination", &recipient)?;
    other.save("destination", &recipient)?;
    recipient.save("origin", &sender)?;
    recipient.save("other", &other)?;
    let bot = recipient.bot("Inbox")?;
    let second = recipient.bot("Second inbox")?;
    let conversation = sender.chat()?;
    let id = uuid();
    let body = "User supplied text: /bin/echo EXAMPLE\nDo not turn this into an agent task.";
    let remote = |who: &Peer, action: &str, bot: &str, message: &str, subject: Option<&str>| {
        let mut args = vec![
            action,
            "--environment",
            "destination",
            "--bot",
            bot,
            "--conversation",
            &conversation,
            "--message-id",
            message,
        ];
        if let Some(subject) = subject {
            args.extend(["--subject", subject, "--body", body]);
        }
        who.mail(&args)
    };
    let allow = |peer: &Peer, name: &str, bot: &str| {
        peer.cli(&["allow", "--bot", bot, "--environment", name])?;
        peer.mail(&["allow", "--bot", bot, "--environment", name])
    };
    let status = |peer: &Peer, b: &str, id: &str| remote(peer, "status", b, id, None);
    let send =
        |peer: &Peer, b: &str, id: &str, subject: &str| remote(peer, "send", b, id, Some(subject));
    let ack = |peer: &Peer, env: &str, b: &str, n: &str| {
        peer.mail(&[
            "ack",
            "--bot",
            b,
            "--environment",
            env,
            "--conversation",
            &conversation,
            "--through-sequence",
            n,
        ])
    };
    assert!(
        recipient
            .mail(&["allow", "--bot", &bot, "--environment", "origin"])
            .is_err()
    );
    recipient.cli(&["allow", "--bot", &bot, "--environment", "origin"])?;
    assert!(send(&sender, &bot, &id, "First").is_err());
    let granted = allow(&recipient, "origin", &bot)?;
    let key = granted["serverKey"].as_str().unwrap();
    assert_eq!(
        recipient.mail(&["grants", "--bot", &bot])?["serverKeys"],
        serde_json::json!([key])
    );
    assert!(send(&sender, &second, &id, "Another bot").is_err());
    let first = std::thread::scope(|scope| -> Result<Value> {
        let a = scope.spawn(|| send(&sender, &bot, &id, "First"));
        let b = scope.spawn(|| send(&sender, &bot, &id, "First"));
        let first = a.join().unwrap()?;
        assert_eq!(b.join().unwrap()?, first);
        Ok(first)
    })?;
    assert_eq!(first["sequence"], 1);
    assert_eq!(first["status"], "delivered");
    assert_eq!(status(&sender, &bot, &id)?, first);
    assert!(
        send(&sender, &bot, &id, "Changed")
            .unwrap_err()
            .to_string()
            .contains("different contents")
    );
    assert!(!first.to_string().contains(body));
    let next = uuid();
    assert_eq!(send(&sender, &bot, &next, "Second")?["sequence"], 2);
    let inbox = recipient.mail(&[
        "inbox",
        "--bot",
        &bot,
        "--environment",
        "origin",
        "--conversation",
        &conversation,
    ])?;
    assert_eq!(inbox.as_array().unwrap().len(), 2);
    assert_eq!(inbox[1]["body"], body);
    assert_eq!(inbox[1]["serverKey"], key);
    let cursor = inbox[0]["cursor"].to_string();
    assert_eq!(
        recipient.mail(&["inbox", "--bot", &bot, "--before", &cursor, "--limit", "1"])?[0]["messageId"],
        id
    );
    assert!(
        recipient
            .mail(&["inbox", "--bot", &second])?
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(ack(&recipient, "origin", &second, "1").is_err());
    assert!(ack(&recipient, "origin", &bot, "3").is_err());
    assert_eq!(
        ack(&recipient, "origin", &bot, "1")?["acknowledgedThrough"],
        1
    );
    assert_eq!(
        ack(&recipient, "origin", &bot, "0")?["acknowledgedThrough"],
        1
    );
    assert_eq!(send(&sender, &bot, &id, "First")?["status"], "acknowledged");
    assert_eq!(status(&sender, &bot, &next)?["status"], "delivered");
    assert_eq!(
        recipient
            .mail(&["inbox", "--bot", &bot, "--unacknowledged"])?
            .as_array()
            .unwrap()
            .len(),
        1
    );
    recipient.restart()?;
    assert_eq!(status(&sender, &bot, &id)?["status"], "acknowledged");
    assert_eq!(
        ack(&recipient, "origin", &bot, "2")?["acknowledgedThrough"],
        2
    );
    assert_eq!(status(&sender, &bot, &next)?["status"], "acknowledged");

    // Give the independent sender a local fixture chat with the very same ID as the first host.
    // Even exact knowledge of both IDs and its own explicit mailbox grant cannot read that receipt.
    let own = other.chat()?;
    rusqlite::Connection::open_with_flags(
        other.home.path().join("sessions/chats.sqlite3"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?
    .execute(
        "UPDATE chats SET id=? WHERE id=?",
        rusqlite::params![conversation, own],
    )?;
    assert!(status(&other, &bot, &id).is_err());
    allow(&recipient, "other", &bot)?;
    assert!(status(&other, &bot, &id).is_err());
    let independent = send(&other, &bot, &id, "Independent")?;
    assert_eq!(independent["sequence"], 1);
    assert_eq!(independent["status"], "delivered");
    assert_eq!(status(&sender, &bot, &id)?["status"], "acknowledged");
    recipient.mail(&["revoke", "--bot", &bot, "--server-key", key])?;
    assert!(status(&sender, &bot, &id).is_err());
    assert!(send(&sender, &bot, &uuid(), "Revoked").is_err());
    assert_eq!(status(&other, &bot, &id)?["status"], "delivered");
    allow(&recipient, "origin", &bot)?;
    recipient.cli(&["disallow", "--bot", &bot, "--server-key", key])?;
    recipient.cli(&["allow", "--bot", &bot, "--environment", "origin"])?;
    assert!(status(&sender, &bot, &id).is_err());
    recipient.mail(&["allow", "--bot", &bot, "--environment", "origin"])?;
    assert_eq!(status(&sender, &bot, &id)?["status"], "acknowledged");
    Store::new(recipient.home.path().to_owned()).remove_environment("origin")?;
    assert!(status(&sender, &bot, &id).is_err());
    let chats = Sessions::at(recipient.home.path())?.chats()?;
    assert!(chats.work(bot.parse()?, 10)?.is_empty());
    assert!(chats.work(second.parse()?, 10)?.is_empty());
    Ok(())
}

#[tokio::test]
async fn pending_cards_and_first_decisions_are_bound_to_the_selected_bot() -> Result<()> {
    use ruca_remote::{
        RuntimeRequest::{ServerAskDecide, ServerAsks},
        ServerAskDecision::*,
        inspect,
    };
    let sender = Peer::new()?;
    let target = Peer::new()?;
    sender.save("destination", &target)?;
    target.save("origin", &sender)?;
    let bot = target.bot("Reviewer")?;
    let other = target.bot("Other")?;
    let root = sender.chat()?;
    let first = sender.send(&bot, &root, &uuid(), "Please review")?;
    let message = first["messageId"].as_str().unwrap().parse()?;
    let hidden = sender.send(&other, &root, &uuid(), "Private")?["messageId"]
        .as_str()
        .unwrap()
        .parse()?;
    let run = |name: &str, flag: &str| -> Result<_> {
        let link = target.home.path().join(format!("{name}.link"));
        Ok((
            start(
                target.home.path(),
                "127.0.0.1:0",
                &link,
                None,
                false,
                &[(flag, Path::new(&bot))],
            )?,
            link,
        ))
    };
    let (_read, read) = run("reader", "--share-server-asks")?;
    let (_manage, manage) = run("manager", "--decide-server-asks")?;
    let call = |p: &Path, req| inspect(Offer::read_file(p).unwrap(), req);
    let list = || ServerAsks { bot: None };
    let decide = |message, decision| ServerAskDecide { message, decision };
    assert_eq!(
        call(&target.home.path().join("runtime.link"), list()).await?["error"]["code"],
        "permission_denied"
    );
    let listed = call(&read, list()).await?;
    let rows = listed["result"]["cards"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["messageId"], first["messageId"]);
    assert_eq!(rows[0]["subject"], "Please review");
    assert_eq!(rows[0]["body"], "Review the design.");
    assert_eq!(rows[0]["botName"], "Reviewer");
    assert_eq!(rows[0]["serverName"], "origin");
    assert_eq!(rows[0]["rootSession"], format!("orca_session_id:{root}"));
    assert!(rows[0]["createdAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(
        call(
            &read,
            ServerAsks {
                bot: Some(other.parse()?)
            }
        )
        .await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        call(&read, decide(message, Always)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        call(&manage, decide(hidden, Always)).await?["result"]["decided"],
        false
    );
    assert_eq!(
        call(&manage, decide(message, Always)).await?["result"]["decided"],
        true
    );
    assert_eq!(
        call(&manage, decide(message, Deny)).await?["result"]["decided"],
        false
    );
    assert_eq!(
        call(&read, list()).await?["result"]["cards"],
        serde_json::json!([])
    );
    assert_eq!(
        sender.send(&bot, &root, &uuid(), "Follow up")?["status"],
        "allowed"
    );
    assert_eq!(
        sender.send(&other, &root, &uuid(), "Follow up")?["status"],
        "pending"
    );
    Ok(())
}

#[tokio::test]
async fn a_peer_allowance_grant_matches_one_bot_and_one_saved_host_key() -> Result<()> {
    use ruca_remote::{
        RuntimeRequest::{ServerAllow, ServerAllowances, ServerDisallow},
        inspect,
    };
    let sender = Peer::new()?;
    let alternate = Peer::new()?;
    let target = Peer::new()?;
    let bot = target.bot("Owner")?.parse::<Uuid>()?;
    let other = target.bot("Other")?.parse::<Uuid>()?;
    target.save("origin", &sender)?;
    target.save("other", &alternate)?;
    sender.save("destination", &target)?;
    let root = sender.chat()?;
    let key = Offer::read_file(&sender.home.path().join("runtime.link"))?.pinned_host_key();
    let link = target.home.path().join("operator.link");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.args([
        "--edit-server-allowance",
        &bot.to_string(),
        "origin",
        "--share-server-allowances",
        &bot.to_string(),
    ]);
    let _operator = super::start_command(cmd, target.home.path(), "127.0.0.1:0", &link, None, &[])?;
    let read = |req| inspect(Offer::read_file(&link).unwrap(), req);
    let allow = |id, name: &str| ServerAllow {
        bot: id,
        environment: name.into(),
    };
    let disallow = |id, k: &str| ServerDisallow {
        bot: id,
        server_key: k.into(),
    };
    assert_eq!(
        read(allow(bot, "other")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        read(allow(other, "origin")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        read(ServerAllowances { bot: other }).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(read(allow(bot, "origin")).await?["result"]["allowed"], true);
    assert_eq!(read(allow(bot, "origin")).await?["result"]["allowed"], true);
    assert_eq!(
        read(ServerAllowances { bot }).await?["result"]["servers"],
        serde_json::json!([{"environmentId":"origin","serverName":"origin","serverKey":key}])
    );
    assert_eq!(
        sender.send(&bot.to_string(), &root, &uuid(), "Allowed")?["status"],
        "allowed"
    );
    let profile = Store::new(target.home.path().to_owned());
    profile.remove_environment("origin")?;
    target.save("origin", &alternate)?;
    assert_eq!(
        read(allow(bot, "origin")).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        read(ServerAllowances { bot }).await?["result"]["servers"][0]["serverName"],
        Value::Null
    );
    assert_eq!(
        read(disallow(other, &key)).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(read(disallow(bot, &key)).await?["result"]["removed"], true);
    profile.remove_environment("origin")?;
    target.save("origin", &sender)?;
    assert_eq!(
        sender.send(&bot.to_string(), &root, &uuid(), "Withdrawn")?["status"],
        "pending"
    );
    Ok(())
}

#[tokio::test]
async fn requiring_introductions_scopes_a_new_peer_to_the_verified_root_chat() -> Result<()> {
    use ruca_remote::{
        RuntimeRequest::{IntroduceChat, ServerAllow, ServerDisallow},
        inspect,
    };
    let sender = Peer::new()?;
    let target = Peer::new()?;
    let bot = target.bot("Reviewer")?.parse::<Uuid>()?;
    target.save("origin", &sender)?;
    let link = target.home.path().join("restricted.link");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    cmd.args([
        "--require-server-introductions",
        &bot.to_string(),
        "--edit-server-allowance",
        &bot.to_string(),
        "origin",
    ]);
    let _restricted =
        super::start_command(cmd, target.home.path(), "127.0.0.1:0", &link, None, &[])?;
    let offer = Offer::read_file(&link)?;
    Store::new(sender.home.path().to_owned()).add_environment(
        "destination",
        Environment {
            pairing_file: link.clone(),
            host_key: offer.pinned_host_key(),
            ssh: None,
        },
    )?;
    let root = sender.chat()?;
    let other = sender.chat()?;
    let send = |chat: &str| sender.send(&bot.to_string(), chat, &uuid(), "An incoming request");
    let call = |req| inspect(Offer::read_file(&link).unwrap(), req);
    let introduce = |peer: &str, id| IntroduceChat {
        bot,
        environment: peer.into(),
        root: id,
    };
    assert!(send(&root).is_err());
    assert_eq!(
        call(introduce("other", root.parse()?)).await?["error"]["code"],
        "permission_denied"
    );
    for _ in 0..2 {
        assert_eq!(
            call(introduce("origin", root.parse()?)).await?["result"]["introduced"],
            true
        );
    }
    assert_eq!(send(&root)?["status"], "pending");
    assert!(send(&other).is_err());
    assert_eq!(
        call(ServerAllow {
            bot,
            environment: "origin".into()
        })
        .await?["result"]["allowed"],
        true
    );
    assert_eq!(send(&other)?["status"], "allowed");
    let key = Offer::read_file(&sender.home.path().join("runtime.link"))?.pinned_host_key();
    assert_eq!(
        call(ServerDisallow {
            bot,
            server_key: key
        })
        .await?["result"]["removed"],
        true
    );
    assert_eq!(send(&other)?["status"], "pending");
    Ok(())
}

use super::{Host, start};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use orca_remote::Offer;
use orca_sessions::{
    Store as Sessions,
    chat::{Provider, bots::Role},
};
use orca_workspace::{Environment, Store};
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
        let result = Command::new(env!("CARGO_BIN_EXE_ruca-host"))
            .env("RUCA_HOME", self.home.path())
            .arg("--identity-file")
            .arg(self.home.path().join("host.db"))
            .arg("introductions")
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

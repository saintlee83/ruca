use orca_sessions::{
    Store, Uuid,
    chat::{Provider, bots::Role},
};
use ring::hmac;
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};

const SECRET: &[u8] = b"fixture local signing key";
const ORG: &str = "136d80b1-babf-4367-93c2-4b431574f406";
const TEAM: &str = "44379f36-89cd-4c9d-8fa5-63f7a5ba2819";
const OWNER: &str = "f78c5594-7bed-4f5c-a0a5-20ff636dc7cf";
const WEBHOOK: &str = "39150d02-9a01-45e9-93dc-7667dd35784c";
const ISSUE: &str = "f224e82f-9249-47e4-a8a1-db7fea02eb9d";
const ACTOR: &str = "172357ec-1b24-4092-b442-fc098d8e8073";
const SLACK_ARGS: &[&str] = &[
    "--team-id",
    "TEAM01",
    "--app-id",
    "A0123",
    "--bot-user-id",
    "UBOT01",
    "--owner-user-id",
    "UOWN01",
    "--channel-id",
    "C0123",
];
const PROFILE: &str = "https://linear.app/fixture/profiles/owner";
const LINEAR_ARGS: &[&str] = &[
    "--organization-id",
    ORG,
    "--team-id",
    TEAM,
    "--webhook-id",
    WEBHOOK,
    "--owner-user-id",
    OWNER,
    "--owner-profile-url",
    PROFILE,
];
const UNTRUSTED: &str = "ATTACKER_TEXT_MUST_NOT_ENTER_THE_SAVED_TASK";
const PROMPT: &str = "Inspect the checkout and describe its status.";

struct Hook {
    child: Child,
    addr: String,
    route: String,
}
impl Drop for Hook {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn launch(root: &Path, source: &str, trigger: Uuid) -> io::Result<Hook> {
    let options = if source == "slack" {
        SLACK_ARGS
    } else {
        LINEAR_ARGS
    };
    let child = Command::new(env!("CARGO_BIN_EXE_orca-session"))
        .env("ORCA_RUST_HOME", root.join("profile"))
        .args([
            format!("{source}-webhook"),
            "--trigger".into(),
            trigger.to_string(),
        ])
        .args(["--listen", "127.0.0.1:0", "--secret-file"])
        .arg(root.join("secret"))
        .args(options)
        .stdout(Stdio::piped())
        .spawn()?;
    let mut hook = Hook {
        child,
        addr: String::new(),
        route: format!("/{source}"),
    };
    let mut line = String::new();
    BufReader::new(hook.child.stdout.take().unwrap()).read_line(&mut line)?;
    let output: Value = serde_json::from_str(&line)?;
    let url = output["listening"].as_str().unwrap();
    hook.addr = url
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix(&hook.route)
        .unwrap()
        .into();
    Ok(hook)
}
impl Hook {
    fn post(&self, body: &[u8], headers: &[(&str, &str)]) -> io::Result<(u16, Value)> {
        let mut stream = TcpStream::connect(&self.addr)?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        write!(
            stream,
            "POST {} HTTP/1.1\r\nHost: localhost\r\nContent-type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n",
            self.route,
            body.len()
        )?;
        for (key, value) in headers {
            write!(stream, "{key}: {value}\r\n")?;
        }
        stream.write_all(b"\r\n")?;
        stream.write_all(body)?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        let (head, data) = response.split_once("\r\n\r\n").unwrap();
        Ok((
            head.split_whitespace().nth(1).unwrap().parse().unwrap(),
            serde_json::from_str(data)?,
        ))
    }
    fn slack(&self, p: &Value, seconds: i64) -> io::Result<(u16, Value)> {
        let body = serde_json::to_vec_pretty(p)?;
        let mut base = format!("v0:{seconds}:").into_bytes();
        base.extend_from_slice(&body);
        self.post(
            &body,
            &[
                ("X-Slack-Request-Timestamp", &seconds.to_string()),
                ("X-Slack-Signature", &format!("v0={}", sign(&base))),
                ("X-Slack-Retry-Num", "2"),
            ],
        )
    }
    fn linear(&self, p: &Value, delivery: &str, event: &str) -> io::Result<(u16, Value)> {
        let body = serde_json::to_vec_pretty(p)?;
        self.post(
            &body,
            &[
                ("Linear-Signature", &sign(&body)),
                ("Linear-Event", event),
                ("Linear-Delivery", delivery),
                ("Linear-Timestamp", &now().to_string()),
            ],
        )
    }
}
fn sign(bytes: &[u8]) -> String {
    hex::encode(hmac::sign(
        &hmac::Key::new(hmac::HMAC_SHA256, SECRET),
        bytes,
    ))
}
fn fixture(root: &Path) -> io::Result<(orca_sessions::chat::Chats, Uuid)> {
    fs::write(root.join("secret"), [SECRET, b"\r\n"].concat())?;
    let chats = Store::at(&root.join("profile"))?.chats()?;
    let bot = chats.register_bot(
        root,
        Provider::Claude,
        Role {
            name: "Owner task".into(),
            purpose: "Summarize checkout".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    chats.save_prompt(bot, "status", PROMPT)?;
    Ok((chats, bot))
}
fn now() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}
fn slack_ts(ms: i64) -> String {
    format!("{}.{:06}", ms / 1000, (ms % 1000) * 1000)
}
fn ack(status: &str) -> (u16, Value) {
    (200, json!({"status":status}))
}

#[cfg(unix)]
fn dispatch_saved(chats: &orca_sessions::chat::Chats, bot: Uuid, root: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let bin = root.join("local-bin");
    fs::create_dir(&bin)?;
    let exe = bin.join("claude");
    fs::write(
        &exe,
        r#"#!/bin/sh
cat > received.prompt
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"session_id":"29901047-94d6-4037-8d90-1836a1069902","result":"done"}'
"#,
    )?;
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let chat = chats.work(bot, 10)?[0].chat;
    let run = Command::new(env!("CARGO_BIN_EXE_orca-session"))
        .env("ORCA_RUST_HOME", root.join("profile"))
        .env("PATH", path)
        .args(["scheduler", "--once"])
        .output()?;
    assert!(run.status.success());
    let end = std::time::Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(turn) = chats.history(chat, None, 1)?.first()
            && turn.state == "completed"
        {
            assert_eq!(turn.prompt, PROMPT);
            break;
        }
        assert!(std::time::Instant::now() < end);
        std::thread::sleep(Duration::from_millis(20));
    }
    let input = fs::read_to_string(root.join("received.prompt"))?;
    assert!(input.contains(PROMPT) && !input.contains(UNTRUSTED));
    Ok(())
}

#[test]
fn slack_signed_verification_tenant_thread_mentions_reactions_and_restarts() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (chats, bot) = fixture(root.path())?;
    let root_ts = slack_ts(now() - 1_000);
    let subject = format!("TEAM01:C0123:{root_ts}");
    let register = |kind: &str, sub: Option<&str>| {
        chats.register_event_trigger(bot, "status", kind, sub, true)
    };
    let rule = register("slack.mentioned", Some(&subject))?;
    let channel_rule = register("slack.message", None)?;
    let thread_rule = register("slack.message", Some(&subject))?;
    let reaction_rule = register("slack.reaction", Some(&subject))?;
    let hook = launch(root.path(), "slack", rule)?;
    let ms = now();
    let sec = ms / 1000;
    let challenge = json!({"type":"url_verification","challenge":"sample+challenge/123","token":"legacy-unused"});
    let body = serde_json::to_vec_pretty(&challenge)?;
    assert_eq!(
        hook.post(
            &body,
            &[
                ("X-Slack-Request-Timestamp", &sec.to_string()),
                ("X-Slack-Signature", &format!("v0={}", sign(&body)))
            ]
        )?
        .0,
        401
    );
    assert_eq!(hook.slack(&challenge, sec - 301)?.0, 401);
    assert_eq!(hook.slack(&challenge, sec + 302)?.0, 401);
    assert_eq!(
        hook.slack(&challenge, sec)?,
        (200, json!({"challenge":"sample+challenge/123"}))
    );
    let p = json!({"team_id":"TEAM01","api_app_id":"A0123","type":"event_callback","event_id":"Ev01ARR",
        "event_time":sec,"event":{"user":"USENDER1","type":"message","channel":"C0123","channel_type":"channel",
            "ts":slack_ts(ms),"thread_ts":root_ts,"event_ts":slack_ts(ms),"text":format!("<@UOWN01> {UNTRUSTED}")}});
    for (field, value) in [("team_id", "TOTHER"), ("api_app_id", "AOTHER")] {
        let mut wrong = p.clone();
        wrong[field] = value.into();
        assert_eq!(hook.slack(&wrong, sec)?.0, 403);
    }
    for (field, value) in [
        ("channel", "COTHER"),
        ("user_team", "TOTHER"),
        ("bot_id", "B1"),
        ("subtype", "message_changed"),
        ("text", "<@UOWN01A>"),
        ("text", "escaped &lt;@UOWN01&gt;"),
        ("text", "`<@UOWN01>`"),
        ("text", "<@UBOT01> <@UOWN01>"),
        ("thread_ts", "1.000001"),
        ("type", "app_mention"),
    ] {
        let mut skipped = p.clone();
        skipped["event"][field] = value.into();
        assert_eq!(hook.slack(&skipped, sec)?, ack("ignored"));
    }
    let mut old = p.clone();
    old["event"]["event_ts"] = slack_ts(ms - 10_000).into();
    assert_eq!(hook.slack(&old, sec)?, ack("ignored"));
    assert!(chats.work(bot, 10)?.is_empty());
    assert_eq!(hook.slack(&p, sec)?, ack("queued"));
    #[cfg(unix)]
    dispatch_saved(&chats, bot, root.path())?;
    drop(hook);
    let hook = launch(root.path(), "slack", rule)?;
    assert_eq!(hook.slack(&p, sec + 1)?, ack("duplicate"));
    let channel = launch(root.path(), "slack", channel_rule)?;
    assert_eq!(channel.slack(&p, sec)?, ack("ignored"));
    let mut top = p.clone();
    top["event"].as_object_mut().unwrap().remove("thread_ts");
    assert_eq!(channel.slack(&top, sec)?, ack("queued"));
    let thread = launch(root.path(), "slack", thread_rule)?;
    assert_eq!(thread.slack(&p, sec)?, ack("queued"));
    let reaction = launch(root.path(), "slack", reaction_rule)?;
    let mut r = p.clone();
    r["event"] = json!({"type":"reaction_added","user":"USENDER1","reaction":"eyes","item":{"type":"message","channel":"C0123","ts":root_ts},"event_ts":slack_ts(ms)});
    assert_eq!(reaction.slack(&r, sec)?, ack("queued"));
    let work = chats.work(bot, 10)?;
    assert_eq!(work.len(), 4);
    assert!(!serde_json::to_string(&work)?.contains(UNTRUSTED));
    Ok(())
}

#[test]
fn linear_signed_identity_state_assignment_stable_retry_and_foreign_subscriptions() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let (chats, bot) = fixture(root.path())?;
    let register =
        |kind: &str| chats.register_event_trigger(bot, "status", kind, Some("OPS-17"), true);
    let mentioned = register("linear.mentioned")?;
    let moved = register("linear.issue_moved")?;
    let assigned = register("linear.assigned")?;
    let created = register("linear.issue_created")?;
    let hook = launch(root.path(), "linear", moved)?;
    let ms = now();
    let stamp = jiff::Timestamp::from_millisecond(ms).unwrap().to_string();
    let p = json!({"type":"Issue","action":"update","createdAt":stamp,"organizationId":ORG,"webhookId":WEBHOOK,"webhookTimestamp":ms,
        "actor":{"type":"user","id":ACTOR},"updatedFrom":{"stateId":Uuid::new_v4(),"assigneeId":null},
        "data":{"id":ISSUE,"teamId":TEAM,"identifier":"OPS-17","assigneeId":OWNER,"stateId":Uuid::new_v4(),"title":UNTRUSTED,"description":UNTRUSTED}});
    let body = serde_json::to_vec_pretty(&p)?;
    assert_eq!(
        hook.post(
            &body,
            &[
                ("Linear-Event", "Issue"),
                ("Linear-Signature", &sign(b"wrong"))
            ]
        )?
        .0,
        401
    );
    assert_eq!(
        hook.post(
            &body,
            &[
                ("Linear-Event", "Issue"),
                ("Linear-Signature", &sign(&body)),
                ("Linear-Signature", &sign(&body))
            ]
        )?
        .0,
        401
    );
    assert_eq!(hook.linear(&p, "A", "Comment")?.0, 400);
    for t in [ms - 61_000, ms + 61_000] {
        let mut stale = p.clone();
        stale["webhookTimestamp"] = t.into();
        assert_eq!(hook.linear(&stale, "A", "Issue")?.0, 401);
    }
    for field in ["organizationId", "webhookId"] {
        let mut wrong = p.clone();
        wrong[field] = json!(Uuid::new_v4());
        assert_eq!(hook.linear(&wrong, "A", "Issue")?.0, 403);
    }
    for (path, val) in [
        ("/actor/id", json!(OWNER)),
        ("/actor/type", json!("application")),
        ("/data/identifier", json!("OPS-19")),
        ("/data/teamId", json!(Uuid::new_v4())),
        ("/updatedFrom", json!({})),
        ("/updatedFrom/stateId", p["data"]["stateId"].clone()),
        ("/createdAt", json!("2025-01-01T00:00:00Z")),
    ] {
        let mut skipped = p.clone();
        *skipped.pointer_mut(path).unwrap() = val;
        assert_eq!(hook.linear(&skipped, "A", "Issue")?, ack("ignored"));
    }
    assert!(chats.work(bot, 10)?.is_empty());
    assert_eq!(hook.linear(&p, "A", "Issue")?, ack("queued"));
    #[cfg(unix)]
    dispatch_saved(&chats, bot, root.path())?;
    drop(hook);
    let hook = launch(root.path(), "linear", moved)?;
    let mut retry = p.clone();
    retry["webhookTimestamp"] = (ms + 1000).into();
    assert_eq!(
        hook.linear(&retry, "unsigned-header-changed", "Issue")?,
        ack("duplicate")
    );
    let owner = launch(root.path(), "linear", assigned)?;
    let mut other = p.clone();
    other["data"]["assigneeId"] = json!(ACTOR);
    assert_eq!(owner.linear(&other, "B", "Issue")?, ack("ignored"));
    other = p.clone();
    other["updatedFrom"] = json!({"title":"old"});
    assert_eq!(owner.linear(&other, "B", "Issue")?, ack("ignored"));
    assert_eq!(owner.linear(&p, "B", "Issue")?, ack("queued"));
    let opened = launch(root.path(), "linear", created)?;
    let mut opened_p = p.clone();
    opened_p["action"] = "create".into();
    assert_eq!(opened.linear(&opened_p, "C", "Issue")?, ack("queued"));
    let mention = launch(root.path(), "linear", mentioned)?;
    let mut comment = p.clone();
    comment["type"] = "Comment".into();
    comment["action"] = "create".into();
    comment["data"] = json!({"id":Uuid::new_v4(),"issueId":ISSUE,"issue":{"id":ISSUE,"identifier":"OPS-17","teamId":TEAM},
        "body":format!("{PROFILE}, please check this. {UNTRUSTED}")});
    for text in [
        format!("`{PROFILE}`"),
        format!("https://other.example/?dest={PROFILE}"),
        format!("{PROFILE}-someone"),
        format!("> {PROFILE}"),
        format!("[owner]({PROFILE})"),
        format!("{PROFILE} https://linear.app/fixture/profiles/other"),
        format!("    {PROFILE}"),
    ] {
        let mut skipped = comment.clone();
        skipped["data"]["body"] = text.into();
        assert_eq!(mention.linear(&skipped, "D", "Comment")?, ack("ignored"));
    }
    let mut missing_team = comment.clone();
    missing_team["data"]
        .as_object_mut()
        .unwrap()
        .remove("issue");
    assert_eq!(
        mention.linear(&missing_team, "D", "Comment")?,
        ack("ignored")
    );
    assert_eq!(mention.linear(&comment, "D", "Comment")?, ack("queued"));
    assert_eq!(mention.linear(&comment, "D2", "Comment")?, ack("duplicate"));
    let work = chats.work(bot, 10)?;
    assert_eq!(work.len(), 4);
    assert!(!serde_json::to_string(&work)?.contains(UNTRUSTED));
    Ok(())
}

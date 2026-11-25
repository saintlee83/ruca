use ring::hmac;
use ruca_sessions::{
    Store, Uuid,
    chat::{Provider, bots::Role},
};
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
    launch_route(root, source, &["--trigger", &trigger.to_string()], options)
}

fn launch_route(root: &Path, source: &str, target: &[&str], options: &[&str]) -> io::Result<Hook> {
    let child = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
        .env("RUCA_HOME", root.join("profile"))
        .arg(format!("{source}-webhook"))
        .args(target)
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
fn fixture(root: &Path) -> io::Result<(ruca_sessions::chat::Chats, Uuid)> {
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
fn dispatch_saved(chats: &ruca_sessions::chat::Chats, bot: Uuid, root: &Path) -> io::Result<()> {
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
    let chat = chats
        .work(bot, 10)?
        .into_iter()
        .find(|task| task.error.is_none())
        .unwrap()
        .chat;
    let run = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
        .env("RUCA_HOME", root.join("profile"))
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

fn external(root: &Path, provider: &str, scope: &[&str], action: &[&str]) -> io::Result<Value> {
    let output = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
        .env("RUCA_HOME", root.join("profile"))
        .args(["bot", "external", provider])
        .args(scope)
        .args(action)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[test]
fn github_installation_default_requires_link_rechecks_each_request_and_revokes_pending()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (chats, first) = fixture(root.path())?;
    let (_, second) = fixture(root.path())?;
    let register =
        |bot, event, enabled| chats.register_event_trigger(bot, "status", event, None, enabled);
    let original = register(first, "github.issue_opened", true)?;
    let replacement = register(second, "github.issue_opened", true)?;
    let disabled = register(first, "github.issue_opened", false)?;
    let unsupported = register(first, "github.ci_passed", true)?;
    let linear = register(first, "linear.issue_created", true)?;
    let ids = [
        "--organization-id",
        "867",
        "--installation-id",
        "51",
        "--repository-id",
        "123",
    ];
    let manage = |args: &[&str]| external(root.path(), "github", &ids, args);
    let select = |bot: Uuid, id: Uuid| manage(&["set-default", &bot.to_string(), &id.to_string()]);
    let launch = || launch_route(root.path(), "github", &["--external-default"], &ids);
    let hook = launch()?;
    let payload = json!({"action":"opened","organization":{"id":867},"installation":{"id":51},"repository":{"owner":{"id":867,"type":"Organization"},"id":123,"full_name":"org/repo"},"issue":{"id":17,"number":17,"body":UNTRUSTED}});
    let send = |hook: &Hook, body: &Value| {
        let bytes = serde_json::to_vec(body)?;
        hook.post(
            &bytes,
            &[
                ("X-GitHub-Event", "issues"),
                ("X-Hub-Signature-256", &format!("sha256={}", sign(&bytes))),
            ],
        )
    };
    assert_eq!(manage(&["state"])?["linked"], false);
    assert!(select(first, original).is_err());
    assert_eq!(send(&hook, &payload)?.0, 403);
    assert_eq!(manage(&["link"])?["bot"], Value::Null);
    assert_eq!(send(&hook, &payload)?.0, 403);
    for (bot, trigger) in [
        (second, original),
        (first, disabled),
        (first, unsupported),
        (first, linear),
        (first, Uuid::new_v4()),
    ] {
        assert!(select(bot, trigger).is_err());
    }
    assert_eq!(select(first, original)?["trigger"], json!(original));
    assert_eq!(
        external(root.path(), "list", &[], &[])?[0]["bot"],
        json!(first)
    );
    assert_eq!(
        hook.post(
            &serde_json::to_vec(&payload)?,
            &[("X-GitHub-Event", "issues")]
        )?
        .0,
        401
    );
    for (path, bad) in [
        ("/organization/id", json!(1)),
        ("/repository/owner/id", json!(1)),
        ("/repository/owner/type", json!("User")),
        ("/repository/id", json!(1)),
        ("/installation/id", Value::Null),
    ] {
        let mut foreign = payload.clone();
        *foreign.pointer_mut(path).unwrap() = bad;
        assert_eq!(send(&hook, &foreign)?.0, 403);
    }
    assert!(chats.work(first, 10)?.is_empty());
    assert_eq!(send(&hook, &payload)?, ack("queued"));
    select(first, original)?;
    assert!(chats.work(first, 10)?[0].error.is_none());
    select(second, replacement)?;
    assert!(
        chats.work(first, 10)?[0]
            .error
            .as_deref()
            .unwrap()
            .contains("revoked")
    );
    drop(hook);
    let hook = launch()?;
    assert_eq!(send(&hook, &payload)?, ack("duplicate"));
    let mut next = payload.clone();
    next["issue"]["number"] = 18.into();
    next["issue"]["id"] = 18.into();
    assert_eq!(send(&hook, &next)?, ack("queued"));
    assert_eq!(chats.work(second, 10)?.len(), 1);
    assert!(!serde_json::to_string(&chats.work(second, 10)?)?.contains(UNTRUSTED));
    assert_eq!(manage(&["clear-default"])?["linked"], true);
    assert_eq!(send(&hook, &next)?.0, 403);
    assert!(chats.work(second, 10)?[0].error.is_some());
    assert_eq!(manage(&["unlink"])?["linked"], false);
    assert!(select(first, original).is_err());
    manage(&["link"])?;
    select(first, original)?;
    assert_eq!(send(&hook, &next)?, ack("duplicate"));
    assert_eq!(chats.work(first, 10)?.len(), 1);
    Ok(())
}

#[test]
fn linear_defaults_isolate_shared_tasks_and_deduplicate_after_a_change_of_event_kind()
-> io::Result<()> {
    let root = tempfile::tempdir()?;
    let (chats, bot) = fixture(root.path())?;
    let created =
        chats.register_event_trigger(bot, "status", "linear.issue_created", None, true)?;
    let assigned = chats.register_event_trigger(bot, "status", "linear.assigned", None, true)?;
    let team2 = Uuid::new_v4().to_string();
    let manage = |team: &str, action: &[&str]| {
        external(
            root.path(),
            "linear",
            &["--organization-id", ORG, "--team-id", team],
            action,
        )
    };
    for team in [TEAM, &team2] {
        manage(team, &["link"])?;
        manage(
            team,
            &["set-default", &bot.to_string(), &created.to_string()],
        )?;
    }
    let launch = |team: &str| {
        launch_route(
            root.path(),
            "linear",
            &["--external-default"],
            &[
                "--organization-id",
                ORG,
                "--team-id",
                team,
                "--owner-user-id",
                OWNER,
            ],
        )
    };
    let hook = launch(TEAM)?;
    let other = launch(&team2)?;
    let ms = now();
    let stamp = jiff::Timestamp::from_millisecond(ms).unwrap().to_string();
    let p = json!({"type":"Issue","action":"create","createdAt":stamp,"organizationId":ORG,"webhookId":WEBHOOK,"webhookTimestamp":ms,
        "actor":{"type":"user","id":ACTOR},"data":{"id":ISSUE,"teamId":TEAM,"identifier":"OPS-17","assigneeId":OWNER,"title":UNTRUSTED}});
    for path in ["/organizationId", "/data/teamId"] {
        let mut foreign = p.clone();
        *foreign.pointer_mut(path).unwrap() = json!(Uuid::new_v4());
        assert_eq!(hook.linear(&foreign, "A", "Issue")?.0, 403);
    }
    assert_eq!(hook.linear(&p, "A", "Issue")?, ack("queued"));
    let mut second = p.clone();
    second["data"]["teamId"] = json!(team2);
    second["data"]["id"] = json!(Uuid::new_v4());
    assert_eq!(other.linear(&second, "A", "Issue")?, ack("queued"));
    assert_eq!(chats.work(bot, 10)?.len(), 2);
    manage(
        TEAM,
        &["set-default", &bot.to_string(), &assigned.to_string()],
    )?;
    let work = chats.work(bot, 10)?;
    assert_eq!(work.iter().filter(|t| t.error.is_some()).count(), 1);
    drop(hook);
    let hook = launch(TEAM)?;
    let mut retry = p.clone();
    retry["webhookTimestamp"] = now().into();
    assert_eq!(
        hook.linear(&retry, "new-delivery-id", "Issue")?,
        ack("duplicate")
    );
    manage(TEAM, &["unlink"])?;
    assert_eq!(hook.linear(&p, "B", "Issue")?.0, 403);
    assert_eq!(other.linear(&second, "B", "Issue")?, ack("duplicate"));
    // The other explicitly authorized team still dispatches only the owner's saved task.
    #[cfg(unix)]
    dispatch_saved(&chats, bot, root.path())?;
    Ok(())
}

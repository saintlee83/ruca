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

const SECRET: &[u8] = b"local-fixture-only";
struct Receiver(Child, String);
impl Drop for Receiver {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn launch(profile: &Path, secret: &Path, id: Uuid) -> io::Result<Receiver> {
    let child = Command::new(env!("CARGO_BIN_EXE_orca-session"))
        .env("ORCA_RUST_HOME", profile)
        .args([
            "github-webhook",
            "--listen",
            "127.0.0.1:0",
            "--trigger",
            &id.to_string(),
            "--repository-id",
            "123",
            "--secret-file",
        ])
        .arg(secret)
        .stdout(Stdio::piped())
        .spawn()?;
    let mut receiver = Receiver(child, String::new());
    let mut line = String::new();
    BufReader::new(receiver.0.stdout.take().unwrap()).read_line(&mut line)?;
    let addr: Value = serde_json::from_str(&line)?;
    receiver.1 = addr["listening"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix("/github")
        .unwrap()
        .to_owned();
    Ok(receiver)
}
fn post(
    addr: &str,
    event: &str,
    delivery: &str,
    bytes: &[u8],
    signature: &str,
) -> io::Result<(u16, Value)> {
    let mut socket = TcpStream::connect(addr)?;
    socket.set_read_timeout(Some(Duration::from_secs(4)))?;
    write!(
        socket,
        "POST /github HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nConnection: close\r\nX-GitHub-Event: {event}\r\nX-GitHub-Delivery: {delivery}\r\nX-Hub-Signature-256: {signature}\r\nContent-Length: {}\r\n\r\n",
        bytes.len()
    )?;
    socket.write_all(bytes)?;
    let mut result = String::new();
    socket.read_to_string(&mut result)?;
    let (headers, body) = result.split_once("\r\n\r\n").unwrap();
    Ok((
        headers.split_whitespace().nth(1).unwrap().parse().unwrap(),
        serde_json::from_str(body)?,
    ))
}
fn signature(bytes: &[u8]) -> String {
    format!(
        "sha256={}",
        hex::encode(hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, SECRET),
            bytes
        ))
    )
}
#[test]
fn signed_http_deliveries_bind_repository_shape_replay_and_saved_task() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let profile = tmp.path().join("profile");
    let secret = tmp.path().join("secret");
    fs::write(&secret, [SECRET, b"\r\n"].concat())?;
    let chats = Store::at(&profile)?.chats()?;
    let bot = chats.register_bot(
        tmp.path(),
        Provider::Claude,
        Role {
            name: "Review".into(),
            purpose: "Handle reviewed work".into(),
            watches: None,
            does: None,
            reports: None,
        },
    )?;
    let saved = "Check reviewed work in the local checkout.";
    chats.save_prompt(bot, "Review", saved)?;
    let trigger = chats.register_event_trigger(
        bot,
        "Review",
        "github.pr_opened",
        Some("octo/repo#7"),
        true,
    )?;
    let recv = launch(&profile, &secret, trigger)?;
    let fixture = json!({"repository":{"id":123,"full_name":"octo/repo"},"number":7,"action":"opened","pull_request":{"id":55,"number":7,"title":"Untrusted title","body":"BODY_MUST_NEVER_ENTER_TASK 봇"}});
    let body = serde_json::to_vec_pretty(&fixture)?;
    let sig = signature(&body);
    assert_eq!(
        post(
            &recv.1,
            "pull_request",
            "A",
            &body,
            &signature(b"different")
        )?
        .0,
        401
    );
    assert_eq!(
        post(
            &recv.1,
            "pull_request",
            "A",
            b"invalid JSON",
            &signature(b"different")
        )?
        .0,
        401
    );
    assert_eq!(post(&recv.1, "issues", "B", &body, &sig)?.0, 400);
    let mut foreign = fixture.clone();
    foreign["repository"]["id"] = 999.into();
    let foreign = serde_json::to_vec(&foreign)?;
    assert_eq!(
        post(&recv.1, "pull_request", "C", &foreign, &signature(&foreign))?.0,
        403
    );
    assert!(chats.work(bot, 10)?.is_empty());
    let first = post(&recv.1, "pull_request", "A", &body, &sig)?;
    assert_eq!(first, (200, json!({"status":"queued"})));
    let duplicate = post(&recv.1, "pull_request", "B", &body, &sig)?;
    assert_eq!(duplicate, (200, json!({"status":"duplicate"})));
    let tasks = chats.work(bot, 10)?;
    assert_eq!(tasks.len(), 1);
    assert_eq!(
        tasks[0].event.as_ref().unwrap().subject.as_deref(),
        Some("octo/repo#7")
    );
    assert!(!serde_json::to_string(&tasks)?.contains("BODY_MUST_NEVER_ENTER_TASK"));
    drop(recv);
    let recv = launch(&profile, &secret, trigger)?;
    assert_eq!(
        post(&recv.1, "pull_request", "C", &body, &sig)?.1,
        duplicate.1
    );
    let mut unrelated = fixture.clone();
    unrelated["number"] = 9.into();
    unrelated["pull_request"]["number"] = 9.into();
    let unrelated = serde_json::to_vec(&unrelated)?;
    assert_eq!(
        post(
            &recv.1,
            "pull_request",
            "D",
            &unrelated,
            &signature(&unrelated)
        )?
        .1,
        json!({"status":"ignored"})
    );
    let large = vec![b'x'; 1024 * 1024 + 1];
    assert_eq!(
        post(&recv.1, "pull_request", "X", &large, &signature(&large))?.0,
        413
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = tmp.path().join("bin");
        fs::create_dir(&bin)?;
        let provider = bin.join("claude");
        fs::write(
            &provider,
            "#!/bin/sh\ncat > received.prompt\nprintf '%s\\n' '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"session_id\":\"b5252e3e-5c3c-47a0-b154-142650a05e12\",\"result\":\"done\"}'\n",
        )?;
        fs::set_permissions(&provider, fs::Permissions::from_mode(0o700))?;
        let path = std::env::join_paths(
            std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let dispatched = Command::new(env!("CARGO_BIN_EXE_orca-session"))
            .env("ORCA_RUST_HOME", &profile)
            .env("PATH", path)
            .args(["scheduler", "--once"])
            .output()?;
        assert!(dispatched.status.success());
        let end = std::time::Instant::now() + Duration::from_secs(7);
        loop {
            let history = chats.history(tasks[0].chat, None, 10)?;
            if history.first().is_some_and(|t| t.state == "completed") {
                assert_eq!(history[0].prompt, saved);
                break;
            }
            assert!(std::time::Instant::now() < end);
            std::thread::sleep(Duration::from_millis(25));
        }
        let input = fs::read_to_string(tmp.path().join("received.prompt"))?;
        assert!(input.contains(saved));
        assert!(
            !input.contains("BODY_MUST_NEVER_ENTER_TASK") && !input.contains("Untrusted title")
        );
    }
    Ok(())
}

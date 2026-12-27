//! What a scripted agent has said so far can be followed, and only whole messages are in the turn.
#![cfg(unix)]
use ruca_sessions::{
    Store, Uuid,
    chat::{Provider, Turn, live::Reader},
};
use std::{
    env, fs, io, iter,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[path = "fixtures/program.rs"]
mod program;

const RECORDING: &str = include_str!("fixtures/opencode-run-1.19.6.jsonl");
/// Writes its reply in halves, and waits before the second one for a file.
const CLAUDE: &str = r#"#!/bin/sh -f
prompt=$(/bin/cat)
s='"session_id":"11111111-1111-4111-8111-111111111111"'
case "$prompt $*" in
  old*--include-partial-messages*) echo "error: unknown option '--include-partial-messages'" >&2; exit 1 ;;
  old*) echo '{"type":"assistant",'$s',"message":{"id":"m1","content":[{"type":"text","text":"All at once"}]}}'
    echo '{"type":"result","subtype":"success","is_error":false,'$s',"result":"All at once"}'; exit ;;
esac
event() { echo '{"type":"stream_event",'$s',"parent_tool_use_id":null,"event":'"$1"'}'; }
text() { event '{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"'"$1"'"}}'; }
begin() {
  event '{"type":"message_start","message":{"id":"'$1'","role":"assistant","content":[]}}'
  event '{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}'
}
whole() {
  echo '{"type":"assistant",'$s',"parent_tool_use_id":null,"message":{"id":"'$1'","role":"assistant","content":[{"type":"text","text":"'"$2"'"}]}}'
  event '{"type":"content_block_stop","index":0}'
  event '{"type":"message_stop"}'
}
begin m1; text 'One **who'; text 'le**'; whole m1 'One **whole**'
begin m2; text 'and ha'
echo "$$ $PPID" > "$prompt.new"; /bin/mv "$prompt.new" "$prompt"
while ! [ -e "$prompt.go" ]; do /bin/sleep 0.05; done
text 'lf'; whole m2 'and half'
echo '{"type":"result","subtype":"success","is_error":false,'$s',"result":"and half"}'
"#;

/// Says all of its first message, and then breaks off in the next.
const GEMINI: &str = r#"#!/bin/sh
echo $PPID > worker
case "$*" in *--acp*) exit 1 ;; esac
cat > /dev/null
echo '{"type":"init","session_id":"06bfdde7-a6b2-4dff-8f25-afb7eae5ca80"}'
say() { echo '{"type":"message","role":"assistant","content":"'"$1"'","delta":true}'; }
say 'Let me '; say 'look. '
echo '{"type":"tool_use","tool_id":"t","tool_name":"read_file","parameters":{"file_path":"a"}}'
echo '{"type":"tool_result","tool_id":"t","status":"success","output":""}'
say 'Half a '; say 'sentence'
while ! [ -e go ]; do sleep 0.05; done
exit 1
"#;

/// Runs `name` again in a folder of its own, where `program` is all that is installed of an agent.
fn alone(name: &str, program: &str, script: &str) -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    fs::create_dir(dir.join("bin"))?;
    fs::write(dir.join("recording"), RECORDING)?;
    let program = dir.join("bin").join(program);
    fs::write(&program, script)?;
    program::executable(&program)?;
    let path = env::var_os("PATH").unwrap();
    let path = iter::once(dir.join("bin")).chain(env::split_paths(&path));
    let output = Command::new(env::current_exe()?)
        .env("RUCA_LIVE_FIXTURE", "1")
        .env("HOME", &dir)
        .env("CODEX_HOME", dir.join("codex-home"))
        .env("RUCA_HOME", dir.join("profile"))
        .env("PATH", env::join_paths(path).unwrap())
        .current_dir(&dir)
        .args(["--exact", name, "--nocapture"])
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[test]
fn a_reply_is_followed_while_the_turn_has_only_whole_messages() -> io::Result<()> {
    if env::var_os("RUCA_LIVE_FIXTURE").is_some() {
        return claude();
    }
    let name = "a_reply_is_followed_while_the_turn_has_only_whole_messages";
    alone(name, "claude", CLAUDE)
}

#[test]
fn codex_tells_of_its_words_and_of_what_its_command_prints() -> io::Result<()> {
    if env::var_os("RUCA_LIVE_FIXTURE").is_some() {
        return with_a_command(Provider::Codex);
    }
    let name = "codex_tells_of_its_words_and_of_what_its_command_prints";
    alone(name, "codex", include_str!("fixtures/codex-provider.py"))
}

#[test]
fn opencode_tells_of_its_words_and_of_what_its_command_prints() -> io::Result<()> {
    if env::var_os("RUCA_LIVE_FIXTURE").is_some() {
        return with_a_command(Provider::OpenCode);
    }
    let name = "opencode_tells_of_its_words_and_of_what_its_command_prints";
    alone(name, "opencode", include_str!("fixtures/opencode-1.py"))
}

#[test]
fn what_gemini_had_not_finished_is_kept_however_its_turn_ends() -> io::Result<()> {
    if env::var_os("RUCA_LIVE_FIXTURE").is_some() {
        return cut_off(Provider::Gemini);
    }
    let name = "what_gemini_had_not_finished_is_kept_however_its_turn_ends";
    alone(name, "gemini", include_str!("fixtures/gemini.py"))?;
    // Without its protocol, too.
    alone(name, "gemini", GEMINI)
}

#[test]
fn what_copilot_had_not_finished_is_kept_however_its_turn_ends() -> io::Result<()> {
    if env::var_os("RUCA_LIVE_FIXTURE").is_some() {
        return cut_off(Provider::Copilot);
    }
    let name = "what_copilot_had_not_finished_is_kept_however_its_turn_ends";
    alone(name, "copilot", include_str!("fixtures/copilot.py"))
}

/// These send their words without telling where a message ends. Whoever reads the answer alone
/// gets all of them once the turn is over, also if its worker died.
fn cut_off(provider: Provider) -> io::Result<()> {
    let dir = env::current_dir()?;
    let store = Store::at(&dir.join("profile"))?;
    let chats = store.chats()?;
    for died in [false, true] {
        let _ = fs::remove_file("go");
        let id = chats.create(&dir, provider)?;
        chats.send(id, "breaks", Path::new(env!("CARGO_BIN_EXE_ruca-session")))?;
        let last = || io::Result::Ok(chats.history(id, None, 1)?.pop().unwrap());
        let mut reader = Reader::new(&store, last()?.session);
        let whole = until("the half", || {
            reader.read();
            let turn = last()?;
            assert!(at_work(&turn), "{:?}", turn.error);
            assert!(!turn.answer.contains("Half"));
            let reply = reader.live().reply(&turn.answer).unwrap_or_default();
            let there = !turn.answer.is_empty() && reply.ends_with("Half a sentence");
            Ok(there.then_some(turn.answer))
        })?;
        if died {
            let worker = fs::read_to_string("worker")?.trim().parse().unwrap();
            assert_eq!(unsafe { libc::kill(worker, libc::SIGKILL) }, 0);
        }
        fs::write("go", "")?;
        let turn = until(
            "its end",
            || Ok(Some(last()?).filter(|turn| !at_work(turn))),
        )?;
        let state = if died { "interrupted" } else { "failed" };
        assert_eq!(turn.state, state, "{:?}", turn.error);
        let half = turn.answer.strip_prefix(&whole).map(str::trim);
        assert_eq!(half, Some("Half a sentence"));
        // Once, and known as what it is.
        assert_eq!(last()?.answer, turn.answer);
        reader.read();
        assert!(reader.live().cut(&turn.answer));
        assert_eq!(reader.live().reply(&turn.answer), None);
    }
    Ok(())
}

/// A message is half written while the command before it prints.
fn with_a_command(provider: Provider) -> io::Result<()> {
    let dir = env::current_dir()?;
    let chats = Store::at(&dir.join("profile"))?.chats()?.attended();
    let id = chats.create(&dir, provider)?;
    chats.set_permission(id, Some("ask"))?;
    chats.send(id, "live", Path::new(env!("CARGO_BIN_EXE_ruca-session")))?;
    let last = || io::Result::Ok(chats.history(id, None, 1)?.pop().unwrap());
    let mut reader = Reader::new(&Store::at(&dir.join("profile"))?, last()?.session);
    until("the first half", || {
        reader.read();
        let turn = last()?;
        assert!(at_work(&turn) && turn.answer.is_empty(), "{:?}", turn.error);
        let Some(step) = turn.steps.first() else {
            return Ok(None);
        };
        assert_eq!((&*step.action, &*step.target), ("Ran", "make"));
        assert_eq!((&step.output, step.ended_ms), (&None, None));
        let shown = reader.live().step(step).and_then(|step| step.output);
        let reply = reader.live().reply("");
        let both = (reply.as_deref(), shown.as_deref()) == (Some("Building **i"), Some("built a"));
        Ok(both.then_some(()))
    })?;
    fs::write("go", "")?;
    let turn = until(
        "its end",
        || Ok(Some(last()?).filter(|turn| !at_work(turn))),
    )?;
    assert_eq!(turn.state, "completed", "{:?}", turn.error);
    let answer = match provider {
        Provider::Codex => "Building **it**\n\ndone",
        _ => "Building **it**\ndone",
    };
    assert_eq!(turn.answer, answer);
    assert_eq!(turn.steps.len(), 1);
    // The command began before the words were whole.
    assert_eq!(turn.steps[0].after(), Some(0));
    assert_eq!(turn.steps[0].output.as_deref(), Some("built a\nbuilt b"));
    Ok(())
}

/// A turn waits for a moment until its worker is there.
fn at_work(turn: &Turn) -> bool {
    ["queued", "running"].contains(&&*turn.state)
}

fn until<T>(what: &str, mut ready: impl FnMut() -> io::Result<Option<T>>) -> io::Result<T> {
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        if let Some(value) = ready()? {
            return Ok(value);
        }
        assert!(Instant::now() < end, "still waiting: {what}");
        thread::sleep(Duration::from_millis(30));
    }
}

fn claude() -> io::Result<()> {
    let dir = env::current_dir()?;
    let store = Store::at(&dir.join("profile"))?;
    let worker = Path::new(env!("CARGO_BIN_EXE_ruca-session"));
    let last =
        |id: Uuid| -> io::Result<Turn> { Ok(store.chats()?.history(id, None, 1)?.pop().unwrap()) };
    let file = |turn: &Turn| {
        let session = dir.join("profile/sessions").join(turn.session.to_string());
        session.join("live")
    };
    // Up to where the second message is half there.
    let start = |name: &str| -> io::Result<(Uuid, [i32; 2], Reader)> {
        let id = store.chats()?.create(&dir, Provider::Claude)?;
        store.chats()?.send(id, name, worker)?;
        let pids = until(name, || Ok(fs::read_to_string(dir.join(name)).ok()))?;
        let mut pids = pids.split_whitespace().map(|p| p.parse().unwrap());
        let mut reader = Reader::new(&store, last(id)?.session);
        until("the first half", || {
            reader.read();
            let turn = last(id)?;
            // What is whole is in the turn, and nothing else ever is.
            assert!(["", "One **whole**"].contains(&&*turn.answer));
            let reply = reader.live().reply(&turn.answer);
            Ok((reply.as_deref() == Some("One **whole**\n\nand ha")).then_some(()))
        })?;
        assert_eq!(last(id)?.answer, "One **whole**");
        Ok((id, [pids.next().unwrap(), pids.next().unwrap()], reader))
    };
    let ended = |id: Uuid| {
        until("its end", || {
            let turn = last(id)?;
            Ok((!at_work(&turn)).then_some(turn))
        })
    };

    let (id, _, _) = start("whole")?;
    let turn = last(id)?;
    let mode = fs::metadata(file(&turn))?.permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    fs::write("whole.go", "")?;
    let turn = ended(id)?;
    assert_eq!(
        (&*turn.state, &*turn.answer),
        ("completed", "One **whole**\n\nand half")
    );
    until("the file to go", || {
        Ok((!file(&turn).exists()).then_some(()))
    })?;

    // However it breaks off, the half is no answer, and is still there to be shown.
    let kill = |pid: i32, signal| assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
    for how in ["stopped", "crashed", "worker"] {
        let (id, [agent, its_worker], _) = start(how)?;
        match how {
            "stopped" => drop(store.chats()?.cancel(id)?),
            "crashed" => kill(agent, libc::SIGKILL),
            _ => kill(its_worker, libc::SIGKILL),
        }
        let turn = ended(id)?;
        assert_eq!(turn.answer, "One **whole**", "{how}: {}", turn.state);
        assert_ne!(turn.state, "completed");
        let mut reader = Reader::new(&store, turn.session);
        reader.read();
        let reply = reader.live().reply(&turn.answer);
        assert_eq!(reply.as_deref(), Some("One **whole**\n\nand ha"), "{how}");
    }

    // One before the option for partial messages says each when it is whole.
    let id = store.chats()?.create(&dir, Provider::Claude)?;
    store.chats()?.send(id, "old", worker)?;
    let turn = ended(id)?;
    assert_eq!((&*turn.state, &*turn.answer), ("completed", "All at once"));
    assert!(turn.error.is_none());
    Ok(())
}

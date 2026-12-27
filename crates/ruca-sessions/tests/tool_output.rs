//! A real turn of a scripted Claude with a long output, through the worker and the database.
#![cfg(unix)]
use ruca_sessions::{
    Store, Uuid,
    chat::{Provider, Turn, retries::Cause, steps::cut},
};
use std::{
    env, fs, io,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    thread,
    time::{Duration, Instant},
};

#[path = "fixtures/program.rs"]
mod program;

const NAME: &str = "a_long_output_is_kept_whole_and_a_wait_shows_until_the_turn_goes_on";

#[test]
fn a_long_output_is_kept_whole_and_a_wait_shows_until_the_turn_goes_on() -> io::Result<()> {
    if env::var_os("RUCA_OUTPUT_FIXTURE").is_some() {
        return exercise();
    }
    let root = tempfile::tempdir()?;
    let dir = root.path().canonicalize()?;
    let claude = dir.join("claude");
    // Its answers as Claude 2.1.358 gives them: a long output lies in a file of its own.
    fs::write(
        &claude,
        r#"#!/bin/sh
/bin/cat > /dev/null
id=11111111-1111-4111-8111-111111111111
s='"session_id":"'$id'","parent_tool_use_id":null'
say() { printf '%s\n' "$1"; }
there() { while [ ! -e "$1" ]; do /bin/sleep 0.05; done; }
say '{"type":"system","subtype":"api_retry","attempt":1,"max_retries":10,"retry_delay_ms":60000,"error_status":529,"error":"overloaded","session_id":"'$id'"}'
there again
say '{"type":"stream_event","event":{"type":"message_start"},'$s'}'
there go
for call in a b; do
  say '{"type":"assistant",'$s',"message":{"content":[{"type":"text","text":"Step '$call'"},{"type":"tool_use","id":"'$call'","name":"Bash","input":{"command":"make"}}]}}'
done
file=$HOME/.claude/projects/-work/$id/tool-results/b1.txt
say '{"type":"user",'$s',"message":{"content":[{"type":"tool_result","tool_use_id":"a","content":"<persisted-output>\nOutput too large (223.5KB). Full output saved to: '"$file"'\n\nPreview (first 2KB):\n1\n...\n</persisted-output>"}]}}'
say '{"type":"user",'$s',"message":{"content":[{"type":"tool_result","tool_use_id":"b","is_error":true,"content":"'"$(/bin/cat told)"'"}]}}'
say '{"type":"result","subtype":"success","is_error":false,'$s',"result":"done"}'
"#,
    )?;
    program::executable(&claude)?;
    let output = Command::new(env::current_exe()?)
        .env_clear()
        .env("RUCA_OUTPUT_FIXTURE", "1")
        .env("HOME", &dir)
        .env("RUCA_HOME", dir.join("profile"))
        .env("PATH", &dir)
        .current_dir(&dir)
        .args(["--exact", NAME, "--nocapture"])
        .output()?;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn exercise() -> io::Result<()> {
    let dir = env::current_dir()?;
    let lines: String = (1..=40_000).map(|n| format!("{n}\n")).collect();
    let folder = ".claude/projects/-work/11111111-1111-4111-8111-111111111111/tool-results";
    fs::create_dir_all(dir.join(folder))?;
    fs::write(dir.join(folder).join("b1.txt"), format!("{lines}THE END\n"))?;
    let told = format!(
        "{}error: the last line",
        "a line of the build\\n".repeat(500)
    );
    fs::write(dir.join("told"), &told)?;

    let chats = Store::at(&dir.join("profile"))?.chats()?;
    let chat = chats.create(&dir, Provider::Claude)?;
    chats.send(chat, "go", Path::new(env!("CARGO_BIN_EXE_ruca-session")))?;
    let turn = || -> io::Result<Turn> { Ok(chats.history(chat, None, 1)?.pop().unwrap()) };
    let session: Uuid = turn()?.session;
    let until = |ready: &dyn Fn() -> io::Result<bool>| -> io::Result<()> {
        let end = Instant::now() + Duration::from_secs(90);
        while !ready()? {
            assert!(Instant::now() < end, "timed out: {:?}", turn()?);
            thread::sleep(Duration::from_millis(30));
        }
        Ok(())
    };
    until(&|| Ok(chats.turn_retry(session)?.is_some()))?;
    let retry = chats.turn_retry(session)?.unwrap();
    assert_eq!(
        (retry.cause, retry.tries),
        (Cause::ServerBusy, Some((1, 10)))
    );
    assert!(retry.next_ms.unwrap() > turn()?.created_ms + 59_000);
    fs::write("again", "")?;
    until(&|| Ok(chats.turn_retry(session)?.is_none()))?;
    assert_eq!(turn()?.state, "running");
    fs::write("go", "")?;
    until(&|| Ok(turn()?.state != "running"))?;

    let turn = turn()?;
    let answer = "Step a\n\nStep b\n\ndone";
    assert_eq!((&*turn.state, &*turn.answer), ("completed", answer));
    // Each call stands after the words before it.
    let places: Vec<_> = turn.steps.iter().map(|step| step.after()).collect();
    assert_eq!(
        places,
        [Some("Step a".len()), Some("Step a\n\nStep b".len())]
    );
    let [saved, failed] = &turn.steps[..] else {
        panic!("{turn:?}")
    };
    for step in [saved, failed] {
        assert!(step.whole && cut(step.output.as_deref().unwrap()));
    }
    assert!(saved.output.as_deref().unwrap().starts_with("1\n2\n3\n"));
    let all = |id: &str| chats.tool_output(session, id).map(Option::unwrap);
    assert_eq!(all("a")?.start, format!("{lines}THE END"));
    assert_eq!(all("b")?.start, told.replace("\\n", "\n"));
    assert!(failed.failed);
    // It lies in the database alone, in a folder that only its owner can open.
    let folder = dir.join("profile/sessions");
    assert_eq!(fs::metadata(folder)?.permissions().mode() & 0o077, 0);
    Ok(())
}

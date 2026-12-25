//! An agent runs the commands that a message names for the chat and the terminal it mentions.
#![cfg(unix)]
use ruca_sessions::{
    Store,
    chat::{
        Provider,
        mentions::{Mention, Target},
    },
};
use std::{fs, os::unix::fs::PermissionsExt, process::Command, thread, time::Duration};

#[test]
fn the_named_commands_read_from_a_turn_even_where_nothing_may_be_written() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir(root.join("bin")).unwrap();
    // As strict as the sandbox Codex runs a command in. Elsewhere there is none to try.
    let jail = root.join("read-only.sb");
    fs::write(&jail, "(version 1)(allow default)(deny file-write*)").unwrap();
    let within = if cfg!(target_os = "macos") {
        format!("/usr/bin/sandbox-exec -f {}", jail.display())
    } else {
        String::new()
    };
    let claude = root.join("bin/claude");
    fs::write(
        &claude,
        r#"#!/bin/sh
sed -n 's/^\[Ruca .*`\(.*\)`, newest last.*/\1/p' | while read -r line || [ -n "$line" ]; do
    $WITHIN sh -c "$line" </dev/null >>"$HOME/read" 2>&1
    echo "exit $?" >>"$HOME/read"
done
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"e518e93e-8598-42f3-91aa-8a04f1b490f7","result":"The parser is fixed"}\n'
"#,
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let exe = env!("CARGO_BIN_EXE_ruca-session");
    let store = Store::at(&root.join("profile")).unwrap();
    let chats = store.chats().unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(exe)
            .current_dir(&root)
            .env("PATH", format!("{}/bin:/usr/bin:/bin", root.display()))
            .env("HOME", &root)
            .env("RUCA_HOME", root.join("profile"))
            .env("WITHIN", &within)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let ask = |chat: ruca_sessions::Uuid, prompt: &str| {
        run(&[
            "chat",
            "send",
            &chat.to_string(),
            "--wait",
            "--prompt",
            prompt,
        ])
    };
    let other = chats.create(&root, Provider::Claude).unwrap();
    ask(other, "Fix the parser");
    let shell = ["/bin/sh", "-c", "echo said in the pane; exec sleep 120"].map(Into::into);
    let pane = store.start(&root, &shell, exe.as_ref()).unwrap();
    while !String::from_utf8_lossy(&pane.transcript().unwrap()).contains("said in the pane") {
        thread::sleep(Duration::from_millis(20));
    }

    let mentions = [Target::Chat(other), Target::Terminal(pane.id())]
        .map(|target| Mention::new("X", target, exe).unwrap());
    let notes = chats.mention_notes(&root, &mentions).unwrap();
    let own = chats.create(&root, Provider::Claude).unwrap();
    let printed = ask(own, &format!("See @\"X\"{notes}"));
    let read = fs::read_to_string(root.join("read")).unwrap();
    assert_eq!(read.matches("exit 0").count(), 2, "{read}");
    assert!(read.contains("The parser is fixed"), "{read}");
    assert!(read.contains("said in the pane"), "{read}");
    // Nothing was sent to either of them.
    assert_eq!(chats.history(other, None, 5).unwrap().len(), 1);
    assert!(chats.queue_list(other).unwrap().is_empty());

    // A bot's task goes by the words of the message alone.
    let bot = [
        "--name",
        "Bot",
        "--purpose",
        "Test",
        "--cwd",
        ".",
        "--provider",
        "claude",
    ];
    let bot = run(&[&["bot", "register"][..], &bot].concat());
    let prompt = format!("See @\"X\"{notes}");
    run(&["bot", "run", &bot, "--prompt", &prompt, "--wait"]);
    let work = chats.work(bot.parse().unwrap(), 1).unwrap();
    assert_eq!(
        (work[0].title.as_str(), printed.contains("[Ruca ")),
        ("See @\"X\"", false)
    );

    // Ended, it is refused.
    pane.stop().unwrap();
    pane.wait_stopped(std::time::Instant::now() + Duration::from_secs(30))
        .unwrap();
    let gone = chats.mention_notes(&root, &mentions).unwrap_err();
    assert!(gone.to_string().contains("has ended"), "{gone}");
}

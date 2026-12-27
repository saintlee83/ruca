//! An agent gets to a file of its message by the line about it, and may read it there.
#![cfg(unix)]
use ruca_sessions::{Store, chat::Provider};
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn a_turn_may_read_the_file_of_its_message() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir(root.join("bin")).unwrap();
    let claude = root.join("bin/claude");
    fs::write(
        &claude,
        r#"#!/bin/sh
printf '%s\n' "$@" >"$HOME/args"
path=$(sed -n 's/^\[Ruca file .* is at `\(.*\)`\. Open.*/\1/p')
cp "$path" "$HOME/read"
printf '{"type":"result","subtype":"success","is_error":false,"session_id":"e518e93e-8598-42f3-91aa-8a04f1b490f7","result":"Read"}\n'
"#,
    )
    .unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o700)).unwrap();
    let store = Store::at(&root.join("profile")).unwrap();
    let chats = store.chats().unwrap();
    let chat = chats.create(&root, Provider::Claude).unwrap();
    let bytes = b"PK\x03\x04\0\xff";
    let command = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .current_dir(&root)
            .env("PATH", format!("{}/bin:/usr/bin:/bin", root.display()))
            .env("HOME", &root)
            .env("RUCA_HOME", root.join("profile"))
            .args(args)
            .output()
            .unwrap()
    };
    let run = |args: &[&str]| {
        let output = command(args);
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let own = chat.to_string();
    let book = root.join("my book.xlsx");
    fs::write(&book, bytes).unwrap();
    run(&["chat", "attachment", "upload", &own, book.to_str().unwrap()]);
    let id = chats.attachments(chat).unwrap()[0].id.to_string();
    let send = [
        "chat",
        "send",
        &own,
        "--wait",
        "--prompt",
        "Sum it",
        "--attach-file",
    ];
    let printed = run(&[&send[..], &[&id]].concat());
    let sent = chats.history(chat, None, 1).unwrap().remove(0).prompt;
    let line = sent.strip_prefix("Sum it").unwrap().to_owned();
    let history = run(&["chat", "history", &own]);
    for printed in [printed, history] {
        assert!(printed.contains("\"Sum it\""), "{printed}");
        assert!(!printed.contains("[Ruca "), "{printed}");
    }
    // One of only a file is not empty, and an edit of what is printed keeps the file.
    let add = [
        "chat",
        "queue",
        "add",
        &own,
        "--prompt",
        "",
        "--attach-file",
    ];
    run(&[&add[..], &[&id]].concat());
    let queued = chats.queue_list(chat).unwrap().remove(0).id.to_string();
    let listed = run(&["chat", "queue", "list", &own]);
    assert!(listed.contains("\"my book.xlsx\""), "{listed}");
    let edit = ["chat", "queue", "edit", &own, &queued, "--revision", "1"];
    run(&[&edit[..], &["--prompt", "Sum it again"]].concat());
    let edited = chats.queue_list(chat).unwrap().remove(0).prompt;
    assert_eq!(edited, format!("Sum it again{line}"));
    assert_eq!(fs::read(root.join("read")).unwrap(), bytes);
    let args = fs::read_to_string(root.join("args")).unwrap();
    let folder = root
        .join("profile/sessions/chat-files")
        .join(chat.to_string());
    let rule = format!("--allowedTools\nRead(/{}/**)\n--", folder.display());
    assert!(args.contains(&rule), "{args}");
    let listed = chats.list().unwrap();
    assert_eq!(listed[0].title.as_deref(), Some("Sum it"));

    // One of another chat is not sent, and neither is the message.
    let other = chats.create(&root, Provider::Claude).unwrap().to_string();
    let refused = command(&[
        "chat",
        "send",
        &other,
        "--prompt",
        "Hi",
        "--attach-file",
        &id,
    ]);
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && said.contains("Unknown attachment"),
        "{said}"
    );
    assert_eq!(chats.list().unwrap().len(), 2);
    // Nobody writes to this pipe, and nothing waits for that.
    let pipe = root.join("pipe");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let refused = command(&["chat", "attachment", "upload", &own, pipe.to_str().unwrap()]);
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && said.contains("regular"),
        "{said}"
    );
    // This one has more in it than it says, like a file that grows while it is read.
    #[cfg(target_os = "linux")]
    {
        let refused = command(&["chat", "attachment", "upload", &own, "/proc/version"]);
        let said = String::from_utf8_lossy(&refused.stderr);
        assert!(said.contains("changed while it was stored"), "{said}");
        assert_eq!(chats.attachments(chat).unwrap().len(), 1);
    }
}

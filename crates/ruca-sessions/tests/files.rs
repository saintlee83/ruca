//! An agent gets to a file of its message by the line about it, and may read it there.
#![cfg(unix)]
use ruca_sessions::{
    Store,
    chat::{Provider, files},
};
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
    let id = chats
        .attachment_start(chat, "my book.xlsx", bytes.len() as u64, None)
        .unwrap()
        .id;
    chats.attachment_append(chat, id, 0, bytes).unwrap();
    chats.attachment_commit(chat, id).unwrap();
    let file = chats.lay_file(chat, id).unwrap();
    let run = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
            .current_dir(&root)
            .env("PATH", format!("{}/bin:/usr/bin:/bin", root.display()))
            .env("HOME", &root)
            .env("RUCA_HOME", root.join("profile"))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let own = chat.to_string();
    let line = files::notes(std::slice::from_ref(&file));
    let sent = format!("Sum it{line}");
    let printed = run(&["chat", "send", &own, "--wait", "--prompt", &sent]);
    let history = run(&["chat", "history", &own]);
    for printed in [printed, history] {
        assert!(printed.contains("\"Sum it\""), "{printed}");
        assert!(!printed.contains("[Ruca "), "{printed}");
    }
    // One of only a file is not empty, and an edit of what is printed keeps the file.
    let queued = chats.queue_add(chat, line.clone()).unwrap().id.to_string();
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
}

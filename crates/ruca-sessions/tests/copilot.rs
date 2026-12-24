//! Copilot turns through the detached worker and the database, with an offline stand-in.
#![cfg(unix)]
use ruca_sessions::{
    Store, Uuid,
    chat::{Chats, Provider, Turn},
};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

fn cli(root: &Path, args: &[&str]) {
    let path = std::env::join_paths(
        std::iter::once(root.join("bin"))
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_ruca-session"))
        .current_dir(root.join("work"))
        .env("PATH", path)
        .env("HOME", root)
        .env("RUCA_HOME", root.join("profile"))
        .env("COPILOT_ALLOW_ALL", "1")
        .arg("chat")
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
}

// macOS checks a new script before its first run, which can take many seconds.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(90);
    while !done() {
        assert!(Instant::now() < end, "still waiting: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn settled(chats: &Chats, chat: Uuid) -> Turn {
    let last = || chats.history(chat, None, 1).unwrap().pop().unwrap();
    until("the turn ends", || {
        !matches!(last().state.as_str(), "queued" | "running")
    });
    last()
}

#[test]
fn a_conversation_goes_on_in_the_same_session_in_the_mode_chosen() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("work")).unwrap();
    fs::create_dir(root.join("bin")).unwrap();
    let copilot = root.join("bin/copilot");
    fs::write(&copilot, include_bytes!("fixtures/copilot.py")).unwrap();
    fs::set_permissions(&copilot, fs::Permissions::from_mode(0o700)).unwrap();
    let chats = Store::at(&root.join("profile")).unwrap().chats().unwrap();
    let chat = chats.create(&root.join("work"), Provider::Copilot).unwrap();
    let id = chat.to_string();
    let send = |prompt: &str| cli(root, &["send", &id, "--prompt", prompt]);

    // Nothing was said, so there is no session to go on with.
    send("sign in");
    let turn = settled(&chats, chat);
    assert_eq!(turn.state, "failed", "{turn:?}");
    assert!(format!("{turn:?}").contains("copilot login"), "{turn:?}");
    assert_eq!(chats.thread(chat).unwrap(), None);

    send("first");
    let turn = settled(&chats, chat);
    assert_eq!(turn.state, "completed", "{turn:?}");
    assert_eq!(turn.answer, "new off\n\nfirst no");
    let step = &turn.steps[0];
    assert_eq!(
        (step.action.as_str(), step.target.as_str()),
        ("Read", "a.rs")
    );
    assert_eq!(step.output.as_deref(), Some("seen"));
    let [shot] = step.returned[..] else {
        panic!("{step:?}")
    };
    let (name, kind, _) = chats.attachment_preview(chat, shot, u64::MAX).unwrap();
    assert_eq!((&*name, kind), ("Tool image.png", "image/png"));

    assert!(chats.set_permission(chat, Some("accept-edits")).is_err());
    chats.set_permission(chat, Some("full-access")).unwrap();
    send("second");
    let turn = settled(&chats, chat);
    assert_eq!(turn.answer, "loaded on\n\nsecond no", "{turn:?}");

    send("wait");
    let waiting = root.join("work/waiting");
    until("the turn runs", || {
        fs::read_to_string(&waiting).is_ok_and(|pid| !pid.is_empty())
    });
    cli(root, &["cancel", &id]);
    let turn = settled(&chats, chat);
    assert_eq!(turn.state, "interrupted", "{turn:?}");
    let pid = fs::read_to_string(&waiting).unwrap();
    until("Copilot has ended", || {
        !Command::new("/bin/kill")
            .args(["-0", &pid])
            .output()
            .unwrap()
            .status
            .success()
    });
}

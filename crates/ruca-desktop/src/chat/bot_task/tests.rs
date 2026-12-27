use super::*;
use ruca_sessions::{
    Store,
    chat::{Provider, bots::Role, files::split},
};

#[test]
fn a_bots_first_message_has_its_files_or_leaves_nothing() -> io::Result<()> {
    // The store looks for the agent on PATH, which a test cannot set for its own process.
    if std::env::var_os("RUCA_BOT_TASK_TEST").is_none() {
        let bin = tempfile::tempdir()?;
        std::os::unix::fs::symlink("/usr/bin/false", bin.path().join("codex"))?;
        let name = "chat::bot_task::tests::a_bots_first_message_has_its_files_or_leaves_nothing";
        let child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", name])
            .env("PATH", bin.path())
            .env("HOME", bin.path())
            .env("RUCA_BOT_TASK_TEST", "1")
            .status()?;
        assert!(child.success());
        return Ok(());
    }
    let root = tempfile::tempdir()?;
    let chats = Store::at(&root.path().join("profile"))?.chats()?;
    let role = Role {
        name: "Sage".into(),
        purpose: "Reads files".into(),
        watches: None,
        does: None,
        reports: None,
    };
    let bot = chats.register_bot(root.path(), Provider::Codex, role)?;
    let file = File {
        name: "report.pdf".into(),
        bytes: b"%PDF\0".as_slice().into(),
        existing: 0,
    };
    let go = |worker: &Path| {
        let copies = ("", vec![file.clone()]);
        send(&chats, bot, String::new(), copies, vec![], worker)
    };
    let laid = root.path().join("profile/sessions/chat-files");
    // The worker is not there: neither a task nor a file stays for a message that was not sent.
    assert!(go(&root.path().join("none")).is_err());
    assert!(chats.work(bot, 10)?.is_empty() && chats.list()?.is_empty());
    assert_eq!(std::fs::read_dir(&laid)?.count(), 0);

    // This one was sent, and its agent then does not start.
    assert!(go(root.path()).is_err());
    let chat = chats.list()?.remove(0).id;
    assert_eq!(chats.work(bot, 10)?[0].title, "report.pdf");
    let turn = chats.history(chat, None, 1)?.remove(0);
    let (words, files) = split(&turn.prompt);
    assert_eq!((words, files.len()), ("", 1));
    assert_eq!(std::fs::read(&files[0].path)?, b"%PDF\0");
    Ok(())
}

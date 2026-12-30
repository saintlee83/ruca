//! Copilot turns through the detached worker and the database, with an offline stand-in.
#![cfg(unix)]
use ruca_sessions::{
    Store, Uuid,
    chat::{Chats, Provider, Turn, codex::Selection, model_list::Program},
};
use std::{
    fs,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

#[path = "fixtures/program.rs"]
mod program;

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
    program::executable(&copilot).unwrap();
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

    chats.set_permission(chat, Some("assisted")).unwrap();
    let measure = || {
        send("measure");
        let turn = settled(&chats, chat);
        // Requests the agent did not approve itself still need a decision.
        assert_eq!(turn.answer, "loaded auto\n\nmeasure no", "{turn:?}");
        let usage = chats.context_usage(chat).unwrap().unwrap();
        assert_eq!((usage.used, usage.window), (4000, 128000));
    };
    measure();
    send("unmeasured");
    assert_eq!(settled(&chats, chat).state, "completed");
    assert_eq!(chats.context_usage(chat).unwrap(), None);
    // Both a provider error and a locally interrupted response can end the
    // next prompt without reporting any new context measurement.
    measure();
    send("quota");
    assert_eq!(settled(&chats, chat).state, "failed");
    assert_eq!(chats.context_usage(chat).unwrap(), None);
    let limit = chats.usage_limit(chat).unwrap().unwrap();
    assert!(limit.resumable && limit.resets_ms.is_none());
    assert!(chats.schedule_after_limit(&limit, true).is_err());
    measure();
    send("changes permissions");
    let failed = settled(&chats, chat);
    assert_eq!(failed.state, "failed");
    assert!(failed.error.unwrap().contains("changed its permissions"));
    assert_eq!(chats.context_usage(chat).unwrap(), None);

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

#[test]
fn the_model_and_effort_chosen_are_set_before_each_message() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("work")).unwrap();
    fs::create_dir(root.join("bin")).unwrap();
    let copilot = root.join("bin/copilot");
    fs::write(&copilot, include_bytes!("fixtures/copilot.py")).unwrap();
    program::executable(&copilot).unwrap();
    let chats = Store::at(&root.join("profile")).unwrap().chats().unwrap();
    let chat = chats.create(&root.join("work"), Provider::Copilot).unwrap();
    let send = |prompt: &str| {
        cli(root, &["send", &chat.to_string(), "--prompt", prompt]);
        settled(&chats, chat)
    };
    let choose = |model: &str| chats.options(chat, Some(Some(model.into())), None).unwrap();
    let ran = || fs::read_to_string(root.join("work/ran")).unwrap_or_default();

    // Typed, and not one Copilot offers: nothing is sent, on any model.
    choose("typed");
    let turn = send("one");
    assert_eq!(turn.state, "failed", "{turn:?}");
    assert!(format!("{turn:?}").contains("does not offer the model typed"));
    assert_eq!(ran(), "");
    // No session is kept, so its own default can come back.
    chats.options(chat, Some(None), None).unwrap();
    assert_eq!(send("two").state, "completed");

    let program = Program {
        executable: copilot,
        env: vec![("COPILOT_HOME".into(), root.to_str().unwrap().into())],
    };
    let models = chats
        .agent_models(Provider::Copilot, Some(&program), None)
        .unwrap();
    assert_eq!(models[1], ("deep".into(), "Deep".into()));
    let efforts = chats.copilot_efforts(Some(&program), "deep").unwrap();
    assert_eq!(efforts[1].0, "high");
    choose("deep");
    let pick = |effort: Option<&str>| Selection {
        model: Some("deep".into()),
        effort: effort.map(str::to_owned),
        fast: false,
    };
    chats.pick_effort(chat, &pick(Some("high"))).unwrap();
    // Read again as after a restart, and set again in a session that opens on its default.
    let again = Store::at(&root.join("profile")).unwrap().chats().unwrap();
    let options = again.options(chat, None, None).unwrap();
    assert_eq!(options.model.as_deref(), Some("deep"));
    assert_eq!(options.reasoning_effort.as_deref(), Some("high"));
    for prompt in ["three", "four"] {
        assert_eq!(send(prompt).state, "completed");
    }
    // The session would go on with them, so the default cannot be promised.
    for error in [
        chats.options(chat, Some(None), None).map(drop),
        chats.pick_effort(chat, &pick(None)),
    ] {
        assert!(error.unwrap_err().to_string().contains("/clear"));
    }

    for (model, said) in [
        ("gone", "is not available"),
        ("swap", "did not confirm its model"),
    ] {
        choose(model);
        let turn = send("never");
        assert_eq!(turn.state, "failed", "{turn:?}");
        assert!(format!("{turn:?}").contains(said), "{turn:?}");
    }
    assert_eq!(ran(), "two swift low\nthree deep high\nfour deep high\n");
    // Another model does not take the effort over.
    assert_eq!(choose("deep").reasoning_effort, None);
    chats.pick_effort(chat, &pick(Some("max"))).unwrap();
    let turn = send("never");
    assert!(
        format!("{turn:?}").contains("reasoning effort max"),
        "{turn:?}"
    );
}

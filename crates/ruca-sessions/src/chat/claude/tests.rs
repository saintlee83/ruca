use super::*;
use crate::{
    Store,
    chat::{Chats, Provider, codex::Selection},
};
use std::{ffi::OsStr, io};

fn pick(model: Option<&str>, effort: Option<&str>, fast: bool) -> Selection {
    Selection {
        model: model.map(str::to_owned),
        effort: effort.map(str::to_owned),
        fast,
    }
}

/// What a turn is given by a Claude that says `version`.
fn given(pick: Selection, plan: bool, version: &str) -> Vec<String> {
    let mut probe = Command::new("sh");
    probe.args(["-c", "echo \"$0\"", version]);
    let options = Options {
        model: pick.model,
        reasoning_effort: pick.effort,
        fast: pick.fast,
        ..Default::default()
    };
    let mut cmd = Command::new("claude");
    apply(&mut cmd, &options, plan, probe);
    let args: Vec<_> = cmd
        .get_args()
        .map(|arg| arg.to_str().unwrap().to_owned())
        .collect();
    let unset = cmd
        .get_envs()
        .any(|var| var == (OsStr::new(EFFORT_ENV), None));
    assert_eq!(unset, args.iter().any(|arg| arg == "--effort"));
    args
}

#[test]
fn a_turn_is_given_only_what_its_claude_takes_and_one_settings_option() {
    const NOW: &str = "2.1.358 (Claude Code)";
    let high = || pick(None, Some("high"), false);
    assert_eq!(given(high(), false, NOW), ["--effort", "high"]);
    assert_eq!(given(high(), false, "2.1.38"), ["--effort", "high"]);
    // An unknown option would end the turn.
    for old in ["2.1.37 (Claude Code)", "1.0.128", "no version"] {
        assert!(given(high(), false, old).is_empty(), "{old}");
    }
    assert!(given(Selection::default(), false, NOW).is_empty());

    let settings = |pick, plan| {
        let args = given(pick, plan, NOW);
        assert_eq!((args.len(), args[0].as_str()), (2, "--settings"));
        serde_json::from_str::<Value>(&args[1]).unwrap()
    };
    let fast = || pick(Some("fable"), None, true);
    assert_eq!(settings(fast(), false), json!({"fastMode":true}));
    assert_eq!(
        settings(Selection::default(), true),
        json!({"useAutoModeDuringPlan":false})
    );
    assert_eq!(
        settings(fast(), true),
        json!({"useAutoModeDuringPlan":false,"fastMode":true})
    );
    // Claude would take another model than its default to be fast.
    assert!(given(pick(None, None, true), false, NOW).is_empty());
}

#[test]
fn a_turn_does_not_wait_for_a_claude_that_never_says_its_version() {
    let late = |seconds: &str| {
        let mut probe = Command::new("sh");
        probe.args(["-c", "sleep \"$0\"; echo 2.1.358", seconds]);
        probe
    };
    assert_eq!(version(late("0"), PATIENCE), Some((2, 1, 358)));
    assert_eq!(version(late("5"), Duration::from_millis(50)), None);
}

#[test]
fn an_effort_and_the_fast_mode_stay_until_the_model_changes() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let chats = store.chats()?;
    let id = chats.create(root.path(), Provider::Claude)?;
    let stored = |chats: &Chats| -> io::Result<_> {
        let options = chats.stored_options(id)?;
        Ok(pick(
            options.model.as_deref(),
            options.reasoning_effort.as_deref(),
            options.fast,
        ))
    };
    let choose = |model: &str| chats.options(id, Some(Some(model.to_owned())), None);

    // Claude's own default model takes an effort too, but no fast mode.
    let default = pick(None, Some("max"), false);
    chats.pick_effort(id, &default)?;
    assert_eq!(stored(&store.chats()?)?, default);
    assert!(chats.pick_effort(id, &pick(None, None, true)).is_err());
    assert!(
        chats
            .pick_effort(id, &pick(None, Some("ultra"), false))
            .is_err()
    );
    assert_eq!(stored(&chats)?, default);
    choose("fable")?;
    assert_eq!(stored(&chats)?, pick(Some("fable"), None, false));

    let fast = pick(Some("fable"), Some("low"), true);
    chats.pick_effort(id, &fast)?;
    chats.options(id, None, Some(Some("Ship it".into())))?;
    chats.set_permission(id, Some("ask"))?;
    choose("fable")?;
    assert_eq!(stored(&store.chats()?)?, fast);
    // For another model than the picker showed.
    assert!(
        chats
            .pick_effort(id, &pick(Some("opus"), None, true))
            .is_err()
    );
    // An earlier Ruca knows neither, and its change of the model ends both as well.
    for model in ["opus", "fable"] {
        chats
            .db
            .execute(
                "UPDATE chat_options SET model=? WHERE chat=?",
                [model, &id.to_string()],
            )
            .unwrap();
        assert_eq!(stored(&chats)?, pick(Some(model), None, false));
    }
    chats.pick_effort(id, &fast)?;
    choose("opus")?;
    choose("fable")?;
    assert_eq!(stored(&chats)?, pick(Some("fable"), None, false));

    // No other agent has the fast mode.
    let codex = chats.create(root.path(), Provider::Codex)?;
    let sol = pick(Some("gpt-5.6-sol"), None, true);
    assert!(chats.pick_codex(Some(codex), &sol).is_err());
    Ok(())
}

#[test]
fn a_profile_of_an_earlier_ruca_gains_the_fast_mode_and_keeps_its_choices() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let chats = store.chats()?;
    let id = chats.create(root.path(), Provider::Claude)?;
    chats.options(id, Some(Some("fable".into())), None)?;
    for table in ["chat_options", "bot_settings"] {
        chats
            .db
            .execute_batch(&format!(
                "DROP TRIGGER {table}_fast; ALTER TABLE {table} DROP COLUMN fast;"
            ))
            .unwrap();
    }
    drop(chats);
    let chats = store.chats()?;
    assert_eq!(chats.stored_options(id)?.model.as_deref(), Some("fable"));
    chats.pick_effort(id, &pick(Some("fable"), None, true))?;
    assert!(store.chats()?.stored_options(id)?.fast);
    assert!(chats.bots()?.is_empty());
    // Nothing is left to add at the next start, so that one does not wait for who writes.
    chats.db.execute_batch("BEGIN IMMEDIATE").unwrap();
    store.chats()?;
    Ok(())
}

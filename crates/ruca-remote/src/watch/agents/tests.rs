use super::*;
use crate::watch::Options;
use clap::Parser;
use serde_json::json;

#[derive(Parser)]
struct Cli {
    #[command(flatten)]
    watch: Options,
}

#[test]
fn watch_commands_accept_only_a_positive_count_and_a_valid_chat_filter() {
    let id = Uuid::new_v4();
    let opts = Cli::try_parse_from(["watch", "--count", "2", "completions", &id.to_string()])
        .unwrap()
        .watch;
    assert_eq!(opts.count, Some(2));
    assert!(matches!(opts.topic,Topic::Completions{session:Some(selected)} if selected==id));
    let all = Cli::try_parse_from(["watch", "completions"]).unwrap().watch;
    assert!(matches!(all.topic, Topic::Completions { session: None }));
    assert!(matches!(
        Cli::try_parse_from(["watch", "availability"])
            .unwrap()
            .watch
            .topic,
        Topic::Availability
    ));
    assert!(Cli::try_parse_from(["watch", "--count", "0", "availability"]).is_err());
    assert!(Cli::try_parse_from(["watch", "availability", "codex"]).is_err());
    assert!(Cli::try_parse_from(["watch", "completions", "private"]).is_err());
    assert!(
        Feed::of(&Topic::Completions {
            session: Some(Uuid::nil())
        })
        .is_err()
    );
}

#[test]
fn completion_frames_reject_foreign_targets_unknown_verdicts_and_private_fields() {
    let id = Uuid::new_v4();
    let feed = Feed::Completions(Some(id));
    let key = Uuid::new_v4();
    let ready = json!({"type":"ready","subscriptionId":key,"revision":0});
    assert!(feed.validate(&ready, 0).is_ok());
    assert!(feed.validate(&ready, 1).is_err());
    let good = json!({"type":"completion","subscriptionId":key,"revision":1,"completion":{
        "sessionId":id,"turnId":"18","outcome":"success","completedAt":3,
        "scope":{"workspaceId":format!("worktree-{}","x".repeat(32)),"workspaceKind":"folder",
                 "executionHostId":"local","wslDistro":null}
    }});
    assert!(feed.validate(&good, 1).is_ok());
    assert!(feed.validate(&good, 0).is_err());
    assert!(Feed::Availability.validate(&good, 1).is_err());
    for (path, value) in [
        ("/completion/sessionId", json!(Uuid::new_v4())),
        ("/completion/turnId", json!("private")),
        ("/completion/turnId", json!("0")),
        ("/completion/outcome", json!("unknown")),
        ("/completion/completedAt", json!(0)),
        ("/completion/scope/workspaceId", json!("/private/config")),
        ("/completion/scope/executionHostId", json!("runtime:other")),
        ("/subscriptionId", json!(Uuid::nil())),
    ] {
        let mut bad = good.clone();
        *bad.pointer_mut(path).unwrap() = value;
        assert!(feed.validate(&bad, 1).is_err());
    }
    let mut bad = good;
    bad["completion"]["answer"] = json!("private");
    let error = feed.validate(&bad, 1).unwrap_err();
    assert!(!error.to_string().contains("private"));
}

#[test]
fn availability_requires_a_complete_nonduplicated_public_snapshot() {
    let row = json!({"agent":"claude","state":"available","chatProgram":"available"});
    let check = |rows: Value| {
        Feed::Availability.validate(
        &json!({"type":"availability","subscriptionId":Uuid::new_v4(),"revision":0,"agents":rows}),0)
    };
    assert!(check(json!([row])).is_ok());
    assert!(check(json!([row, row])).is_err());
    assert!(check(json!([])).is_err());
    for (field, value) in [
        ("agent", "private"),
        ("chatProgram", "run"),
        ("path", "/private/bin"),
        ("version", "1"),
    ] {
        let mut bad = row.clone();
        bad[field] = json!(value);
        assert!(check(json!([bad])).is_err());
    }
}

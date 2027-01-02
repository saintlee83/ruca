use super::*;
use clap::Parser;
use serde_json::json;

#[derive(Parser)]
struct Cli {
    #[command(flatten)]
    run: Request,
}

#[test]
fn party_open_only_selects_an_existing_chat_or_an_explicit_page() {
    let run = Uuid::new_v4();
    let dispatch = format!("dispatch:{}", Uuid::new_v4());
    let name = run.to_string();
    let args = ["run", "--worktree", "/work", "party-open", &name, &dispatch];
    let read = |extra: &[&str]| {
        Cli::try_parse_from(args.into_iter().chain(extra.iter().copied()))
            .map(|cli| cli.run.into_rpc())
    };
    assert_eq!(
        read(&[]).unwrap(),
        (
            "orchestration.partyOpen",
            Some(json!({"worktree":"/work","run":run,"address":dispatch}))
        )
    );
    assert_eq!(
        read(&["--part", "answer", "--offset", "7"])
            .unwrap()
            .1
            .unwrap(),
        json!({"worktree":"/work","run":run,"address":dispatch,"part":"answer","offset":7})
    );
    for extra in [
        &["--offset", "5"][..],
        &["--part", "error"],
        &["--part", "chat"],
        &["--acknowledge"],
        &["--start"],
    ] {
        assert!(read(extra).is_err());
    }
}

#[test]
fn worker_lifecycle_wire() {
    let id = Uuid::new_v4().to_string();
    let run = Uuid::new_v4().to_string();
    let args = ["run", "--worktree", "/project"];
    let keep = args.into_iter().chain(["worker-keep-open", &id]);
    assert!(Cli::try_parse_from(keep.clone()).is_err());
    for flag in ["true", "false"] {
        let request = Cli::try_parse_from(keep.clone().chain(["--keep", flag]))
            .unwrap()
            .run;
        let (method, params) = request.into_rpc();
        assert_eq!(method, "orchestration.workerKeepOpen");
        assert_eq!(
            params,
            Some(json!({"worktree":"/project","sessionId":id,"keep":flag=="true"}))
        );
    }
    let query = Cli::try_parse_from(args.into_iter().chain(["worker-auto-close", &id]))
        .unwrap()
        .run;
    assert_eq!(
        query.into_rpc(),
        (
            "orchestration.workerAutoClose",
            Some(json!({"worktree":"/project","sessionId":id}))
        )
    );
    for (action, method) in [
        ("worker-retain", "orchestration.workerRetain"),
        ("worker-release", "orchestration.workerRelease"),
        ("worker-abandon", "orchestration.workerAbandon"),
    ] {
        let request = Cli::try_parse_from(args.into_iter().chain([action, &run, &id]))
            .unwrap()
            .run;
        assert_eq!(
            request.into_rpc(),
            (
                method,
                Some(json!({"worktree":"/project","run":run,"dispatch":id}))
            )
        );
        let alias: Command =
            serde_json::from_value(json!({(method):{"run":run,"task":id}})).unwrap();
        assert_eq!(
            alias.rpc(),
            (method, Some(json!({"run":run,"dispatch":id})))
        );
        assert!(
            serde_json::from_value::<Command>(
                json!({(method):{"run":run,"task":id,"dispatch":id}})
            )
            .is_err()
        );
    }
    for bad in [
        json!({"sessionId":id}),
        json!({"sessionId":id,"keep":true,"terminal":"another"}),
        json!({"paneKey":"not-authority","keep":true}),
        json!({"sessionId":id,"keep":"false"}),
    ] {
        assert!(
            serde_json::from_value::<Command>(json!({"orchestration.workerKeepOpen":bad})).is_err()
        );
    }
}

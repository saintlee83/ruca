use super::*;

fn tool(method: &str, params: Value) -> Result<Tool, &'static str> {
    match read(&json!({"method":method,"params":params}))? {
        Wants::Tool(tool) => Ok(tool),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_card_shows_every_field_that_could_grant_something() {
    let asked = json!({"command":"ls","cwd":"/work","environmentId":"box","later":{"power":"all"},
        "networkApprovalContext":{"host":"example.com","protocol":"https"},
        "additionalPermissions":{"network":{"enabled":true,"to":"all"},"later":1,"fileSystem":{
            "read":["/usr"],"write":null,"globScanMaxDepth":3,"entries":[
                {"path":{"type":"path","path":"/usr"},"access":"read"},
                {"path":{"type":"glob_pattern","pattern":"/a/*"},"access":"write"},
                {"path":{"type":"special","value":{"kind":"root"}},"access":"write"}]}}});
    let tool = tool(COMMAND, asked).unwrap();
    assert_eq!(tool.name, "network access");
    let row = |name: &str| {
        let row = tool.input.iter().find(|(key, _)| key == name);
        row.unwrap_or_else(|| panic!("{name}")).1.as_str()
    };
    assert_eq!(row("command"), "ls");
    assert_eq!(row("network"), "example.com (https)");
    assert_eq!(row("environmentId"), "\"box\"");
    assert_eq!(row("later"), r#"{"power":"all"}"#);
    let mut lines: Vec<_> = row("also allows").lines().collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [
            "globScanMaxDepth: 3",
            "later: 1",
            r#"network: {"enabled":true,"to":"all"}"#,
            "read /usr",
            "write /a/*",
            r#"{"access":"write","path":{"type":"special","value":{"kind":"root"}}}"#,
        ]
    );
}

#[test]
fn what_would_grant_more_than_the_card_can_say_is_refused() {
    let command = |more: Value| {
        let mut params = json!({"command":"ls"});
        let fields = more.as_object().unwrap().clone();
        params.as_object_mut().unwrap().extend(fields);
        tool(COMMAND, params)
    };
    assert_eq!(command(json!({})).unwrap().name, "this command");
    let input = command(json!({"kind":"writeStdin"})).unwrap();
    assert_eq!(input.name, "input to a running terminal");
    for bad in [
        json!({"command":null}),
        json!({"kind":"later"}),
        json!({"availableDecisions":["acceptForSession","cancel"]}),
    ] {
        assert!(command(bad).is_err());
    }
    let change = json!([{"path":"a","kind":{"type":"delete"},"diff":""}]);
    let files = |root: Value, changes: &Value| {
        read(&json!({"method":FILES,"params":{"grantRoot":root},"changes":changes}))
    };
    assert!(files(Value::Null, &change).is_ok());
    assert!(files("/work".into(), &change).is_err());
    for unsaid in [
        Value::Null,
        json!([]),
        json!([{"path":"a","kind":{"type":"add"}}]),
    ] {
        assert!(files(Value::Null, &unsaid).is_err());
    }
    let none = json!({"permissions":{"network":null,"fileSystem":null}});
    assert!(tool(PERMISSIONS, none).is_err());
}

#[test]
fn an_answer_the_request_does_not_offer_grants_nothing() {
    let command = json!({"method":COMMAND,"params":{"command":"ls"}});
    let more = json!({"method":PERMISSIONS,"params":{"permissions":{"network":{"enabled":true}}}});
    let nothing = json!({"permissions":{},"scope":"turn"});
    assert_eq!(decision(&command, &Answer::Once)["decision"], "accept");
    for other in [Answer::Turn, Answer::Deny(None), Answer::Dismiss] {
        assert_eq!(decision(&command, &other)["decision"], "decline");
    }
    assert_eq!(decision(&more, &Answer::Once), nothing);
    assert_eq!(decision(&more, &Answer::Deny(None)), nothing);
    assert_ne!(decision(&more, &Answer::Turn), nothing);
}

#[test]
fn the_server_goes_when_codex_begins_no_other_turn_for_its_goal() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::at(&root.path().join("profile"))?;
    let began = || Said::Began(json!({"threadId":"t"}));
    let run = |frames: Vec<Said>, open: Duration| {
        let turn = (Uuid::new_v4(), Uuid::new_v4());
        let mut desk = Desk::new(store.clone(), turn, Provider::Codex, Box::new(io::sink()));
        let (said, told) = mpsc::channel();
        for frame in frames {
            said.send(frame).unwrap();
        }
        let start = Instant::now();
        let held = thread::spawn(move || {
            thread::sleep(open);
            drop(said);
        });
        desk.run(&told);
        let took = start.elapsed();
        held.join().unwrap();
        took
    };
    let long = NEXT * 4;
    assert!(run(vec![began(), Said::Rests], long) < long);
    let short = NEXT + NEXT / 2;
    assert!(run(vec![began(), Said::Rests, began()], short) >= short);
    Ok(())
}

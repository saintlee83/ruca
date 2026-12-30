use super::*;
use std::io::Cursor;

const SESSION: &str = "7feaabc0-8b5d-46bd-9709-038b5b409d63";

fn peer(lines: &[Value]) -> Peer<Vec<u8>, Cursor<Vec<u8>>> {
    let said: String = lines.iter().map(|line| format!("{line}\n")).collect();
    Peer {
        input: vec![],
        output: Cursor::new(said.into_bytes()),
        last: 0,
        asker: None,
    }
}

fn sent(peer: &Peer<Vec<u8>, Cursor<Vec<u8>>>) -> Vec<Value> {
    let text = std::str::from_utf8(&peer.input).unwrap();
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn options(allow: &str) -> Value {
    json!([
        {"id":"model","category":"model","type":"select","currentValue":"gpt","options":[]},
        {"id":"allow_all","category":"permissions","type":"select","currentValue":allow,"options":[]},
    ])
}

fn mode(full_access: bool) -> Options {
    Options {
        permission: full_access.then(|| "full-access".to_owned()),
        ..Options::default()
    }
}

fn answer(id: u64, options: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":{"configOptions":options}})
}

#[test]
fn versions_are_read_from_what_copilot_prints() {
    for (said, version) in [
        ("GitHub Copilot CLI 1.0.119.", Some((1, 0, 119))),
        ("v1.2.3-4 (abc)", Some((1, 2, 3))),
        ("1.2.3.4", None),
        ("Copilot 1.0", None),
    ] {
        assert_eq!(read_version(said), version, "{said}");
    }
}

#[test]
fn a_line_that_is_no_message_is_passed_over() {
    let said = format!("Loading\n\n{{ a: 1 }}\n{}\n", answer(1, json!([])));
    let mut peer = peer(&[]);
    peer.output = Cursor::new(said.into_bytes());
    assert_eq!(peer.read().unwrap()["id"], 1);
    assert!(peer.read().is_err());
}

#[test]
fn each_mode_is_written_and_confirmed_before_a_prompt() {
    for (full, wanted, other) in [(false, "off", "on"), (true, "on", "off")] {
        let opened = json!({"configOptions":options(other)});
        let mut good = peer(&[answer(1, options(other)), answer(2, options(wanted))]);
        let enforced = prepare(&mut good, SESSION, &opened, &mode(full), ENFORCES).unwrap();
        assert_eq!(enforced.unwrap().value, wanted);
        let writes: Vec<_> = sent(&good)
            .iter()
            .map(|r| {
                (
                    r["params"]["configId"].clone(),
                    r["params"]["value"].clone(),
                )
            })
            .collect();
        assert_eq!(
            writes,
            [
                ("model".into(), "gpt".into()),
                ("allow_all".into(), wanted.into())
            ]
        );
        // An answer that still shows the other mode ends the turn.
        let mut bad = peer(&[answer(1, options(other)), answer(2, options(other))]);
        assert!(prepare(&mut bad, SESSION, &opened, &mode(full), ENFORCES).is_err());
    }
}

#[test]
fn assisted_requires_an_offer_and_an_exact_reply_from_the_running_copilot() {
    let choice = Options {
        permission: Some("assisted".to_owned()),
        ..Options::default()
    };
    let opened = json!({"configOptions":options("off")});
    let mut offered = options("off");
    offered[1]["options"] = json!([{"value":"off"},{"value":"auto"},{"value":"on"}]);
    // The last config is the one after choosing the model.
    let mut missing = peer(&[answer(1, options("off"))]);
    let refused = prepare(&mut missing, SESSION, &opened, &choice, ENFORCES).unwrap_err();
    assert!(refused.to_string().contains("does not offer Assisted"));
    assert_eq!(sent(&missing).len(), 1);
    for reply in ["off", "on", "auto"] {
        let mut peer = peer(&[answer(1, offered.clone()), answer(2, options(reply))]);
        let result = prepare(&mut peer, SESSION, &opened, &choice, ENFORCES);
        assert_eq!(sent(&peer)[1]["params"]["value"], "auto");
        assert_eq!(result.is_ok(), reply == "auto");
    }
}

#[test]
fn the_permission_id_survives_category_free_updates_and_missing_settings_stop_the_turn() {
    for (chosen, value) in [("ask", "off"), ("assisted", "auto")] {
        for id in [ALLOW_ALL, "review_policy"] {
            let mut initial = options("off");
            initial[1]["id"] = id.into();
            if id == ALLOW_ALL {
                initial[1].as_object_mut().unwrap().remove("category");
            }
            let opened = json!({"configOptions":initial});
            let mut offered = options("off");
            offered[1] = json!({"id":id,"type":"select","currentValue":"off",
                                "options":[{"value":"off"},{"value":"auto"},{"value":"on"}]});
            let current = |now: &str| json!([{"id":id,"type":"select","currentValue":now}]);
            let choice = Options {
                permission: Some(chosen.to_owned()),
                ..Options::default()
            };
            let mut cli = peer(&[answer(1, offered.clone()), answer(2, current(value))]);
            let permission = prepare(&mut cli, SESSION, &opened, &choice, ENFORCES)
                .unwrap()
                .unwrap();
            assert_eq!(sent(&cli)[1]["params"]["configId"], id);
            assert_eq!(permission.id, id);
            assert_eq!(permission.value, value);
            still_allowed(&current(value), Some(&permission)).unwrap();
            for changed in [
                current("on"),
                json!([]),
                json!([{"id":id,"type":"select"}]),
                json!([{"id":"another","category":"permissions","type":"select","currentValue":value}]),
                json!([{"id":id,"type":"select","currentValue":value},
                       {"id":id,"type":"select","currentValue":"on"}]),
            ] {
                assert!(
                    still_allowed(&changed, Some(&permission)).is_err(),
                    "{changed}"
                );
            }
            let mut missing = peer(&[answer(1, offered), answer(2, json!([]))]);
            assert!(prepare(&mut missing, SESSION, &opened, &choice, ENFORCES).is_err());
        }
    }
    assert!(still_allowed(&json!([]), None).is_ok());
    assert!(
        still_allowed(
            &json!([{"id":"allow_all","type":"select","currentValue":"on"}]),
            None
        )
        .is_err()
    );
}

#[test]
fn an_older_copilot_asks_and_cannot_have_full_access() {
    let opened = json!({"models":{"currentModelId":"gpt"}});
    let done = json!({"jsonrpc":"2.0","id":1,"result":{}});
    let mut old = peer(std::slice::from_ref(&done));
    assert_eq!(
        prepare(&mut old, SESSION, &opened, &mode(false), OLDEST).unwrap(),
        None
    );
    assert_eq!(sent(&old)[0]["method"], "session/set_model");
    let error = prepare(&mut peer(&[done]), SESSION, &opened, &mode(true), OLDEST).unwrap_err();
    assert!(error.to_string().contains("1.0.119"));
}

#[test]
fn an_older_copilot_is_given_only_a_model_it_lists() {
    let opened = json!({"models":{"currentModelId":"gpt",
        "availableModels":[{"modelId":"gpt","name":"GPT"},{"modelId":"next"}]}});
    assert_eq!(
        models(&opened),
        [("gpt", "GPT"), ("next", "")].map(|(id, name)| (id.to_owned(), name.to_owned()))
    );
    let pick = |model: &str| Options {
        model: Some(model.to_owned()),
        ..Options::default()
    };
    let done = json!({"jsonrpc":"2.0","id":1,"result":{}});
    let mut old = peer(&[done]);
    prepare(&mut old, SESSION, &opened, &pick("next"), OLDEST).unwrap();
    assert_eq!(sent(&old)[0]["params"]["modelId"], "next");
    let mut other = peer(&[]);
    let error = prepare(&mut other, SESSION, &opened, &pick("typed"), OLDEST).unwrap_err();
    assert!(error.to_string().contains("does not offer the model typed"));
    assert!(sent(&other).is_empty());
}

#[test]
fn a_model_the_session_leaves_for_another_ends_the_turn() {
    let config = |model: &str| {
        let models = json!([{"name":"All","options":[{"value":"a"},{"value":"b"}]}]);
        json!([
            {"id":"model","type":"select","currentValue":model,"options":models},
            {"id":"reasoning_effort","category":"thought_level","type":"select",
             "currentValue":"low","options":[{"value":"low"}]},
            {"id":"allow_all","category":"permissions","type":"select","currentValue":"off"},
        ])
    };
    let chosen = Options {
        model: Some("b".into()),
        reasoning_effort: Some("low".into()),
        ..Options::default()
    };
    let opened = json!({"configOptions":config("a")});
    let run = |last: &str| {
        let answers = [
            answer(1, config("b")),
            answer(2, config("b")),
            answer(3, config(last)),
        ];
        prepare(&mut peer(&answers), SESSION, &opened, &chosen, ENFORCES)
    };
    assert_eq!(run("b").unwrap().unwrap().value, "off");
    assert!(
        run("a")
            .unwrap_err()
            .to_string()
            .contains("left the model b")
    );
}

#[test]
fn a_session_left_in_autopilot_returns_to_agent_or_is_refused() {
    let ask = mode(false);
    let auto = AGENT_MODE.replace("agent", "autopilot");
    let mode = |current: &str, offered: &[&str]| {
        let offered: Vec<_> = offered.iter().map(|v| json!({"value":v})).collect();
        json!([{"id":"mode","category":"mode","type":"select","currentValue":current,"options":offered}])
    };
    let opened = json!({"configOptions":mode(&auto, &[&auto, AGENT_MODE])});
    let mut back = peer(&[answer(1, mode(AGENT_MODE, &[]))]);
    prepare(&mut back, SESSION, &opened, &ask, OLDEST).unwrap();
    assert_eq!(sent(&back)[0]["params"]["value"], AGENT_MODE);
    let stuck = json!({"configOptions":mode(&auto, &[&auto])});
    assert!(prepare(&mut peer(&[]), SESSION, &stuck, &ask, OLDEST).is_err());
}

#[test]
fn what_copilot_asks_for_is_refused_by_kind_and_never_allowed() {
    let ask = |id: u64, options: Value| {
        json!({"jsonrpc":"2.0","id":id,
        "method":"session/request_permission","params":{"sessionId":SESSION,"options":options}})
    };
    let mut peer = peer(&[
        ask(
            7,
            json!([{"optionId":"reject","kind":"allow_once"},{"optionId":"no","kind":"reject_once"}]),
        ),
        ask(8, json!([{"optionId":"yes","kind":"allow_always"}])),
        ask(
            10,
            json!([{"optionId":"x","kind":"allow_once"},{"optionId":"x","kind":"reject_once"}]),
        ),
        json!({"jsonrpc":"2.0","id":9,"method":"fs/read_text_file","params":{}}),
        json!({"jsonrpc":"2.0","id":1,"result":{}}),
    ]);
    peer.request("session/prompt", json!({}), |_| Ok(()))
        .unwrap();
    let sent = sent(&peer);
    assert_eq!(
        sent[1]["result"]["outcome"],
        json!({"outcome":"selected","optionId":"no"})
    );
    assert_eq!(sent[2]["result"]["outcome"], json!({"outcome":"cancelled"}));
    assert_eq!(sent[3]["result"]["outcome"], json!({"outcome":"cancelled"}));
    assert_eq!(sent[4]["error"]["code"], -32601);
}

#[test]
fn commands_that_widen_permissions_are_held_back() {
    for held in [
        "/allow-all",
        " /Allow-All on",
        "/permissions",
        "/autopilot x",
    ] {
        assert!(withheld(held).is_some(), "{held}");
    }
    for sent in ["/compact", "allow-all", "/allow-all-files", "", "/"] {
        assert!(withheld(sent).is_none(), "{sent}");
    }
}

#[test]
fn tool_calls_become_steps_with_their_result_and_files() {
    let mut steps = vec![];
    tool(
        &mut steps,
        &json!({"toolCallId":"a","title":"Run the tests","kind":"execute","status":"pending",
            "rawInput":{"command":"cargo test"}}),
        1,
    );
    tool(
        &mut steps,
        &json!({"toolCallId":"a","status":"completed","rawOutput":{
            "content":"one failed\n<shellId: 0 completed with exit code 1>",
            "contents":[{"type":"shell_exit","exitCode":1}]}}),
        5,
    );
    assert_eq!(
        (steps[0].action.as_str(), steps[0].target.as_str()),
        ("Ran", "cargo test")
    );
    assert_eq!((steps[0].exit, steps[0].failed), (Some(1), true));
    assert_eq!(steps[0].output.as_deref(), Some("one failed"));
    assert_eq!((steps[0].started_ms, steps[0].ended_ms), (Some(1), Some(5)));

    tool(
        &mut steps,
        &json!({"toolCallId":"b","title":"apply_patch","kind":"other","status":"in_progress",
            "rawInput":"*** Begin Patch"}),
        6,
    );
    assert_eq!(steps[1].action, "apply_patch");
    tool(
        &mut steps,
        &json!({"toolCallId":"b","status":"completed","content":[
            {"type":"diff","path":"/C:/r/one.rs","newText":"x"},
            {"type":"diff","path":"/r/two.rs","newText":"y"}]}),
        7,
    );
    let edits: Vec<_> = steps[1..]
        .iter()
        .map(|s| (s.action.as_str(), s.target.as_str(), s.edit.is_some()))
        .collect();
    assert_eq!(
        edits,
        [("Edited", "one.rs", true), ("Edited", "two.rs", true)]
    );
}

#[test]
fn an_mcp_call_keeps_its_label_input_and_result_beside_its_file_changes() {
    let mut steps = vec![];
    tool(
        &mut steps,
        &json!({"toolCallId":"edit","title":"Update issues","kind":"other",
        "status":"pending","rawInput":{"query":"open issues"}}),
        1,
    );
    let completed = json!({"toolCallId":"edit","status":"completed",
    "_meta":{"github.com/copilot":{"mcpConfigServerName":"my__tools","mcpToolName":"update_issues"}},
    "rawOutput":{"content":"updated"},"content":[
        {"type":"diff","path":"/r/one.rs","newText":"x"},
        {"type":"diff","path":"/r/two.rs","newText":"y"}
    ]});
    // Repeated completion reports must not duplicate the change rows.
    for _ in 0..2 {
        tool(&mut steps, &completed, 7);
    }
    assert_eq!(steps.len(), 3);
    let call = &steps[0];
    assert_eq!(call.mcp(), Some(("my__tools", "update_issues")));
    assert_eq!(call.told(), ("open issues", false));
    assert_eq!(call.output.as_deref(), Some("updated"));
    assert_eq!((call.started_ms, call.ended_ms), (Some(1), Some(7)));
    assert_eq!(steps[1].file(), Some("/r/one.rs"));
    assert_eq!(steps[2].file(), Some("/r/two.rs"));
    assert!(
        steps[1..]
            .iter()
            .all(|step| step.edit.as_ref().is_some_and(|edit| edit.landed))
    );
}

#[test]
fn a_step_has_its_whole_command_and_path_also_when_an_update_brings_them() {
    let told = |updates: &[Value]| {
        let mut steps = vec![];
        for update in updates {
            tool(&mut steps, update, 1);
        }
        steps.remove(0)
    };
    let ran = told(&[
        json!({"toolCallId":"a","kind":"execute","status":"pending"}),
        json!({"toolCallId":"a","status":"in_progress","kind":"execute",
            "rawInput":{"command":"cat <<EOF\none\nEOF"},"locations":[{"path":"/r/x"}]}),
    ]);
    assert_eq!(ran.target, "cat <<EOF");
    assert_eq!(ran.told(), ("cat <<EOF\none\nEOF", false));
    // What the call is about is not where it runs.
    assert_eq!(ran.place(), None);
    // The model's words for it give way to the command. An update leaves out what stays the same.
    let named = told(&[
        json!({"toolCallId":"a","title":"List the files","kind":"execute","status":"pending"}),
        json!({"toolCallId":"a","rawInput":{"command":"rm x"},"locations":[{"path":"/r/x"}]}),
        json!({"toolCallId":"a","status":"completed"}),
        json!({"toolCallId":"a","rawInput":{"command":"ls"}}),
    ]);
    assert_eq!((&*named.action, &*named.target), ("Ran", "rm x"));
    let titled = json!({"toolCallId":"a","title":"crm-find","kind":"other"});
    let titled = told(&[titled.clone(), titled]);
    assert_eq!((&*titled.action, &*titled.target), ("crm-find", ""));
    let read = told(&[
        json!({"toolCallId":"a","title":"View a file","kind":"read","status":"pending",
        "rawInput":{"path":"/r/src/a.rs","view_range":[12,40]}}),
    ]);
    assert_eq!(
        (&*read.target, read.file(), read.line),
        ("a.rs", Some("/r/src/a.rs"), Some(12))
    );
    let sought = told(&[
        json!({"toolCallId":"a","title":"grep","kind":"search","status":"pending",
        "rawInput":{"pattern":"foo","path":"/r/src"}}),
    ]);
    assert_eq!(
        (&*sought.target, sought.place(), sought.file()),
        ("foo", Some("/r/src"), None)
    );
}

#[test]
fn a_command_s_output_is_the_one_for_people_where_that_has_more() {
    let output = |raw: Value| {
        let mut steps = vec![];
        let update =
            json!({"toolCallId":"a","kind":"execute","status":"completed","rawOutput":raw});
        tool(&mut steps, &update, 1);
        steps.remove(0).output.unwrap()
    };
    let exit = json!([{"type":"shell_exit","exitCode":1}]);
    let whole = output(
        json!({"content":"the end\n<shellId: 0 completed with exit code 1>",
        "detailedContent":"the start\nmore than the model got\nthe end\n<shellId: 0 completed with exit code 1>",
        "contents":exit}),
    );
    assert_eq!(whole, "the start\nmore than the model got\nthe end");
    // Of other tools it is a diff.
    let read = json!({"content":"1. one","detailedContent":"diff --git a/a b/a\n+one"});
    assert_eq!(output(read), "1. one");
}

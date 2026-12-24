use super::*;

/// Requests as OpenCode 1.19.6 sends them, with the input of their call.
fn rows(permission: &str, patterns: Value, metadata: Value, call: Value) -> Vec<(String, String)> {
    let mut request = json!({"method":METHOD,"params":{"id":"per_1","sessionID":"ses_1",
        "permission":permission,"patterns":patterns,"metadata":metadata,"always":["*"]}});
    if !call.is_null() {
        request["params"]["tool"] = json!({"messageID":"msg_1","callID":"c"});
        request["call"] = json!({"tool":permission,"input":call});
    }
    match read(&request) {
        Ok(Wants::Tool(tool)) if tool.once && tool.turn.is_empty() => tool.input,
        other => panic!("{other:?}"),
    }
}

fn pairs(rows: &[(String, String)]) -> Vec<(&str, &str)> {
    rows.iter().map(|(k, v)| (&**k, &**v)).collect()
}

#[test]
fn a_card_shows_all_a_request_says() {
    let diff = "Index: /w/n\n===\n--- /w/n\n+++ /w/n\n@@ -0,0 +1,1 @@\n+hi\n";
    let write = rows(
        "edit",
        json!(["n"]),
        json!({"filepath":"/w/n","diff":diff}),
        json!({"filePath":"/w/n","content":"hi\n"}),
    );
    assert_eq!(
        pairs(&write),
        [
            ("filePath", "/w/n"),
            ("change /w/n", "@@ -0,0 +1,1 @@\n+hi\n")
        ]
    );
    // Without a diff that says it, the text itself stays.
    let empty = rows(
        "edit",
        json!(["n"]),
        json!({"diff":""}),
        json!({"filePath":"/w/n","content":"hi"}),
    );
    assert!(pairs(&empty).contains(&("content", "hi")));
    let patch = rows(
        "edit",
        json!(["/w/n"]),
        json!({"filepath":"n","diff":diff,"files":[{"patch":diff}]}),
        json!({"patchText":"*** Add File: n\n+hi"}),
    );
    assert_eq!(
        pairs(&patch),
        [
            ("patchText", "*** Add File: n\n+hi"),
            ("filepath", "n"),
            ("covers", "/w/n")
        ]
    );
    // Some other command than the one the call told.
    let two = rows(
        "bash",
        json!(["ls", "rm x"]),
        json!({"command":"ls; rm x"}),
        json!({"command":"ls"}),
    );
    assert_eq!(pairs(&two), [("command", "ls"), ("command", "ls; rm x")]);
    let outside = rows(
        "external_directory",
        json!(["/o/*"]),
        json!({"command":"cat /o/f","patterns":["/o/*"]}),
        json!({"command":"cat /o/f"}),
    );
    assert_eq!(
        pairs(&outside),
        [("command", "cat /o/f"), ("access to", "/o/*")]
    );
    let again = rows(
        "doom_loop",
        json!(["read"]),
        json!({"tool":"read","input":{"filePath":"a"}}),
        Value::Null,
    );
    assert_eq!(
        pairs(&again),
        [("input", r#"{"filePath":"a"}"#), ("tool", "read")]
    );
    let other = rows("files_drop", json!(["*"]), json!({}), json!({"table":"t"}));
    assert_eq!(pairs(&other), [("table", "t"), ("tool", "files_drop")]);
}

#[test]
fn an_unclear_request_is_refused_and_only_a_yes_allows_a_clear_one() {
    let clear = json!({"method":METHOD,"params":{"permission":"read","metadata":{"path":"a"}}});
    assert_eq!(decision(&clear, &Answer::Once), json!({"reply":"once"}));
    for answer in [Answer::Turn, Answer::Deny(None), Answer::Dismiss] {
        assert_eq!(decision(&clear, &answer)["reply"], "reject");
    }
    let mut foreign = clear.clone();
    foreign["foreign"] = true.into();
    let mut untold = clear.clone();
    untold["params"]["tool"] = json!({"messageID":"m","callID":"c"});
    let empty = json!({"method":METHOD,"params":{"permission":"odd","patterns":["*"]}});
    let question = json!({"method":QUESTION,"params":{"questions":[]}});
    for request in [foreign, untold, empty, question, json!({"method":METHOD})] {
        assert!(read(&request).is_err(), "{request}");
        let reply = decision(&request, &Answer::Once);
        assert_eq!(reply["reply"], "reject");
        assert!(reply["message"].is_string());
    }
}

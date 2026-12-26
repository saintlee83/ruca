use super::*;

const OFFERED: [(&str, &str); 2] = [("yes", "allow_once"), ("no", "reject_once")];

fn asked(call: Value, offered: &[(&str, &str)]) -> Value {
    let options: Vec<_> = offered
        .iter()
        .map(|(id, kind)| json!({"optionId":id,"kind":kind}))
        .collect();
    json!({"method":METHOD,"params":{"sessionId":"s","toolCall":call,"options":options}})
}

fn tool(call: Value) -> Tool {
    match read(&asked(call, &OFFERED)) {
        Ok(Wants::Tool(tool)) => tool,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_card_shows_all_a_request_says() {
    let write = tool(
        json!({"toolCallId":"a","title":"Write","kind":"edit","later":{"power":1},
        "locations":[{"path":"/w/a"},{"path":"/w/b"}],
        "rawInput":{"diff":"+x","fileName":"/w/a"},
        "content":[{"type":"diff","path":"/w/b","newText":"y\n"},
            {"type":"content","content":{"type":"text","text":"Why"}},{"type":"terminal","terminalId":"t"}]}),
    );
    assert_eq!(write.name, "this file change");
    assert_eq!(write.description.as_deref(), Some("Write"));
    let rows: Vec<_> = write.input.iter().map(|(k, v)| (&**k, &**v)).collect();
    assert_eq!(
        rows,
        [
            ("fileName", "/w/a"),
            ("diff", "+x"),
            ("path", "/w/b"),
            ("write /w/b", "@@ -0,0 +1,1 @@\n+y\n"),
            ("details", "Why"),
            ("details", r#"{"terminalId":"t","type":"terminal"}"#),
            ("later", r#"{"power":1}"#),
        ]
    );
    // Some other command than the one shown.
    let two = tool(json!({"rawInput":{"command":"ls","commands":["ls","rm"]}}));
    assert_eq!(two.input[1].1, r#"["ls","rm"]"#);
    let patch = tool(json!({"title":"apply_patch","rawInput":"*** Begin Patch"}));
    assert_eq!(patch.input[0].1, "*** Begin Patch");
    assert!(tool(json!({"title":"Clean up"})).reason.is_some());
    assert!(read(&asked(json!({"toolCallId":"a"}), &OFFERED)).is_err());
}

#[test]
fn only_an_unmistakable_one_time_option_can_be_chosen() {
    let call = json!({"title":"Look","kind":"read"});
    let selected = |id: &str| json!({"outcome":{"outcome":"selected","optionId":id}});
    let request = asked(call.clone(), &OFFERED);
    assert_eq!(decision(&request, &Answer::Once), selected("yes"));
    for other in [Answer::Turn, Answer::Deny(None), Answer::Dismiss] {
        assert_eq!(decision(&request, &other), selected("no"));
    }
    for (offered, refused) in [
        (
            vec![("ever", "allow_always"), ("no", "reject_once")],
            selected("no"),
        ),
        (
            vec![
                ("a", "allow_once"),
                ("b", "allow_once"),
                ("never", "reject_always"),
            ],
            cancelled(),
        ),
        (vec![("a", "allow_once"), ("a", "reject_once")], cancelled()),
        (vec![], cancelled()),
    ] {
        let request = asked(call.clone(), &offered);
        assert!(read(&request).is_err(), "{offered:?}");
        assert_eq!(decision(&request, &Answer::Once), refused, "{offered:?}");
    }
    let mut foreign = request;
    foreign["foreign"] = true.into();
    assert!(read(&foreign).is_err());
    assert_eq!(decision(&foreign, &Answer::Once), cancelled());
}

#[test]
fn a_card_names_the_server_of_a_tool_of_gemini() {
    let look = tool(json!({"title":"look(q: x)","kind":"other",
        "_meta":{"gemini-cli":{"mcp":{"server_name":"my-probe","tool_name":"look"}}}}));
    assert_eq!(look.input, [("server".to_owned(), "my-probe".to_owned())]);
}

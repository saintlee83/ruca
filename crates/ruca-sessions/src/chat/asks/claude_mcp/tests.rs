use super::*;

/// As Claude 2.1.358 sends it.
fn asks(more: Value) -> Value {
    let mut request = json!({"subtype":"elicitation","mcp_server_name":"docs","message":"Where?"});
    let more = more.as_object().unwrap().clone();
    request.as_object_mut().unwrap().extend(more);
    request
}

#[test]
fn a_form_keeps_the_server_s_order_and_replies_as_claude_reads_it() {
    let schema = json!({"type":"object","required":["name"],
        "properties":{"count":{"type":"integer","default":3},"name":{"type":"string"}}});
    let request = asks(json!({"mode":"form","requested_schema":schema,
        "property_order":["name","count"]}));
    let Ok(Wants::Form(form)) = Wants::read(&request) else {
        panic!("{request}")
    };
    assert_eq!((&*form.server, &*form.message), ("docs", "Where?"));
    let names: Vec<_> = form.fields.iter().map(form::Field::name).collect();
    assert_eq!(names, ["name", "count"]);
    let typed = |text: &str| form::Entry::Typed(text.into());
    for (answer, reply) in [
        (
            Answer::Filled(vec![typed("Ann"), typed("3")]),
            json!({"action":"accept","content":{"name":"Ann","count":3}}),
        ),
        (
            Answer::Filled(vec![typed(""), typed("3")]),
            json!({"action":"decline"}),
        ),
        (Answer::Deny(None), json!({"action":"decline"})),
        (Answer::Dismiss, json!({"action":"cancel"})),
        (Answer::Once, json!({"action":"decline"})),
    ] {
        assert_eq!(decision(&request, &answer), reply, "{answer:?}");
    }
}

#[test]
fn a_page_is_accepted_without_content_and_a_bad_one_is_refused() {
    let page = |url: &str| asks(json!({"mode":"url","url":url,"elicitation_id":"e"}));
    let request = page("https://a.example/x");
    assert!(matches!(Wants::read(&request), Ok(Wants::Page(page)) if !page.completed));
    assert_eq!(
        decision(&request, &Answer::Once),
        json!({"action":"accept"})
    );
    for bad in [
        page("http://a.example/x"),
        page("file:///etc/passwd"),
        asks(json!({"mode":"later"})),
        asks(json!({"mode":"form"})),
        asks(json!({"mode":"url","url":"https://a.example","mcp_server_name":null})),
    ] {
        assert!(Wants::read(&bad).is_err(), "{bad}");
        assert_eq!(decision(&bad, &Answer::Once), json!({"action":"decline"}));
    }
}

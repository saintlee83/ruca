use super::*;

fn filled(properties: Value, required: Value) -> Result<Form, &'static str> {
    let params = json!({"mode":"form","message":"Fill this","requestedSchema":{
        "type":"object","properties":properties,"required":required}});
    match read(&"docs".into(), &params)? {
        Wants::Form(form) => Ok(form),
        other => panic!("{other:?}"),
    }
}

/// What one field sends for `entry`.
fn sent(about: Value, required: bool, entry: Entry) -> Result<Option<Value>, String> {
    let keys = if required { json!(["a"]) } else { Value::Null };
    filled(json!({"a":about}), keys).unwrap().fields[0].value(&entry)
}

fn typed(text: &str) -> Entry {
    Entry::Typed(text.into())
}

#[test]
fn every_kind_of_field_sends_a_value_of_its_type() {
    let form = filled(
        json!({
            "a":{"type":"string","title":"Name","description":"who","default":"Al","minLength":2,"maxLength":5},
            "b":{"type":"integer","minimum":1,"maximum":9,"default":3},
            "c":{"type":"number","maximum":2.0,"default":1.5},
            "d":{"type":"boolean","default":false},
            "e":{"type":"string","enum":["r","g"],"enumNames":["Red","Green"],"default":"g"},
            "f":{"type":"string","oneOf":[{"const":"x","title":"Ex"},{"const":"y","title":"Why"}]},
            "g":{"type":"array","items":{"type":"string","enum":["p","q"]},"default":["q"],"minItems":1},
            "h":{"type":"array","items":{"anyOf":[{"const":"m","title":"Em"}]}}}),
        json!(["a"]),
    )
    .unwrap();
    let start: Vec<_> = form
        .fields
        .iter()
        .map(|field| field.start.clone())
        .collect();
    assert_eq!(
        Value::from(form.content(&start).unwrap()),
        json!({"a":"Al","b":3,"c":1.5,"d":false,"e":"g","g":["q"]})
    );
    let rules: Vec<_> = form.fields.iter().filter_map(Field::rule).collect();
    assert_eq!(
        rules,
        [
            "2 to 5 characters",
            "a whole number, 1 to 9",
            "a number, at most 2",
            "at least 1 choice"
        ]
    );
    assert_eq!(
        (form.fields[0].name(), form.fields[1].name()),
        ("Name", "b")
    );
    let Kind::One(picks) = &form.fields[4].kind else {
        panic!("{form:?}")
    };
    assert_eq!((&*picks[0].label, &picks[0].value), ("Red", &json!("r")));
    let answers = [
        typed("Bo"),
        typed(" 7 "),
        typed("-2"),
        Entry::Picked(vec![0]),
        Entry::Picked(vec![]),
        Entry::Picked(vec![1]),
        Entry::Picked(vec![1, 0]),
        Entry::Picked(vec![0]),
    ];
    assert_eq!(
        Value::from(form.content(&answers).unwrap()),
        json!({"a":"Bo","b":7,"c":-2,"d":true,"f":"y","g":["p","q"],"h":["m"]})
    );
    assert!(form.content(&answers[1..]).is_none());
}

#[test]
fn what_does_not_fit_a_field_is_not_sent_and_the_reason_does_not_repeat_it() {
    let text = |more: Value| {
        let mut about = json!({"type":"string"});
        let more = more.as_object().unwrap().clone();
        about.as_object_mut().unwrap().extend(more);
        about
    };
    let format = |name: &str| text(json!({"format":name}));
    for (about, good, bad) in [
        (
            text(json!({"minLength":2,"maxLength":3})),
            &["äöü"][..],
            &["x", "four"][..],
        ),
        (
            format("email"),
            &["a@b.c"],
            &["a", "@b", "a@", "a@b@c", "a b@c"],
        ),
        (
            format("uri"),
            &["https://a.b/c", "mailto:a"],
            &["a.b", "/c", "https://a b"],
        ),
        (
            format("date"),
            &["2024-02-29"],
            &["2023-02-29", "2024-2-9", "20240229", "today"],
        ),
        (
            format("date-time"),
            &["2024-02-29T10:00:00Z", "2024-02-29T10:00:00.5+09:00"],
            &[
                "2024-02-29",
                "2024-02-29T10:00:00",
                "2024-02-29T10:00Z",
                "2024-02-29 10:00:00Z",
                "2024-02-29T10:00:00+09",
                "2024-02-29T10:00:00+09:00[Asia/Seoul]",
            ],
        ),
        (
            json!({"type":"integer","minimum":1}),
            &["1"],
            &["0", "1.5", "x", "1e3"],
        ),
        (
            json!({"type":"number","maximum":2}),
            &["2", "1.5"],
            &["2.1", "NaN", "-inf", "1,5"],
        ),
    ] {
        for good in good {
            assert!(
                matches!(sent(about.clone(), true, typed(good)), Ok(Some(_))),
                "{good}"
            );
        }
        for bad in bad {
            let why = sent(about.clone(), false, typed(bad)).unwrap_err();
            assert!(
                why.starts_with("This has to be ") && (bad.len() < 5 || !why.contains(bad)),
                "{why}"
            );
        }
    }
    assert!(sent(text(json!({})), false, typed(&"a".repeat(TYPED_LIMIT + 1))).is_err());
    assert_eq!(sent(text(json!({})), false, typed(" ")), Ok(None));
    assert!(sent(text(json!({})), true, typed(" ")).is_err());

    let many = |least: u8, default: Value| {
        json!({"type":"array","minItems":least,"maxItems":1,"default":default,
            "items":{"type":"string","enum":["p","q"]}})
    };
    let none = || Entry::Picked(vec![]);
    assert_eq!(sent(many(0, json!([])), false, none()), Ok(None));
    assert_eq!(
        sent(many(0, json!(["p"])), false, none()),
        Ok(Some(json!([])))
    );
    assert_eq!(sent(many(0, json!([])), true, none()), Ok(Some(json!([]))));
    assert!(sent(many(1, json!([])), true, none()).is_err());
    assert!(sent(many(0, json!([])), false, Entry::Picked(vec![0, 1])).is_err());
    assert!(sent(many(0, json!([])), false, Entry::Picked(vec![2])).is_err());
    let one = json!({"type":"boolean"});
    assert!(sent(one.clone(), true, none()).is_err());
    assert!(sent(one.clone(), false, Entry::Picked(vec![0, 1])).is_err());
    assert!(sent(one, false, typed("true")).is_err());
}

#[test]
fn a_form_that_cannot_be_shown_whole_is_refused() {
    for bad in [
        json!({"type":"object","properties":{}}),
        json!({"type":"string","pattern":"^x$"}),
        json!({"type":"string","format":"password"}),
        json!({"type":"string","minLength":-1}),
        json!({"type":"string","enum":[]}),
        json!({"type":"string","enum":["a","a"]}),
        json!({"type":"string","enum":["a"],"enumNames":["A","B"]}),
        json!({"type":"string","oneOf":[{"const":1,"title":"One"}]}),
        json!({"type":"array","items":{"type":"number"}}),
        json!({"type":["string","null"]}),
    ] {
        assert_eq!(
            filled(json!({"a":bad.clone()}), Value::Null),
            Err(UNKNOWN),
            "{bad}"
        );
    }
    assert_eq!(filled(json!({}), json!(["a"])), Err(UNKNOWN));
    let fields = |count: usize| {
        let fields = (0..count).map(|at| (at.to_string(), json!({"type":"boolean"})));
        filled(Value::Object(fields.collect()), Value::Null)
    };
    assert!(fields(FIELDS).is_ok());
    assert_eq!(fields(FIELDS + 1), Err(LARGE));
    let options: Vec<_> = (0..=OPTIONS).map(|at| at.to_string()).collect();
    let options = json!({"a":{"type":"string","enum":options}});
    assert_eq!(filled(options, Value::Null), Err(LARGE));
    let long = json!({"a":{"type":"string","title":"a".repeat(TEXT_LIMIT + 1)}});
    assert_eq!(filled(long, Value::Null), Err(LARGE));
    let schema = json!({"type":"object","properties":{}});
    for (server, params) in [
        (json!(""), json!({"message":"Hi","requestedSchema":schema})),
        (
            json!("docs"),
            json!({"message":" ","requestedSchema":schema}),
        ),
        (
            json!("docs"),
            json!({"message":"a".repeat(MESSAGE_LIMIT + 1),"requestedSchema":schema}),
        ),
        (
            json!("docs"),
            json!({"mode":"later","message":"Hi","requestedSchema":schema}),
        ),
        (json!("docs"), json!({"message":"Hi"})),
    ] {
        assert!(read(&server, &params).is_err(), "{params}");
    }
}

#[test]
fn only_a_secure_page_or_one_of_this_computer_can_be_opened() {
    let page = |url: &str| {
        read(
            &"docs".into(),
            &json!({"mode":"url","message":"Sign in","url":url}),
        )
    };
    for (url, host) in [
        ("https://a.example/x?y=1", "a.example"),
        (
            "https://b\u{fc}cher.example:8443/",
            "xn--bcher-kva.example:8443",
        ),
        ("http://localhost:3000/", "localhost:3000"),
        ("http://127.0.0.1/", "127.0.0.1"),
        ("http://[::1]:80/", "[::1]"),
    ] {
        let Ok(Wants::Page(page)) = page(url) else {
            panic!("{url}")
        };
        assert_eq!(page.host, host);
    }
    for bad in [
        "http://a.example/",
        "http://localhost.a.example/",
        "http://10.0.0.1/",
        "file:///etc/hosts",
        "javascript:alert(1)",
        "https://user@a.example/",
        "https://a.example:pass@b.example/",
        "a.example",
        &format!("https://a.example/{}", "a".repeat(ADDRESS_LIMIT)),
    ] {
        assert!(page(bad).is_err(), "{bad}");
    }
}

#[test]
fn each_answer_is_told_as_mcp_means_it() {
    let form = Wants::Form(filled(json!({"a":{"type":"string"}}), json!(["a"])).unwrap());
    let url = json!({"mode":"url","message":"Sign in","url":"https://a.example/"});
    let page = read(&"docs".into(), &url).unwrap();
    let action = |wants: &Wants, answer: &Answer| {
        said(wants, answer)?;
        Some(reply(wants, answer))
    };
    let full = Answer::Filled(vec![typed("hunter2")]);
    assert_eq!(
        action(&form, &full),
        Some(json!({"action":"accept","content":{"a":"hunter2"}}))
    );
    assert!(!said(&form, &full).unwrap().contains("hunter2"));
    assert_eq!(
        action(&page, &Answer::Once),
        Some(json!({"action":"accept","content":null}))
    );
    for wants in [&form, &page] {
        assert_eq!(
            action(wants, &Answer::Deny(None)).unwrap()["action"],
            "decline"
        );
        assert_eq!(action(wants, &Answer::Dismiss).unwrap()["action"], "cancel");
        for other in [
            Answer::Turn,
            Answer::Deny(Some("No".into())),
            Answer::Filled(vec![]),
        ] {
            assert_eq!(action(wants, &other), None);
        }
    }
    assert_eq!(action(&form, &Answer::Once), None);
}

#[test]
fn answers_to_same_type_fields_keep_their_names_with_an_incomplete_property_order() {
    let mut request: Value=serde_json::from_str(r#"{"mode":"form","message":"Fill this","requestedSchema":{"type":"object","properties":{"z":{"type":"string"},"m":{"type":"string"},"a":{"type":"string"}}}}"#).unwrap();
    let result = |params: &Value, entries: &[&str]| {
        let Wants::Form(form) = read(&"tools".into(), params).unwrap() else {
            panic!()
        };
        let answers: Vec<_> = entries.iter().map(|text| typed(text)).collect();
        Value::Object(form.content(&answers).unwrap())
    };
    let expected = json!({"a":"first","m":"middle","z":"last"});
    assert_eq!(result(&request, &["first", "middle", "last"]), expected);
    request["propertyOrder"] = json!(["m"]);
    assert_eq!(result(&request, &["middle", "first", "last"]), expected);
}

use super::*;
use crate::panels::literal;

const KEY: &str = "sample.tools";
const ID: &str = "build-log";

fn reply(content: Value) -> Value {
    json!({
        "id":"request-1", "ok":true, "_meta":{"runtimeId":"host"},
        "result":{"panelId":ID,"title":"Build log","content":content}
    })
}

fn decode_panel(reply: &Value) -> io::Result<Panel> {
    decode_shared(reply, KEY, ID)
}

fn text(value: &str) -> Value {
    json!({"type":"Text","text":value})
}

fn list(count: usize) -> Value {
    let row = json!({"title":"Status","description":null});
    json!({"type":"List","label":null,"items":vec![row;count]})
}

fn nested(mut inner: Value, depth: usize) -> Value {
    for _ in 0..depth {
        inner = json!({"type":"Stack","children":[inner]});
    }
    inner
}

#[test]
fn accepts_only_plugin_keys_and_panel_ids_used_by_the_host() {
    let longest = "a".repeat(128);
    for key in [
        "demo",
        "org.name",
        "internal--tool",
        &format!("{longest}.{longest}"),
    ] {
        assert!(valid_request(key, ID));
    }
    for key in [
        "",
        ".",
        "foo.",
        ".bar",
        "a.b.c",
        "a/B",
        "../demo",
        "-a.b",
        "a.b-",
        "a name",
        "x\na",
        "Demo",
        "a_b",
        &"x".repeat(129),
        &format!("a.{longest}x"),
    ] {
        assert!(!valid_request(key, ID));
        assert!(decode_shared(&reply(text("Hello")), key, ID).is_err());
    }
    assert!(valid_request(KEY, &"a".repeat(64)));
    for id in [
        "",
        "constructor",
        "prototype",
        "a--b",
        "a/b",
        "-first",
        "last-",
        "A",
        "a.b",
        "a\nb",
        &"x".repeat(65),
    ] {
        assert!(!valid_request(KEY, id));
    }
}

#[test]
fn round_trips_the_host_tree_including_optional_properties_and_unicode() -> io::Result<()> {
    let input = r#"import {h, Card, Stack, Heading, Text, Badge, List, ListItem, Progress} from 'orca';
        export default () => h(Stack, null,
            h(Card, {title:"Details"},
                h(Heading, null, "Build"),
                h(Text, null, "검토 완료 🙂"),
                h(Badge, {}, "Ready"),
                h(List, {label:"Results"}, h(ListItem, {title:"Tests",description:"Run locally"})),
                h(Progress, {label:"Reviewed",value:100})),
            h(Card, {title:"Empty",description:"Nothing to report"})
        );"#;
    let local = literal::parse(input).unwrap();
    let wire = reply(json!(local));
    let shared = decode_panel(&wire)?;
    assert_eq!(json!(shared), wire["result"]);
    Ok(())
}

#[test]
fn rejects_malformed_replies_and_mismatched_panel_ids_without_echoing_data() {
    let good = reply(text("Public"));
    let mut invalid = vec![
        Value::Null,
        good["result"].clone(),
        json!({"result":good["result"]}),
    ];
    for (key, value) in [
        ("id", json!("")),
        ("ok", json!(false)),
        ("error", json!("unshared error")),
        ("streaming", json!(true)),
        ("_meta", json!({"runtimeId":2})),
        ("_meta", json!({"runtimeId":"host","token":"unshared"})),
        ("result", json!({"panel":good["result"]})),
    ] {
        let mut bad = good.clone();
        bad[key] = value;
        invalid.push(bad);
    }
    for (field, value) in [
        ("panelId", "other"),
        ("title", "token=unshared"),
        ("pluginKey", "other.plugin"),
        ("action", "run"),
        ("source", "unshared source"),
        ("entry", "unshared.js"),
    ] {
        let mut bad = good.clone();
        bad["result"][field] = json!(value);
        invalid.push(bad);
    }
    for body in invalid {
        let error = decode_panel(&body).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(!error.to_string().contains("unshared"));
    }
}

#[test]
fn rejects_unknown_nodes_actions_extra_properties_and_nonliteral_values() {
    for bad in [
        json!({"type":"Stack","children":[]}),
        json!({"type":"Card","title":"A","children":[]}),
        json!({"type":"Text","text":"Open","action":"launch"}),
        json!({"type":"Heading","text":"Title","style":{"color":"red"}}),
        json!({"type":"Text","text":{"eval":"getState()"}}),
        json!({"type":"Link","href":"https://example.invalid"}),
        json!({"type":"Button","onPress":"run"}),
        json!({"type":"Badge","text":"State","tone":"unknown"}),
        json!({"type":"Badge","text":"State","tone":{"success":null}}),
        json!({"type":"List","label":null,"items":[{"title":"Click","description":null,"onPress":true}]}),
        json!({"type":"List","label":"Items","items":[{"title":"Checks"}]}),
        json!({"type":"List","items":[],"label":null}),
        json!({"type":"ListItem","title":"Alone","description":null}),
        json!({"type":"Progress","label":"Done","value":"30"}),
        json!({"type":"Progress","label":"Done","value":-1}),
        json!({"type":"Progress","label":"Done","value":99.5}),
        json!({"type":"Progress","label":"Done","value":101}),
    ] {
        let tree = json!({"type":"Stack","children":[text("Valid sibling"),bad]});
        assert!(decode_panel(&reply(tree)).is_err());
    }
}

#[test]
fn shared_content_has_local_depth_count_and_string_limits() {
    for (good, bad) in [
        (nested(text("End"), 7), nested(text("End"), 8)),
        (nested(list(1), 6), nested(list(1), 7)),
        (list(127), list(128)),
        (text(&"a".repeat(2048)), text(&"a".repeat(2049))),
        (
            json!({"type":"Heading","text":"x".repeat(256)}),
            json!({"type":"Heading","text":"x".repeat(257)}),
        ),
    ] {
        assert!(decode_panel(&reply(good)).is_ok());
        assert!(decode_panel(&reply(bad)).is_err());
    }
    let too_many = json!({"type":"Stack","children":[list(63),list(63)]});
    assert!(decode_panel(&reply(too_many)).is_err());
    for bad in [
        "",
        " ",
        " trailing",
        "line\ntwo",
        "hide\u{202e}",
        "unsafe\u{2028}line",
        "https://example.invalid",
        "/private/file",
        "C:/work/report",
        "Report (/tmp/report)",
        "Input=/home/work",
        "../module",
        "<script>",
        "token=private",
        "`html`",
    ] {
        assert!(decode_panel(&reply(text(bad))).is_err());
        let tree = json!({"type":"List","label":null,"items":[{"title":"Row","description":bad}]});
        assert!(decode_panel(&reply(tree)).is_err());
    }
}

#[test]
fn the_wire_budget_counts_escaped_bytes_not_only_label_lengths() {
    let quoted = text(&"\"".repeat(2048));
    let tree = |count| reply(json!({"type":"Stack","children":vec![quoted.clone();count]}));
    assert!(decode_panel(&tree(7)).is_ok());
    assert!(decode_panel(&tree(8)).is_err());
    assert!(decode_panel(&reply(text(&"x".repeat(1_000_000)))).is_err());
}

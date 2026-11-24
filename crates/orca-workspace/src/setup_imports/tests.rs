use super::*;
#[test]
fn comments_are_not_interpreted_inside_strings_and_malformed_jsonc_is_not_repaired() {
    let input =
        "\u{feff}{/*x*/\"install\": [\"https://host/#/*x*/\", \"echo \\\"//\\\"\",], // end\n}";
    let v: Node = serde_json::from_str(&formats::jsonc(input).unwrap()).unwrap();
    assert_eq!(
        command(&v["install"]).unwrap(),
        "https://host/#/*x*/\necho \"//\""
    );
    for invalid in [
        "[,]",
        r#"{"x":,}"#,
        "[1,,]",
        "[1 /* no end",
        r#"{"install":"#,
    ] {
        assert!(
            formats::jsonc(invalid)
                .and_then(|s| serde_json::from_str::<Node>(&s).ok())
                .is_none(),
            "{invalid}"
        );
    }
}
#[test]
fn commands_and_expanded_workflows_have_independent_size_limits() {
    assert!(command(&Node::String("x".repeat(FIELD + 1))).is_none());
    assert!(join(["x".repeat(FIELD), "y".into()]).is_none());
    assert!(command(&Node::Sequence(vec![Node::String("x".into()); PARTS + 1])).is_none());
    let hostile = format!(
        "a: &a '{}'\nb: [{}]\n",
        "x".repeat(32768),
        vec!["*a"; 40].join(", ")
    );
    assert!(formats::bounded_yaml(&hostile).is_none());
    assert!(formats::bounded_yaml("a: 1\na: 2").is_none());
    assert!(formats::bounded_yaml("a: 1\n---\nb: 2").is_none());
    assert!(formats::bounded_yaml("a: !unknown x").is_none());
}

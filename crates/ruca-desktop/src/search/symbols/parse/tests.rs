use super::*;

/// `|` marks the reference. Without it, collect project symbols as for #answer.
/// Expected entries are zero-based occurrences of `answer` in source order.
fn check(source: &str, expected: &[usize]) {
    check_in(
        &[Language::JavaScript, Language::TypeScript, Language::Tsx],
        source,
        expected,
    );
}

fn check_in(languages: &[Language], source: &str, expected: &[usize]) {
    let at = source.find('|');
    let text = source.replace('|', "");
    let names: Vec<_> = text.match_indices("answer").map(|(i, _)| i).collect();
    let expected: Vec<_> = expected.iter().map(|&n| names[n]).collect();
    let (_keep, wanted) = Wanted::new();
    for &language in languages {
        let tree = language
            .parse(&text, &wanted, Instant::now() + Duration::from_secs(5))
            .unwrap();
        assert!(!tree.root_node().has_error(), "{language:?} {source}");
        if let Some(at) = at {
            assert_eq!(reference(&tree, &text, language, at, true), Some("answer"));
        }
        let mut found = Vec::new();
        assert!(collect(
            &tree,
            &text,
            Arc::new("example".into()),
            language,
            at,
            |symbol| {
                if symbol.name == "answer" {
                    found.push(symbol.source().position.unwrap().byte(&text));
                }
                true
            },
            || false,
        ));
        assert_eq!(found, expected, "{language:?} {source}");
    }
}

#[test]
fn var_crosses_blocks_and_keeps_ambiguous_definitions() {
    check(
        "const answer=0; function f(){if (true){var answer=42;}return |answer;}",
        &[0, 1],
    );
    check(
        "function f(){if (true){var answer=42;}return |answer;}",
        &[0],
    );
    check("function f(){return |answer; var answer=42;}", &[1]);
    check("if (true) { var answer=() => 42; } |answer();", &[0]);
    check(
        "if (true) { var answer=1; } function f(){if (true){var answer=2;}}",
        &[0],
    );
    check(
        "const answer=1; function f(x=|answer){if (true){var answer=2;}}",
        &[0],
    );
}

#[test]
fn var_stops_at_the_nearest_function_or_static_block() {
    for nested in [
        "function f(){if (true) {var answer=1;}}",
        "const f=() => {if (true) {var answer=1;}};",
        "const f=function(){if (true) {var answer=1;}};",
        "function* f(){if (true) {var answer=1;}}",
        "const f=function*(){if (true) {var answer=1;}};",
        "class C { f(){if (true) {var answer=1;}} }",
        "class C { static {if (true) {var answer=1;}} }",
    ] {
        check(&format!("{nested} |answer;"), &[]);
    }
    check(
        "class C { static {if (true) {var answer=1;} |answer;} }",
        &[0],
    );
    check("function* f(answer){yield |answer;}", &[0]);
}

#[test]
fn lexical_bindings_stay_in_their_block_or_loop() {
    for keyword in ["let", "const"] {
        check(
            &format!(
                "const answer=0; function f(){{if(true){{{keyword} answer=1;}}return |answer;}}"
            ),
            &[0],
        );
        check(
            &format!("function f(){{const read=()=>|answer; {keyword} answer=42;}}"),
            &[1],
        );
        check(
            &format!("for ({keyword} answer of []) {{ |answer; }}"),
            &[0],
        );
        check(&format!("for ({keyword} answer of []) {{}} |answer;"), &[]);
        check(&format!("if(true){{{keyword} answer=1;}}"), &[]);
    }
    check("for (let answer=0; answer<2; answer++) {} |answer;", &[]);
    check("switch (0) { case 1: const answer=0; } |answer;", &[]);
    check("try {} catch (answer) { |answer; }", &[0]);
    check("try {} catch (answer) {} |answer;", &[]);
    check("for (answer of []) {} |answer;", &[]);
    check(
        "function f(){for (var answer in {}) {} return |answer;}",
        &[0],
    );
}

#[test]
fn private_namespace_bindings_stay_in_the_module_body() {
    let ts = |source: &str, expected: &[usize]| {
        check_in(&[Language::TypeScript, Language::Tsx], source, expected);
    };
    ts("namespace N { if (true) { var answer = 1 } } |answer;", &[]);
    ts(
        "namespace N { if (true) { var answer = 1 } |answer; }",
        &[0],
    );
    ts("namespace N { if (true) { var answer = 1 } }", &[]);
    ts("namespace N { const answer = 1; } |answer;", &[]);
    ts("export namespace N { var answer = 1; }", &[]);
    ts("namespace N { export var answer = 1; } N.|answer;", &[0]);
    ts("namespace N { export const answer = 1; }", &[0]);
    ts("namespace N { export function answer() {} }", &[0]);
    ts(
        "declare namespace N { var answer: number; } N.|answer;",
        &[0],
    );
    ts(
        "namespace N { namespace M { export var answer = 1; } }",
        &[],
    );
}

#[test]
fn a_caret_after_a_name_resolves_inside_the_exact_scope() {
    check("for (let answer=0; answer<2; answer++) answer|", &[0]);
    check("const f = answer => answer|;", &[0]);
    // An adjacent identifier at the very same byte belongs to the next scope.
    check("function f(answer) {}|answer;", &[]);
}
